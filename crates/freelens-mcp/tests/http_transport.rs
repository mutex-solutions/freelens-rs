use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use freelens_mcp::{HttpOptions, McpOptions, run_http, serve_http};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use freelens_core::{
    ActionPlan, ChangeRequest, ClusterIdentity, Precondition, RiskClass, StatePaths, TargetRef,
};

struct TestServer {
    addr: SocketAddr,
    token: String,
    token_file: PathBuf,
    _dir: TempDir,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_server(read_only: bool, existing_token: Option<&str>) -> TestServer {
    let dir = tempfile::tempdir().expect("tempdir");
    let token_file = dir.path().join("mcp.token");
    spawn_with_path(dir, read_only, existing_token, token_file).await
}

async fn spawn_with_path(
    dir: TempDir,
    read_only: bool,
    existing_token: Option<&str>,
    token_file: PathBuf,
) -> TestServer {
    if let Some(token) = existing_token {
        std::fs::write(&token_file, token).expect("write existing token");
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("listener address");
    let task_token_path = token_file.clone();
    let handle = tokio::spawn(async move {
        let _ = serve_http(listener, McpOptions { read_only }, task_token_path).await;
    });
    let token = wait_for_token(&token_file).await;
    TestServer {
        addr,
        token,
        token_file,
        _dir: dir,
        handle,
    }
}

async fn wait_for_token(path: &Path) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(contents) = tokio::fs::read_to_string(path).await {
            let token = contents.trim();
            if !token.is_empty() {
                return token.to_string();
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "token file {} was not created",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| key == &name)
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|err| panic!("invalid JSON body ({err}): {}", self.body))
    }
}

async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let mut raw = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    raw.push_str("Connection: close\r\n");
    if let Some(body) = body {
        raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw.push_str("\r\n");
    if let Some(body) = body {
        raw.push_str(body);
    }
    stream
        .write_all(raw.as_bytes())
        .await
        .expect("write request");
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut bytes))
        .await
        .expect("response timeout")
        .expect("read response");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {text}"));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("malformed status line: {status_line}"));
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        })
        .collect();
    HttpResponse {
        status,
        headers,
        body: body.to_string(),
    }
}

fn host(server: &TestServer) -> String {
    format!("127.0.0.1:{}", server.addr.port())
}

fn bearer(server: &TestServer) -> String {
    format!("Bearer {}", server.token)
}

fn initialize_body(protocol_version: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": protocol_version,
            "capabilities": {},
            "clientInfo": { "name": "http-test", "version": "1.0" }
        }
    })
    .to_string()
}

fn discover_body(protocol_version: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "server/discover",
        "params": {
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": protocol_version,
                "io.modelcontextprotocol/clientInfo": { "name": "http-test", "version": "1.0" },
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    })
    .to_string()
}

fn modern_request_body(id: u32, method: &str, params: Value, protocol_version: &str) -> String {
    modern_request_body_with_caps(id, method, params, protocol_version, json!({}))
}

fn modern_request_body_with_caps(
    id: u32,
    method: &str,
    params: Value,
    protocol_version: &str,
    client_capabilities: Value,
) -> String {
    let mut params = match params {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    params.insert(
        "_meta".to_string(),
        json!({
            "io.modelcontextprotocol/protocolVersion": protocol_version,
            "io.modelcontextprotocol/clientInfo": { "name": "http-test", "version": "1.0" },
            "io.modelcontextprotocol/clientCapabilities": client_capabilities
        }),
    );
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": Value::Object(params)
    })
    .to_string()
}

