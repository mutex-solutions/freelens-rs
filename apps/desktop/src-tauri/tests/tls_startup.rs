//! Keep this file to a single test: the rustls provider is process-wide, so
//! another test could install one first and hide a startup regression.

use std::time::Duration;

use freelens_bridge::{BridgeConfig, request_with_timeout, start_server};
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

#[tokio::test]
async fn first_bridge_cluster_request_starts_tls_once_health_is_ready() {
    freelens_desktop_lib::install_tls_provider();

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local addr").port();
    let api_server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        stream.read_u8().await.expect("first byte")
    });

    let dir = tempfile::tempdir().expect("tempdir");
    let kubeconfig = dir.path().join("config");
    std::fs::write(
        &kubeconfig,
        format!(
            r#"apiVersion: v1
kind: Config
current-context: dev
clusters:
- name: dev
  cluster:
    server: https://127.0.0.1:{port}
users:
- name: dev
  user: {{}}
contexts:
- name: dev
  context:
    cluster: dev
    user: dev
"#
        ),
    )
    .expect("write kubeconfig");
    let mut config = BridgeConfig::for_state_root(dir.path().join("bridge"));
    config.kubeconfig = Some(kubeconfig);
    let handle = start_server(config).await.expect("start bridge");

    let timeout = Duration::from_secs(10);
    let health = request_with_timeout(
        &handle.socket_path,
        &handle.token_path,
        "health",
        json!({}),
        timeout,
    )
    .await
    .expect("health");
    assert_eq!(health["ok"], json!(true));

    let err = request_with_timeout(
        &handle.socket_path,
        &handle.token_path,
        "cluster.summary",
        json!({}),
        timeout,
    )
    .await
    .expect_err("the synthetic server never completes a handshake");
    assert!(
        !err.to_string()
            .contains("client initialization task failed"),
        "TLS client setup panicked: {err}"
    );
    let first_byte = tokio::time::timeout(timeout, api_server)
        .await
        .expect("cluster request must reach the API server")
        .expect("synthetic server");
    assert_eq!(first_byte, 0x16, "expected a TLS handshake record");

    handle.shutdown().await;
}
