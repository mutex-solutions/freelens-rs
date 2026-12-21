use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use freelens_bridge::{
    BridgeConfig, BridgeError, PROTOCOL, is_running, request, request_with_timeout, start_server,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

const SAMPLE_KUBECONFIG: &str = r#"apiVersion: v1
kind: Config
current-context: dev
clusters:
- name: dev-cluster
  cluster:
    server: https://dev.example.invalid:6443
users:
- name: dev-user
  user:
    token: super-secret-agent-token
contexts:
- name: dev
  context:
    cluster: dev-cluster
    user: dev-user
    namespace: development
"#;

fn test_config() -> (tempfile::TempDir, BridgeConfig) {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = BridgeConfig::for_state_root(dir.path().join("bridge"));
    (dir, config)
}

async fn raw_exchange(config: &BridgeConfig, request: &Value) -> Value {
    let stream = UnixStream::connect(&config.socket_path)
        .await
        .expect("connect");
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut bytes = serde_json::to_vec(request).expect("serialize");
    bytes.push(b'\n');
    writer.write_all(&bytes).await.expect("write");
    writer.flush().await.expect("flush");
    let mut line = String::new();
    reader.read_line(&mut line).await.expect("read");
    serde_json::from_str(&line).expect("parse")
}

#[test]
fn config_helpers_and_default_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("root");
    let config = BridgeConfig::for_state_root(&root);
    assert_eq!(config.socket_path, root.join("agent.sock"));
    assert_eq!(config.token_path, root.join("bridge.token"));
    assert_eq!(config.state.root, root);
    assert!(config.kubeconfig.is_none());

    let socket = freelens_bridge::default_socket_path();
    let token = freelens_bridge::default_token_path();
    assert!(socket.ends_with("freelens/agent.sock"));
    assert!(token.ends_with("freelens/bridge.token"));
    assert_eq!(socket.parent(), token.parent());
    let defaults = BridgeConfig::default_paths();
    assert_eq!(defaults.socket_path, socket);
    assert_eq!(defaults.token_path, token);
    assert!(defaults.kubeconfig.is_none());
}