#[tokio::test]
async fn rejects_missing_and_wrong_bearer_token() {
    let server = spawn_server(true, None).await;
    let host = host(&server);
    let body = initialize_body("2025-11-25");
    let base = [
        ("Host", host.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];

    let response = request(server.addr, "POST", "/mcp", &base, Some(&body)).await;
    assert_eq!(response.status, 401, "{}", response.body);
    assert_eq!(response.header("www-authenticate"), Some("Bearer"));
    assert_eq!(response.json()["error"], "unauthorized");
    assert!(response.json()["message"].is_string());

    let wrong = format!("Bearer not-{}", server.token);
    let mut headers = base.to_vec();
    headers.push(("Authorization", wrong.as_str()));
    let response = request(server.addr, "POST", "/mcp", &headers, Some(&body)).await;
    assert_eq!(response.status, 401, "{}", response.body);
    assert_eq!(response.header("www-authenticate"), Some("Bearer"));
    assert_eq!(response.json()["error"], "unauthorized");

    let basic = format!("Basic {}", server.token);
    let mut headers = base.to_vec();
    headers.push(("Authorization", basic.as_str()));
    let response = request(server.addr, "POST", "/mcp", &headers, Some(&body)).await;
    assert_eq!(response.status, 401, "{}", response.body);
    assert_eq!(response.header("www-authenticate"), Some("Bearer"));
}

#[tokio::test]
async fn rejects_bad_host_and_origin_even_with_valid_bearer() {
    let server = spawn_server(true, None).await;
    let body = initialize_body("2025-11-25");
    let bearer = bearer(&server);
    let port = server.addr.port();

    for bad_host in [
        "evil.example".to_string(),
        format!("evil.example:{port}"),
        format!("127.0.0.1:{}", port.wrapping_add(1)),
        "127.0.0.1".to_string(),
    ] {
        let headers = [
            ("Host", bad_host.as_str()),
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ];
        let response = request(server.addr, "POST", "/mcp", &headers, Some(&body)).await;
        assert_eq!(response.status, 403, "host {bad_host}: {}", response.body);
        assert_eq!(response.json()["error"], "forbidden");
        assert!(response.json()["message"].is_string());
    }

    let host = host(&server);
    for bad_origin in [
        "http://evil.example".to_string(),
        format!("http://evil.example:{port}"),
        format!("https://127.0.0.1:{port}"),
        format!("http://127.0.0.1:{}", port.wrapping_add(1)),
        "null".to_string(),
    ] {
        let headers = [
            ("Host", host.as_str()),
            ("Origin", bad_origin.as_str()),
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ];
        let response = request(server.addr, "POST", "/mcp", &headers, Some(&body)).await;
        assert_eq!(
            response.status, 403,
            "origin {bad_origin}: {}",
            response.body
        );
        assert_eq!(response.json()["error"], "forbidden");
    }

    let headers = [
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    let response = request(server.addr, "POST", "/mcp", &headers, Some(&body)).await;
    assert_eq!(response.status, 403, "missing host: {}", response.body);
    assert_eq!(response.json()["error"], "forbidden");
}

#[tokio::test]
async fn security_applies_to_all_paths_and_unknown_paths_are_404() {
    let server = spawn_server(true, None).await;
    let host = host(&server);
    let bearer = bearer(&server);

    let headers = [("Host", host.as_str()), ("Authorization", bearer.as_str())];
    let response = request(server.addr, "GET", "/other", &headers, None).await;
    assert_eq!(response.status, 404, "{}", response.body);
    assert_eq!(response.json()["error"], "not_found");

    let headers = [("Host", host.as_str())];
    let response = request(server.addr, "GET", "/other", &headers, None).await;
    assert_eq!(response.status, 401, "{}", response.body);
    assert_eq!(response.json()["error"], "unauthorized");
}

#[tokio::test]
async fn loopback_host_and_origin_variants_reach_mcp() {
    let server = spawn_server(true, None).await;
    let body = initialize_body("2025-11-25");
    let bearer = bearer(&server);
    let port = server.addr.port();

    for (host_value, origin_value) in [
        (
            format!("127.0.0.1:{port}"),
            format!("http://127.0.0.1:{port}"),
        ),
        (
            format!("localhost:{port}"),
            format!("http://localhost:{port}"),
        ),
        (format!("[::1]:{port}"), format!("http://[::1]:{port}")),
    ] {
        let headers = [
            ("Host", host_value.as_str()),
            ("Origin", origin_value.as_str()),
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ];
        let response = request(server.addr, "POST", "/mcp", &headers, Some(&body)).await;
        assert_eq!(
            response.status, 200,
            "host {host_value} origin {origin_value}: {}",
            response.body
        );
        let parsed = response.json();
        assert_eq!(parsed["result"]["serverInfo"]["name"], "freelens");
        assert_eq!(parsed["result"]["protocolVersion"], "2025-11-25");
    }
}

#[tokio::test]
async fn legacy_initialize_and_tools_list_respect_read_only() {
    let server = spawn_server(true, None).await;
    let host = host(&server);
    let bearer = bearer(&server);
    let common = [
        ("Host", host.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2025-11-25"),
    ];

    let init = initialize_body("2025-11-25");
    let response = request(server.addr, "POST", "/mcp", &common, Some(&init)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let content_type = response.header("content-type").unwrap_or_default();
    assert!(
        content_type.contains("application/json"),
        "content-type {content_type}"
    );
    assert!(response.body.contains("serverInfo"));
    let parsed = response.json();
    assert_eq!(parsed["jsonrpc"], "2.0");
    assert_eq!(parsed["id"], 1);
    assert_eq!(parsed["result"]["serverInfo"]["name"], "freelens");
    assert_eq!(
        parsed["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(parsed["result"]["protocolVersion"], "2025-11-25");
    assert!(parsed["result"]["capabilities"]["tools"].is_object());

    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    })
    .to_string();
    let response = request(server.addr, "POST", "/mcp", &common, Some(&initialized)).await;
    assert!(
        response.status == 200 || response.status == 202,
        "initialized notification status {}: {}",
        response.status,
        response.body
    );

    let list = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    })
    .to_string();
    let response = request(server.addr, "POST", "/mcp", &common, Some(&list)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let parsed = response.json();
    let tools = parsed["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools array missing: {}", response.body));
    assert_eq!(tools.len(), 15);
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"resources_search"));
    assert!(names.contains(&"contexts_list"));
    assert!(!names.contains(&"change_plan"));
    assert!(!names.contains(&"change_apply"));
    assert!(!names.contains(&"pod_exec"));
}

