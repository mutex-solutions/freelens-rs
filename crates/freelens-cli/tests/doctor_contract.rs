//! Contract tests for `freelens doctor` against synthetic loopback API servers.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

type Route = fn(&str) -> (u16, Value);

/// Serve plain HTTP on a loopback port until the test process exits.
fn serve(route: impl Fn(&str) -> (u16, Value) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let server = format!("http://{}", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let mut lines = BufReader::new(stream.try_clone().expect("clone")).lines();
            let Some(Ok(request)) = lines.next() else {
                continue;
            };
            let headers: Vec<String> = lines
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .collect();
            let path = request.split_whitespace().nth(1).unwrap_or("");
            // Routes that do not serve aggregated discovery return 404, which
            // selects the per-group fallback.
            let (code, body) = if headers.iter().any(|h| h.contains("apidiscovery")) {
                route(&format!("{path}#aggregated"))
            } else {
                route(path)
            };
            let body = body.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {code} Synthetic\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    server
}

fn status(code: u16) -> (u16, Value) {
    (
        code,
        json!({"kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure",
               "message": format!("synthetic {code}"), "reason": "Synthetic", "code": code}),
    )
}

fn healthy(path: &str) -> (u16, Value) {
    let body = match path {
        "/version" => json!({"major": "1", "minor": "30", "gitVersion": "v1.30.0-synthetic",
            "gitCommit": "", "gitTreeState": "", "buildDate": "", "goVersion": "",
            "compiler": "", "platform": ""}),
        "/apis" => json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": []}),
        "/api" => json!({"kind": "APIVersions", "versions": ["v1"],
            "serverAddressByClientCIDRs": []}),
        "/api/v1" => json!({"kind": "APIResourceList", "groupVersion": "v1", "resources": [
            {"name": "pods", "singularName": "pod", "namespaced": true, "kind": "Pod",
             "verbs": ["get", "list"]}]}),
        _ => return status(404),
    };
    (200, body)
}

fn broken_group(path: &str) -> (u16, Value) {
    match path {
        "/apis" => {
            let version = json!({"groupVersion": "broken.example/v1", "version": "v1"});
            (
                200,
                json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
                    {"name": "broken.example", "versions": [version], "preferredVersion": version}]}),
            )
        }
        "/apis/broken.example/v1" => status(500),
        _ => healthy(path),
    }
}

fn stale_group(path: &str) -> (u16, Value) {
    let group = |name: &str, freshness: &str, resource: &str, kind: &str| {
        json!({"metadata": {"name": name}, "versions": [{
            "version": "v1", "freshness": freshness, "resources": [{
                "resource": resource, "scope": "Namespaced", "verbs": ["get", "list"],
                "responseKind": {"group": name, "version": "v1", "kind": kind}}]}]})
    };
    let items = match path {
        "/apis#aggregated" => json!([
            group("apps", "Current", "deployments", "Deployment"),
            group("stale.example", "Stale", "widgets", "Widget"),
        ]),
        "/api#aggregated" => json!([group("", "Current", "pods", "Pod")]),
        _ => return healthy(path),
    };
    (
        200,
        json!({"kind": "APIGroupDiscoveryList", "apiVersion": "apidiscovery.k8s.io/v2",
               "metadata": {}, "items": items}),
    )
}

fn doctor(server: &str, output: &str) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = json!({
        "apiVersion": "v1", "kind": "Config", "current-context": "synthetic",
        "clusters": [{"name": "synthetic", "cluster": {"server": server}}],
        "users": [{"name": "synthetic", "user": {}}],
        "contexts": [{"name": "synthetic",
                      "context": {"cluster": "synthetic", "user": "synthetic"}}],
    });
    std::fs::write(dir.path().join("config"), config.to_string()).expect("write kubeconfig");
    run_doctor(dir.path(), output)
}

/// Run doctor against `config` in an isolated home directory.
fn run_doctor(home: &Path, output: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_freelens"))
        .args(["doctor", "-o", output, "--kubeconfig"])
        .arg(home.join("config"))
        .env("HOME", home)
        .env("FREELENS_STATE_DIR", home.join("state"))
        .output()
        .expect("run freelens")
}

/// Assert exit code and both `ok` flags in JSON and YAML, returning the JSON body.
fn assert_health(run: impl Fn(&str) -> Output, code: i32) -> Value {
    let [json, yaml] = ["json", "yaml"].map(|format| {
        let output = run(format);
        // YAML is a superset of JSON, so one parser reads both.
        let body: Value = serde_yaml_ng::from_slice(&output.stdout).expect("doctor output");
        assert_eq!(output.status.code(), Some(code), "{format}: {body}");
        assert_eq!(body["ok"], code == 0, "{format}: {body}");
        assert_eq!(body["data"]["ok"], code == 0, "{format}: {body}");
        body
    });
    assert_eq!(json, yaml);
    json
}

fn server_health(server: &str, code: i32) -> Value {
    assert_health(|format| doctor(server, format), code)
}

fn check<'a>(body: &'a Value, name: &str) -> Option<&'a str> {
    body["data"]["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["check"] == name)
        .and_then(|check| check["status"].as_str())
}