#[tokio::test]
async fn server_health_hello_capabilities_and_shutdown() {
    let (_dir, config) = test_config();
    let handle = start_server(config.clone()).await.expect("start");
    assert_eq!(handle.protocol, PROTOCOL);
    assert_eq!(handle.socket_path, config.socket_path);
    assert_eq!(handle.token_path, config.token_path);
    assert!(config.socket_path.exists());
    assert!(config.token_path.exists());
    let lock_path = freelens_bridge::lock_path_for_socket(&config.socket_path);
    assert_eq!(
        lock_path,
        config
            .socket_path
            .parent()
            .expect("parent")
            .join("agent.lock")
    );
    assert!(lock_path.exists());

    let socket_mode = std::fs::metadata(&config.socket_path)
        .expect("socket meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(socket_mode, 0o600);
    let token_mode = std::fs::metadata(&config.token_path)
        .expect("token meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(token_mode, 0o600);
    let dir_mode = std::fs::metadata(config.socket_path.parent().expect("parent"))
        .expect("dir meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);

    let token = std::fs::read_to_string(&config.token_path).expect("token");
    let token = token.trim();
    assert!(!token.is_empty());
    assert!(token.chars().all(|ch| ch.is_ascii_hexdigit()));

    assert!(is_running(&config.socket_path, &config.token_path).await);
    assert!(!is_running(&config.socket_path, &config.socket_path).await);

    let mut handle_events = handle.subscribe();
    let health = request(&config.socket_path, &config.token_path, "health", json!({}))
        .await
        .expect("health");
    assert_eq!(health["ok"], true);
    assert_eq!(health["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(health["pending_approvals"], 0);
    assert!(health["clients"].as_u64().expect("clients") >= 1);
    assert!(health["uptime_ms"].is_u64());

    let event = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let event = handle_events.recv().await.expect("event");
            if event.kind == "client.connected" {
                break event;
            }
        }
    })
    .await
    .expect("event timeout");
    assert!(event.data.get("client_id").is_some());

    let hello = request(&config.socket_path, &config.token_path, "hello", json!({}))
        .await
        .expect("hello");
    assert_eq!(hello["protocol"], PROTOCOL);
    assert_eq!(hello["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(hello["bridge_pid"], json!(std::process::id()));
    let methods = hello["methods"].as_array().expect("methods array");
    for expected in [
        "hello",
        "capabilities",
        "health",
        "contexts.list",
        "cluster.summary",
        "actions.plan",
        "approvals.list",
        "approvals.get",
        "approvals.decide",
        "approvals.wait",
        "actions.execute",
        "audit.query",
        "events.subscribe",
    ] {
        assert!(
            methods.iter().any(|value| value == expected),
            "missing method {expected}"
        );
    }
    assert_eq!(hello["state_dir"], config.state.root.display().to_string());
    assert_eq!(
        hello["socket_path"],
        config.socket_path.display().to_string()
    );

    let capabilities = request(
        &config.socket_path,
        &config.token_path,
        "capabilities",
        json!({}),
    )
    .await
    .expect("capabilities");
    assert_eq!(capabilities["protocol"], PROTOCOL);
    assert_eq!(capabilities["bridge_pid"], json!(std::process::id()));

    let unknown = request(
        &config.socket_path,
        &config.token_path,
        "does.not.exist",
        json!({}),
    )
    .await
    .expect_err("unknown method");
    assert_eq!(unknown.code(), "method_not_found");
    assert_eq!(unknown.exit_code(), 2);

    let invalid_params = request(&config.socket_path, &config.token_path, "health", json!([]))
        .await
        .expect_err("invalid params");
    assert_eq!(invalid_params.code(), "invalid_params");

    handle.shutdown().await;
    assert!(!config.socket_path.exists());
    assert!(!config.token_path.exists());
    assert!(!lock_path.exists());
    assert!(!is_running(&config.socket_path, &config.token_path).await);
}

#[tokio::test]
async fn stale_socket_cleanup_and_already_running() {
    let (_dir, config) = test_config();
    assert!(!is_running(&config.socket_path, &config.token_path).await);
    std::fs::create_dir_all(config.socket_path.parent().expect("parent")).expect("mkdir");
    let listener = std::os::unix::net::UnixListener::bind(&config.socket_path).expect("stale bind");
    drop(listener);
    assert!(config.socket_path.exists());

    let handle = start_server(config.clone())
        .await
        .expect("start over stale");
    assert!(is_running(&config.socket_path, &config.token_path).await);
    let lock_path = freelens_bridge::lock_path_for_socket(&config.socket_path);
    assert!(lock_path.exists());

    let second = start_server(config.clone())
        .await
        .expect_err("already running");
    assert!(matches!(&second, BridgeError::AlreadyRunning(_)));
    assert_eq!(second.code(), "already_running");
    assert_eq!(second.exit_code(), 5);
    // The rejected second start must leave the first bridge, its lock,
    // socket and token untouched.
    assert!(lock_path.exists());
    assert!(is_running(&config.socket_path, &config.token_path).await);
    let health = request(&config.socket_path, &config.token_path, "health", json!({}))
        .await
        .expect("first bridge still healthy");
    assert_eq!(health["ok"], true);

    handle.shutdown().await;
    assert!(!config.socket_path.exists());
    assert!(!config.token_path.exists());
    assert!(!lock_path.exists());
}

#[tokio::test]
async fn stale_lock_is_removed_and_replaced_by_start_server() {
    let (_dir, config) = test_config();
    std::fs::create_dir_all(config.socket_path.parent().expect("parent")).expect("mkdir");
    let lock_path = freelens_bridge::lock_path_for_socket(&config.socket_path);
    std::fs::write(
        &lock_path,
        r#"{"pid":0,"started_at":"2020-01-01T00:00:00.000Z"}"#,
    )
    .expect("write stale lock");

    let handle = start_server(config.clone())
        .await
        .expect("start over stale lock");
    let lock_contents = std::fs::read_to_string(&lock_path).expect("read lock");
    let lock_json: Value = serde_json::from_str(&lock_contents).expect("lock JSON");
    assert_eq!(lock_json["pid"], json!(std::process::id()));
    assert!(lock_json["started_at"].is_string());
    assert!(is_running(&config.socket_path, &config.token_path).await);

    handle.shutdown().await;
    assert!(!lock_path.exists());
    assert!(!config.socket_path.exists());
    assert!(!config.token_path.exists());
}

#[tokio::test]
async fn dropping_bridge_handle_cleans_lock_socket_and_token() {
    let (_dir, config) = test_config();
    let handle = start_server(config.clone()).await.expect("start");
    let lock_path = freelens_bridge::lock_path_for_socket(&config.socket_path);
    assert!(lock_path.exists());
    drop(handle);
    assert!(!lock_path.exists());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while config.socket_path.exists() || config.token_path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "files not cleaned on drop"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn contexts_list_reads_kubeconfig_without_secret_leak() {
    let (dir, mut config) = test_config();
    let kubeconfig_path = dir.path().join("kubeconfig.yaml");
    std::fs::write(&kubeconfig_path, SAMPLE_KUBECONFIG).expect("write kubeconfig");
    config.kubeconfig = Some(kubeconfig_path.clone());
    let handle = start_server(config.clone()).await.expect("start");

    let explicit = request(
        &config.socket_path,
        &config.token_path,
        "contexts.list",
        json!({"kubeconfig": kubeconfig_path.display().to_string()}),
    )
    .await
    .expect("contexts explicit");
    let fallback = request(
        &config.socket_path,
        &config.token_path,
        "contexts.list",
        json!({}),
    )
    .await
    .expect("contexts fallback");

    for value in [&explicit, &fallback] {
        let contexts = value.as_array().expect("contexts array");
        assert_eq!(contexts.len(), 1);
        assert_eq!(contexts[0]["name"], "dev");
        assert_eq!(contexts[0]["cluster"], "dev-cluster");
        assert_eq!(contexts[0]["user"], "dev-user");
        assert_eq!(contexts[0]["namespace"], "development");
        assert_eq!(contexts[0]["current"], true);
        let text = serde_json::to_string(value).expect("serialize contexts");
        assert!(!text.contains("super-secret-agent-token"));
        assert!(!text.contains("\"token\""));
    }
    handle.shutdown().await;
}

#[tokio::test]
async fn approvals_and_audit_empty_and_validation() {
    let (_dir, config) = test_config();
    let handle = start_server(config.clone()).await.expect("start");

    let plans = request(
        &config.socket_path,
        &config.token_path,
        "approvals.list",
        json!({}),
    )
    .await
    .expect("list");
    assert_eq!(plans, json!([]));
    let filtered = request(
        &config.socket_path,
        &config.token_path,
        "approvals.list",
        json!({"limit": 5, "status": "pending"}),
    )
    .await
    .expect("filtered list");
    assert_eq!(filtered, json!([]));
    let audit = request(
        &config.socket_path,
        &config.token_path,
        "audit.query",
        json!({"limit": 10}),
    )
    .await
    .expect("audit");
    assert_eq!(audit, json!([]));

    let wait_missing = request(
        &config.socket_path,
        &config.token_path,
        "approvals.wait",
        json!({"plan_id": "plan_missing", "timeout_seconds": 1}),
    )
    .await
    .expect_err("missing plan");
    assert_eq!(wait_missing.code(), "not_found");

    let bad_decision = request(
        &config.socket_path,
        &config.token_path,
        "approvals.decide",
        json!({"plan_id": "plan_x", "decision": "maybe"}),
    )
    .await
    .expect_err("bad decision");
    assert_eq!(bad_decision.code(), "invalid_params");

    let missing_plan = request(
        &config.socket_path,
        &config.token_path,
        "approvals.get",
        json!({"plan_id": "plan_missing"}),
    )
    .await
    .expect_err("missing plan get");
    assert_eq!(missing_plan.code(), "NotFound");

    let missing_params = request(
        &config.socket_path,
        &config.token_path,
        "approvals.get",
        json!({}),
    )
    .await
    .expect_err("missing plan id");
    assert_eq!(missing_params.code(), "invalid_params");

    let bad_plan = request(
        &config.socket_path,
        &config.token_path,
        "actions.plan",
        json!({"context": "dev"}),
    )
    .await
    .expect_err("missing request");
    assert_eq!(bad_plan.code(), "invalid_params");

    handle.shutdown().await;
}

#[tokio::test]
async fn raw_protocol_token_and_id_validation() {
    let (_dir, config) = test_config();
    let handle = start_server(config.clone()).await.expect("start");
    let token = std::fs::read_to_string(&config.token_path)
        .expect("token")
        .trim()
        .to_string();

    let bad_token = raw_exchange(
        &config,
        &json!({
            "protocol": PROTOCOL,
            "id": "1",
            "token": "wrong-token",
            "method": "health",
            "params": {},
        }),
    )
    .await;
    assert_eq!(bad_token["ok"], false);
    assert_eq!(bad_token["protocol"], PROTOCOL);
    assert_eq!(bad_token["id"], "1");
    assert_eq!(bad_token["error"]["code"], "unauthorized");
    assert!(!bad_token.to_string().contains("wrong-token"));
    assert!(!bad_token.to_string().contains(&token));

    let missing_token = raw_exchange(
        &config,
        &json!({"protocol": PROTOCOL, "id": "2", "method": "health"}),
    )
    .await;
    assert_eq!(missing_token["ok"], false);
    assert_eq!(missing_token["error"]["code"], "unauthorized");

    let bad_protocol = raw_exchange(
        &config,
        &json!({
            "protocol": "other/v1",
            "id": "3",
            "token": token,
            "method": "health",
        }),
    )
    .await;
    assert_eq!(bad_protocol["ok"], false);
    assert_eq!(bad_protocol["error"]["code"], "protocol_mismatch");

    let missing_id = raw_exchange(
        &config,
        &json!({"protocol": PROTOCOL, "token": token, "method": "health"}),
    )
    .await;
    assert_eq!(missing_id["ok"], false);
    assert_eq!(missing_id["error"]["code"], "invalid_request");

    let valid = raw_exchange(
        &config,
        &json!({
            "protocol": PROTOCOL,
            "id": 7,
            "token": token,
            "method": "health",
            "params": {},
        }),
    )
    .await;
    assert_eq!(valid["ok"], true);
    assert_eq!(valid["id"], 7);
    assert_eq!(valid["data"]["ok"], true);

    let stream = UnixStream::connect(&config.socket_path)
        .await
        .expect("connect");
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    writer.write_all(b"{not json}\n").await.expect("write");
    writer.flush().await.expect("flush");
    let mut line = String::new();
    reader.read_line(&mut line).await.expect("read");
    let malformed: Value = serde_json::from_str(&line).expect("parse malformed response");
    assert_eq!(malformed["ok"], false);
    assert_eq!(malformed["error"]["code"], "invalid_request");

    handle.shutdown().await;
}

#[tokio::test]
async fn events_subscribe_streams_client_connected() {
    let (_dir, config) = test_config();
    let handle = start_server(config.clone()).await.expect("start");
    let token = std::fs::read_to_string(&config.token_path)
        .expect("token")
        .trim()
        .to_string();

    let stream = UnixStream::connect(&config.socket_path)
        .await
        .expect("connect subscriber");
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let subscribe = json!({
        "protocol": PROTOCOL,
        "id": "sub-1",
        "token": token,
        "method": "events.subscribe",
        "params": {},
    });
    let mut bytes = serde_json::to_vec(&subscribe).expect("serialize");
    bytes.push(b'\n');
    writer.write_all(&bytes).await.expect("write subscribe");
    writer.flush().await.expect("flush");

    let mut response_line = String::new();
    tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut response_line))
        .await
        .expect("response timeout")
        .expect("read response");
    let response: Value = serde_json::from_str(&response_line).expect("parse response");
    assert_eq!(response["ok"], true);
    assert_eq!(response["id"], "sub-1");
    assert_eq!(response["data"]["subscribed"], true);

    let _ = request(&config.socket_path, &config.token_path, "health", json!({}))
        .await
        .expect("health");

    let event = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).await.expect("read event");
            if read == 0 {
                return None;
            }
            let envelope: Value = serde_json::from_str(&line).expect("parse event");
            assert_eq!(envelope["protocol"], PROTOCOL);
            assert_eq!(envelope["event"], "bridge.event");
            let data = &envelope["data"];
            assert!(data["ts"].is_string());
            if data["kind"] == "client.connected" {
                return Some(data.clone());
            }
        }
    })
    .await
    .expect("event timeout");
    let event = event.expect("subscriber stream closed");
    assert_eq!(event["kind"], "client.connected");
    assert!(event["data"]["client_id"].is_u64());

    handle.shutdown().await;
}

#[tokio::test]
async fn request_times_out_on_silent_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket_path = dir.path().join("silent.sock");
    let token_path = dir.path().join("silent.token");
    std::fs::write(&token_path, "test-token").expect("write token");
    let listener = UnixListener::bind(&socket_path).expect("bind silent");
    let server = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let _hold = stream;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    let error = request_with_timeout(
        &socket_path,
        &token_path,
        "health",
        json!({}),
        Duration::from_millis(150),
    )
    .await
    .expect_err("timeout expected");
    assert!(matches!(error, BridgeError::Timeout(_)));
    assert_eq!(error.code(), "timeout");
    assert_eq!(error.exit_code(), 1);
    server.abort();
}