#[tokio::test]
async fn write_tools_are_exposed_when_not_read_only() {
    let server = spawn_server(false, None).await;
    let host_header = host(&server);
    let bearer = bearer(&server);
    let headers = [
        ("Host", host_header.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2025-11-25"),
    ];

    let response = request(
        server.addr,
        "POST",
        "/mcp",
        &headers,
        Some(&initialize_body("2025-11-25")),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);

    let list = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    })
    .to_string();
    let response = request(server.addr, "POST", "/mcp", &headers, Some(&list)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let parsed = response.json();
    let tools = parsed["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools array missing: {}", response.body));
    assert_eq!(tools.len(), 21);
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"change_plan"));
    assert!(names.contains(&"change_apply"));
    assert!(names.contains(&"helm_plan"));
    assert!(names.contains(&"helm_apply"));
    assert!(names.contains(&"pod_exec"));
    assert!(names.contains(&"approval_status"));
}

#[tokio::test]
async fn modern_discover_and_tools_list_work_over_http() {
    let server = spawn_server(true, None).await;
    let host = host(&server);
    let bearer = bearer(&server);
    let headers = [
        ("Host", host.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "server/discover"),
    ];

    let response = request(
        server.addr,
        "POST",
        "/mcp",
        &headers,
        Some(&discover_body("2026-07-28")),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(response.body.contains("serverInfo"), "{}", response.body);
    let parsed = response.json();
    let result = &parsed["result"];
    let supported = result["supportedVersions"]
        .as_array()
        .unwrap_or_else(|| panic!("supportedVersions missing: {}", response.body));
    assert!(supported.iter().any(|version| version == "2026-07-28"));
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "freelens"
    );

    let list_headers = [
        ("Host", host.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "tools/list"),
    ];
    let body = modern_request_body(2, "tools/list", json!({}), "2026-07-28");
    let response = request(server.addr, "POST", "/mcp", &list_headers, Some(&body)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let parsed = response.json();
    let tools = parsed["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools array missing: {}", response.body));
    assert_eq!(tools.len(), 15);
}