fn unreachable_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    format!("http://{}", listener.local_addr().expect("address"))
}

#[test]
fn unreachable_server_fails_health() {
    let body = server_health(&unreachable_server(), 1);
    assert_eq!(check(&body, "kubeconfig"), Some("ok"));
    assert_eq!(check(&body, "connect"), Some("fail"));
    assert_eq!(check(&body, "discovery"), None);
}

#[test]
fn unreachable_server_fails_table_output() {
    let output = doctor(&unreachable_server(), "table");
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("connect") && line.contains("fail")),
        "{stdout}"
    );
}

#[test]
fn rejected_credentials_and_server_errors_fail_health() {
    for (route, code) in [((|_| status(401)) as Route, 3), (|_| status(500), 1)] {
        let body = server_health(&serve(route), code);
        assert_eq!(check(&body, "connect"), Some("fail"));
    }
}

#[test]
fn config_errors_exit_with_usage_code() {
    let no_context = r#"{"apiVersion": "v1", "kind": "Config"}"#;
    for (config, failed) in [
        (None, "kubeconfig"),
        (Some("clusters: ["), "kubeconfig"),
        (Some(no_context), "connect"),
    ] {
        let home = tempfile::tempdir().expect("tempdir");
        if let Some(config) = config {
            std::fs::write(home.path().join("config"), config).expect("write kubeconfig");
        }
        let body = assert_health(|format| run_doctor(home.path(), format), 2);
        assert_eq!(check(&body, failed), Some("fail"), "{body}");
    }
}

#[test]
fn healthy_server_without_metrics_only_warns() {
    let body = server_health(&serve(healthy), 0);
    assert_eq!(check(&body, "connect"), Some("ok"));
    assert_eq!(check(&body, "apiserver"), Some("ok"));
    assert_eq!(check(&body, "discovery"), Some("ok"));
    assert_eq!(check(&body, "metrics"), Some("warn"));
}

#[test]
fn partial_discovery_is_reachable_with_warning() {
    let body = server_health(&serve(broken_group), 0);
    assert_eq!(check(&body, "connect"), Some("ok"));
    assert_eq!(check(&body, "apiserver"), Some("ok"));
    assert_eq!(check(&body, "discovery"), Some("warn"));
    assert!(
        body["warnings"][0]
            .as_str()
            .is_some_and(|warning| warning.contains("discovery")),
        "{body}"
    );
}

#[test]
fn stale_aggregated_group_is_partial_discovery() {
    let body = server_health(&serve(stale_group), 0);
    assert_eq!(check(&body, "connect"), Some("ok"));
    assert_eq!(check(&body, "discovery"), Some("warn"), "{body}");
    assert_eq!(check(&body, "metrics"), Some("warn"));
    let warning = body["warnings"][0].as_str().expect("warning");
    assert!(warning.contains("stale.example/v1"), "{warning}");
    assert!(!warning.contains("apps/v1"), "{warning}");
}

#[test]
fn stale_groups_come_from_the_catalog_responses() {
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&requests);
    // Only the first read of each endpoint is stale, so a second read would miss it.
    let server = serve(move |path| {
        let mut seen = seen.lock().expect("requests");
        let first = !seen.iter().any(|request| request == path);
        seen.push(path.to_string());
        let (code, mut body) = stale_group(path);
        if path.ends_with("#aggregated") {
            let freshness = if first { "Stale" } else { "Current" };
            for group in body["items"].as_array_mut().expect("groups") {
                group["versions"][0]["freshness"] = json!(freshness);
            }
        }
        (code, body)
    });

    let output = doctor(&server, "json");
    assert_eq!(output.status.code(), Some(0));
    let body: Value = serde_json::from_slice(&output.stdout).expect("doctor json");
    assert_eq!(check(&body, "discovery"), Some("warn"), "{body}");
    assert_eq!(
        body["warnings"],
        json!(["discovery is stale for: v1, apps/v1, stale.example/v1"])
    );
    let requests = requests.lock().expect("requests");
    for path in ["/api", "/apis"] {
        let reads = requests
            .iter()
            .filter(|request| request.trim_end_matches("#aggregated") == path)
            .count();
        assert_eq!(reads, 1, "{path}: {requests:?}");
    }
}

#[test]
fn legacy_server_ignoring_aggregated_accept_uses_group_discovery() {
    let legacy = |path: &str| healthy(path.trim_end_matches("#aggregated"));
    let body = server_health(&serve(legacy), 0);
    assert_eq!(check(&body, "discovery"), Some("ok"));
    let checks = body["data"]["checks"].as_array().expect("checks");
    assert!(
        checks
            .iter()
            .any(|check| check["detail"] == "1 resource kinds"),
        "{body}"
    );
}

#[test]
fn forbidden_version_endpoint_is_still_reachable() {
    let body = server_health(
        &serve(|path| match path {
            "/version" => status(403),
            _ => healthy(path),
        }),
        0,
    );
    assert_eq!(check(&body, "connect"), Some("ok"));
    assert_eq!(check(&body, "apiserver"), Some("warn"));
    assert_eq!(check(&body, "discovery"), Some("ok"));
}