#[tokio::test]
async fn resources_and_prompts_work_over_http_for_legacy_and_modern_clients() {
    let server = spawn_server(false, None).await;
    let host = host(&server);
    let bearer = bearer(&server);

    // Legacy session lifecycle.
    let legacy_headers = [
        ("Host", host.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2025-11-25"),
    ];
    let response = request(
        server.addr,
        "POST",
        "/mcp",
        &legacy_headers,
        Some(&initialize_body("2025-11-25")),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let init = response.json();
    assert!(init["result"]["capabilities"]["resources"].is_object());
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    let post_legacy = |id: u32, method: &str, params: Value| {
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        let server = &server;
        async move {
            let response = request(server.addr, "POST", "/mcp", &legacy_headers, Some(&body)).await;
            assert_eq!(response.status, 200, "{}", response.body);
            response.json()
        }
    };

    let resources = post_legacy(2, "resources/list", json!({})).await;
    let listed = resources["result"]["resources"]
        .as_array()
        .unwrap_or_else(|| panic!("resources missing: {resources}"));
    let uris: Vec<&str> = listed
        .iter()
        .filter_map(|resource| resource["uri"].as_str())
        .collect();
    for uri in [
        "freelens://docs/skill/freelens",
        "freelens://docs/skill/freelens-diagnose",
        "freelens://docs/workflow/approvals",
        "freelens://docs/schema/cli",
    ] {
        assert!(uris.contains(&uri), "missing resource {uri}: {uris:?}");
    }
    for resource in listed {
        assert_eq!(resource["mimeType"], "text/markdown");
    }

    let templates = post_legacy(3, "resources/templates/list", json!({})).await;
    assert!(
        templates["result"]["resourceTemplates"]
            .as_array()
            .is_some_and(|templates| !templates.is_empty()),
        "{templates}"
    );

    let read_skill = post_legacy(
        4,
        "resources/read",
        json!({"uri": "freelens://docs/skill/freelens"}),
    )
    .await;
    let contents = read_skill["result"]["contents"]
        .as_array()
        .unwrap_or_else(|| panic!("contents missing: {read_skill}"));
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0]["uri"], "freelens://docs/skill/freelens");
    assert_eq!(contents[0]["mimeType"], "text/markdown");
    assert!(
        contents[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("name: freelens"))
    );

    let read_workflow = post_legacy(
        5,
        "resources/read",
        json!({"uri": "freelens://docs/workflow/approvals"}),
    )
    .await;
    assert!(
        read_workflow["result"]["contents"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("approval_id") && text.contains("exit"))
    );

    let missing = post_legacy(
        6,
        "resources/read",
        json!({"uri": "freelens://docs/missing"}),
    )
    .await;
    assert!(missing["error"].is_object(), "{missing}");
    assert!(missing["result"].is_null(), "{missing}");

    let prompts = post_legacy(7, "prompts/list", json!({})).await;
    let prompt_list = prompts["result"]["prompts"]
        .as_array()
        .unwrap_or_else(|| panic!("prompts missing: {prompts}"));
    let names: Vec<&str> = prompt_list
        .iter()
        .filter_map(|prompt| prompt["name"].as_str())
        .collect();
    assert!(names.contains(&"diagnose_workload"));
    assert!(names.contains(&"plan_change"));

    let diagnose = post_legacy(
        8,
        "prompts/get",
        json!({
            "name": "diagnose_workload",
            "arguments": {"namespace": "shop", "workload": "Deployment/checkout", "context": "dev"}
        }),
    )
    .await;
    let messages = diagnose["result"]["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("messages missing: {diagnose}"));
    assert!(!messages.is_empty());
    let text = messages[0]["content"]["text"].as_str().unwrap_or_default();
    assert!(text.contains("workload_diagnose"));
    assert!(text.contains("Deployment/checkout"));

    let plan = post_legacy(
        9,
        "prompts/get",
        json!({"name": "plan_change", "arguments": {"intent": "scale checkout to 3"}}),
    )
    .await;
    assert!(
        plan["result"]["messages"][0]["content"]["text"]
            .as_str()
            .is_some_and(|text| text.contains("change_plan"))
    );

    let bad_args = post_legacy(
        10,
        "prompts/get",
        json!({"name": "diagnose_workload", "arguments": {"namespace": "shop"}}),
    )
    .await;
    assert_eq!(bad_args["error"]["code"], -32602, "{bad_args}");
    assert!(bad_args["result"].is_null());
    let unknown_prompt = post_legacy(11, "prompts/get", json!({"name": "nope"})).await;
    assert_eq!(unknown_prompt["error"]["code"], -32602, "{unknown_prompt}");

    // Modern 2026-07-28 inline lifecycle.
    let modern_headers = [
        ("Host", host.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "resources/list"),
    ];
    let modern_list = modern_request_body(20, "resources/list", json!({}), "2026-07-28");
    let response = request(
        server.addr,
        "POST",
        "/mcp",
        &modern_headers,
        Some(&modern_list),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let parsed = response.json();
    let listed = parsed["result"]["resources"]
        .as_array()
        .unwrap_or_else(|| panic!("modern resources missing: {parsed}"));
    assert!(listed.len() >= 4);
    assert_eq!(parsed["result"]["ttlMs"], 0);
    assert_eq!(parsed["result"]["cacheScope"], "public");
    assert!(
        parsed["result"]["resultType"]
            .as_str()
            .is_some_and(|kind| kind == "complete")
    );

    let modern_prompt = modern_request_body(
        21,
        "prompts/get",
        json!({"name": "plan_change", "arguments": {"intent": "restart deployment"}}),
        "2026-07-28",
    );
    let headers = [
        ("Host", host.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "prompts/get"),
        ("Mcp-Name", "plan_change"),
    ];
    let response = request(server.addr, "POST", "/mcp", &headers, Some(&modern_prompt)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    let parsed = response.json();
    assert!(parsed["result"]["messages"].is_array(), "{parsed}");
}

#[tokio::test]
async fn token_file_creation_permissions_and_reuse() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nested = dir.path().join("private").join("nested").join("mcp.token");
    let server = spawn_with_path(dir, true, None, nested).await;

    assert_eq!(server.token.len(), 64);
    assert!(server.token.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(
        std::fs::read_to_string(&server.token_file).expect("token file"),
        server.token
    );
    let file_mode = std::fs::metadata(&server.token_file)
        .expect("token metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
    let parent = server.token_file.parent().expect("parent");
    let parent_mode = std::fs::metadata(parent)
        .expect("parent metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(parent_mode, 0o700);
    let grandparent = parent.parent().expect("grandparent");
    let grandparent_mode = std::fs::metadata(grandparent)
        .expect("grandparent metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(grandparent_mode, 0o700);

    let host_header = host(&server);
    let bearer = bearer(&server);
    let headers = [
        ("Host", host_header.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    let response = request(
        server.addr,
        "POST",
        "/mcp",
        &headers,
        Some(&initialize_body("2025-11-25")),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    drop(server);

    let dir = tempfile::tempdir().expect("tempdir");
    let token_path = dir.path().join("existing.token");
    let existing = "preexisting-token-0123456789abcdef0123456789abcdef";
    let server = spawn_with_path(dir, true, Some(&format!("{existing}\n")), token_path).await;
    assert_eq!(server.token, existing);
    assert_eq!(
        std::fs::read_to_string(&server.token_file).expect("token file"),
        format!("{existing}\n")
    );
    let host_header = host(&server);
    let bearer = format!("Bearer {existing}");
    let headers = [
        ("Host", host_header.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    let response = request(
        server.addr,
        "POST",
        "/mcp",
        &headers,
        Some(&initialize_body("2025-11-25")),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
}

#[tokio::test]
async fn run_http_rejects_non_loopback_and_invalid_bind_addresses() {
    let dir = tempfile::tempdir().expect("tempdir");
    let token_file = dir.path().join("mcp.token");
    for bind in ["0.0.0.0:38471", "[::]:38471", "192.168.1.5:38471"] {
        let error = run_http(
            McpOptions::default(),
            HttpOptions {
                bind: bind.to_string(),
                token_file: token_file.clone(),
            },
        )
        .await
        .expect_err("non-loopback bind must be rejected");
        let message = error.to_string();
        assert!(
            message.contains("loopback only"),
            "unexpected error for {bind}: {message}"
        );
        assert!(
            !token_file.exists(),
            "token file must not be created on bind error"
        );
    }
    let error = run_http(
        McpOptions::default(),
        HttpOptions {
            bind: "localhost:38471".to_string(),
            token_file: token_file.clone(),
        },
    )
    .await
    .expect_err("non-SocketAddr bind must be rejected");
    assert!(
        error.to_string().contains("invalid MCP HTTP bind address"),
        "unexpected error: {error}"
    );
    assert!(!token_file.exists());
}

const ELICITATION_KUBECONFIG: &str = r#"apiVersion: v1
kind: Config
current-context: dev
clusters:
- name: dev-cluster
  cluster:
    server: http://127.0.0.1:1
users:
- name: dev-user
  user:
    token: test-token
contexts:
- name: dev
  context:
    cluster: dev-cluster
    user: dev-user
    namespace: shop
"#;

#[derive(serde::Serialize)]
struct PlanFingerprint<'a> {
    context: &'a ClusterIdentity,
    request: &'a ChangeRequest,
    targets: &'a [TargetRef],
    preconditions: &'a [Precondition],
    diff: &'a str,
    risk: &'a RiskClass,
    summary: &'a str,
    expires_at: &'a str,
}

fn sample_pending_plan(plan_id: &str) -> ActionPlan {
    let now = chrono::Utc::now();
    let created_at = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let expires_at =
        (now + chrono::Duration::minutes(5)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut plan = ActionPlan {
        plan_id: plan_id.to_string(),
        plan_hash: String::new(),
        created_at,
        expires_at,
        requester: Some("alice".to_string()),
        client: Some("mcp".to_string()),
        context: ClusterIdentity {
            context: "dev".to_string(),
            cluster: "dev-cluster".to_string(),
            server: "http://127.0.0.1:1".to_string(),
            user: Some("dev-user".to_string()),
            namespace: "shop".to_string(),
            cluster_uid: Some("uid-dev".to_string()),
            server_version: None,
            principal: Some("dev-user".to_string()),
        },
        request: ChangeRequest::Cordon {
            node: "node-1".to_string(),
            unschedulable: true,
        },
        targets: vec![TargetRef {
            api_version: "v1".to_string(),
            kind: "Node".to_string(),
            plural: "nodes".to_string(),
            namespace: None,
            name: "node-1".to_string(),
            uid: None,
            resource_version: None,
        }],
        preconditions: Vec::new(),
        diff: "--- current\n+++ planned\n-unschedulable: false\n+unschedulable: true\n".to_string(),
        risk: RiskClass::High,
        summary: "Cordon node-1".to_string(),
        dry_run: None,
        status: freelens_core::PlanStatus::Pending,
        approval_id: None,
        decided_at: None,
        decided_by: None,
        executed_at: None,
        result: None,
        error: None,
    };
    let fingerprint = PlanFingerprint {
        context: &plan.context,
        request: &plan.request,
        targets: &plan.targets,
        preconditions: &plan.preconditions,
        diff: &plan.diff,
        risk: &plan.risk,
        summary: &plan.summary,
        expires_at: &plan.expires_at,
    };
    let bytes = serde_json::to_vec(&fingerprint).expect("fingerprint JSON");
    plan.plan_hash = freelens_skills::sha256_hex(bytes);
    plan
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn apply(values: &[(&'static str, String)]) -> Self {
        let mut saved = Vec::new();
        for (key, value) in values {
            saved.push((*key, std::env::var_os(key)));
            // SAFETY: this test is the only one in this binary that reads or
            // mutates these variables, and restores them when it finishes.
            unsafe { std::env::set_var(key, value) };
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            match value {
                Some(value) => {
                    // SAFETY: see `EnvGuard::apply`.
                    unsafe { std::env::set_var(key, value) };
                }
                None => {
                    // SAFETY: see `EnvGuard::apply`.
                    unsafe { std::env::remove_var(key) };
                }
            }
        }
    }
}

async fn modern_tool_call(
    server: &TestServer,
    id: u32,
    name: &str,
    arguments: Value,
    request_state: Option<&str>,
    input_responses: Option<Value>,
    capabilities: &Value,
) -> Value {
    let mut params = serde_json::Map::new();
    params.insert("name".to_string(), json!(name));
    params.insert("arguments".to_string(), arguments);
    if let Some(state) = request_state {
        params.insert("requestState".to_string(), json!(state));
    }
    if let Some(responses) = input_responses {
        params.insert("inputResponses".to_string(), responses);
    }
    let body = modern_request_body_with_caps(
        id,
        "tools/call",
        Value::Object(params),
        "2026-07-28",
        capabilities.clone(),
    );
    let host = host(server);
    let bearer = bearer(server);
    let headers = [
        ("Host", host.as_str()),
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "tools/call"),
        ("Mcp-Name", name),
    ];
    let response = request(server.addr, "POST", "/mcp", &headers, Some(&body)).await;
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()
}

#[tokio::test]
async fn mrtr_elicitation_approval_flow_binds_state_and_human_decision() {
    let state_dir = tempfile::tempdir().expect("tempdir");
    let kubeconfig = state_dir.path().join("kubeconfig.yaml");
    std::fs::write(&kubeconfig, ELICITATION_KUBECONFIG).expect("write kubeconfig");
    let paths = StatePaths::new(state_dir.path());
    let plan = sample_pending_plan("plan_elicit_1");
    let plan2 = sample_pending_plan("plan_elicit_2");
    freelens_core::save_plan(&paths, &plan).expect("save plan");
    freelens_core::save_plan(&paths, &plan2).expect("save plan 2");
    assert_eq!(
        freelens_core::load_plan(&paths, &plan.plan_id)
            .expect("plan loads")
            .plan_hash,
        plan.plan_hash
    );
    let _env = EnvGuard::apply(&[
        ("FREELENS_STATE_DIR", state_dir.path().display().to_string()),
        ("FREELENS_BRIDGE", "off".to_string()),
        ("KUBECONFIG", kubeconfig.display().to_string()),
    ]);
    let server = spawn_server(false, None).await;
    let args = json!({"plan_id": plan.plan_id, "elicitation": true});
    let no_caps = json!({});
    let form_caps = json!({"elicitation": {"form": {}}});

    // A modern client without elicitation capability gets a normal non-error
    // approval_required fallback and the plan is untouched.
    let fallback = modern_tool_call(
        &server,
        30,
        "change_apply",
        args.clone(),
        None,
        None,
        &no_caps,
    )
    .await;
    assert!(
        !fallback["result"]["isError"].as_bool().unwrap_or(false),
        "{fallback}"
    );
    assert_eq!(
        fallback["result"]["structuredContent"]["status"], "approval_required",
        "{fallback}"
    );
    assert!(
        fallback["result"]["structuredContent"]["how_to_approve"]
            .as_str()
            .is_some_and(|text| text.contains("elicitation")),
        "{fallback}"
    );
    assert_eq!(
        freelens_core::load_plan(&paths, &plan.plan_id)
            .expect("plan")
            .status,
        freelens_core::PlanStatus::Pending
    );

    // 2026-07-28 MRTR round: input_required with the approval form and sealed state.
    let input_required = modern_tool_call(
        &server,
        31,
        "change_apply",
        args.clone(),
        None,
        None,
        &form_caps,
    )
    .await;
    assert_eq!(
        input_required["result"]["resultType"], "input_required",
        "{input_required}"
    );
    let request_state = input_required["result"]["requestState"]
        .as_str()
        .expect("requestState")
        .to_string();
    let request = &input_required["result"]["inputRequests"]["approval"];
    assert_eq!(request["method"], "elicitation/create", "{input_required}");
    let params = &request["params"];
    assert_eq!(params["mode"], "form", "{input_required}");
    let message = params["message"].as_str().unwrap_or_default();
    assert!(message.contains("plan_elicit_1"));
    assert!(message.contains("Cordon node-1"));
    assert!(message.contains("unschedulable"));
    let schema = &params["requestedSchema"];
    assert_eq!(
        schema["properties"]["decision"]["enum"],
        json!(["approve", "deny"])
    );
    assert_eq!(schema["properties"]["confirm_plan_id"]["type"], "string");
    assert_eq!(
        freelens_core::load_plan(&paths, &plan.plan_id)
            .expect("plan")
            .status,
        freelens_core::PlanStatus::Pending
    );

    // Tampered requestState is rejected without mutating the plan.
    let mut tampered = request_state.clone();
    let last = tampered.pop().expect("state");
    tampered.push(if last == 'A' { 'B' } else { 'A' });
    let approve_response = json!({
        "approval": {
            "action": "accept",
            "content": {"decision": "approve", "confirm_plan_id": plan.plan_id}
        }
    });
    let tampered_result = modern_tool_call(
        &server,
        32,
        "change_apply",
        args.clone(),
        Some(&tampered),
        Some(approve_response.clone()),
        &form_caps,
    )
    .await;
    assert_eq!(
        tampered_result["result"]["isError"], true,
        "{tampered_result}"
    );
    assert_eq!(
        freelens_core::load_plan(&paths, &plan.plan_id)
            .expect("plan")
            .status,
        freelens_core::PlanStatus::Pending
    );

    // Wrong confirm_plan_id is rejected without mutating the plan.
    let wrong_confirm = json!({
        "approval": {
            "action": "accept",
            "content": {"decision": "approve", "confirm_plan_id": "plan_wrong"}
        }
    });
    let wrong_result = modern_tool_call(
        &server,
        33,
        "change_apply",
        args.clone(),
        Some(&request_state),
        Some(wrong_confirm),
        &form_caps,
    )
    .await;
    assert_eq!(wrong_result["result"]["isError"], true, "{wrong_result}");
    assert_eq!(
        freelens_core::load_plan(&paths, &plan.plan_id)
            .expect("plan")
            .status,
        freelens_core::PlanStatus::Pending
    );

    // Human decline/cancel returns non-error approval_required without mutating.
    let decline = json!({"approval": {"action": "decline"}});
    let decline_result = modern_tool_call(
        &server,
        34,
        "change_apply",
        args.clone(),
        Some(&request_state),
        Some(decline),
        &form_caps,
    )
    .await;
    assert!(
        !decline_result["result"]["isError"]
            .as_bool()
            .unwrap_or(false),
        "{decline_result}"
    );
    assert_eq!(
        decline_result["result"]["structuredContent"]["status"],
        "approval_required"
    );
    assert_eq!(
        freelens_core::load_plan(&paths, &plan.plan_id)
            .expect("plan")
            .status,
        freelens_core::PlanStatus::Pending
    );

    // Human approve + exact confirm_plan_id approves out-of-band as
    // mcp-elicitation, then attempts execution through the existing path.
    let approve_result = modern_tool_call(
        &server,
        35,
        "change_apply",
        args.clone(),
        Some(&request_state),
        Some(approve_response),
        &form_caps,
    )
    .await;
    assert!(approve_result["result"].is_object(), "{approve_result}");
    let approved = freelens_core::load_plan(&paths, &plan.plan_id).expect("approved plan");
    assert_eq!(approved.status, freelens_core::PlanStatus::Approved);
    assert_eq!(approved.decided_by.as_deref(), Some("mcp-elicitation"));
    assert!(
        approved
            .approval_id
            .as_deref()
            .is_some_and(|id| id.starts_with("appr_"))
    );

    // Human deny marks the second plan denied with the elicitation reason.
    let plan2_args = json!({"plan_id": plan2.plan_id, "elicitation": true});
    let plan2_input = modern_tool_call(
        &server,
        36,
        "change_apply",
        plan2_args.clone(),
        None,
        None,
        &form_caps,
    )
    .await;
    let plan2_state = plan2_input["result"]["requestState"]
        .as_str()
        .expect("plan2 requestState");
    let deny_response = json!({
        "approval": {
            "action": "accept",
            "content": {"decision": "deny", "confirm_plan_id": plan2.plan_id}
        }
    });
    let deny_result = modern_tool_call(
        &server,
        37,
        "change_apply",
        plan2_args,
        Some(plan2_state),
        Some(deny_response),
        &form_caps,
    )
    .await;
    assert_eq!(deny_result["result"]["isError"], true, "{deny_result}");
    assert_eq!(
        deny_result["result"]["structuredContent"]["error"]["code"], "ApprovalDenied",
        "{deny_result}"
    );
    let denied = freelens_core::load_plan(&paths, &plan2.plan_id).expect("denied plan");
    assert_eq!(denied.status, freelens_core::PlanStatus::Denied);
    assert_eq!(denied.decided_by.as_deref(), Some("mcp-elicitation"));
    assert_eq!(denied.error.as_deref(), Some("denied via MCP elicitation"));
}
