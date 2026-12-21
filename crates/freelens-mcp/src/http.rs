//! Loopback Streamable HTTP transport for the Freelens MCP server.
//!
//! The listener only accepts loopback addresses. Every request is checked for
//! an allowed loopback `Host`, an allowed loopback `Origin` when present, and
//! an `Authorization: Bearer <token>` header matching the 0600 token file.
//! Logs go to stderr only and never include the token value.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use uuid::Uuid;

use crate::McpOptions;
use crate::server::FreelensServer;

/// Options for the loopback Streamable HTTP MCP transport.
#[derive(Debug, Clone)]
pub struct HttpOptions {
    /// Loopback bind address, for example `127.0.0.1:38471` or `[::1]:38471`.
    pub bind: String,
    /// Path to the bearer token file (0600 when created by the server).
    pub token_file: PathBuf,
}

/// Bind a loopback listener and serve MCP over Streamable HTTP until stopped.
///
/// The bind address must parse as a `SocketAddr` with a loopback IP; wildcard
/// or non-loopback addresses are rejected. Logs (listening URL and token file
/// path, never the token value) are written to stderr only.
pub async fn run_http(options: McpOptions, http: HttpOptions) -> anyhow::Result<()> {
    crate::init_stderr_tracing();
    let addr = parse_bind_address(&http.bind)?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind MCP HTTP listener on {addr}"))?;
    let local_addr = listener
        .local_addr()
        .context("failed to read MCP HTTP listener address")?;
    let _ = ensure_token_file(&http.token_file)?;
    eprintln!("freelens MCP HTTP listening on http://{local_addr}/mcp (loopback only)");
    eprintln!("bearer token file: {}", http.token_file.display());
    tokio::select! {
        result = serve_http(listener, options, http.token_file) => result,
        _ = tokio::signal::ctrl_c() => {
            eprintln!("freelens MCP HTTP server stopping on interrupt");
            Ok(())
        }
    }
}

/// Serve MCP over Streamable HTTP on an already-bound loopback listener.
///
/// Useful for tests and the CLI. Nothing is written to stdout.
pub async fn serve_http(
    listener: tokio::net::TcpListener,
    options: McpOptions,
    token_file: PathBuf,
) -> anyhow::Result<()> {
    let local_addr = listener
        .local_addr()
        .context("failed to read MCP HTTP listener address")?;
    if !local_addr.ip().is_loopback() {
        bail!(
            "refusing to serve MCP HTTP on non-loopback listener {local_addr}: \
             freelens MCP HTTP transport listens on loopback only (127.0.0.1 or ::1)"
        );
    }
    let port = local_addr.port();
    let token = ensure_token_file(&token_file)?;
    let app = build_router(options, token, port);
    axum::serve(listener, app)
        .await
        .context("MCP HTTP server failed")?;
    Ok(())
}

fn parse_bind_address(bind: &str) -> anyhow::Result<SocketAddr> {
    let trimmed = bind.trim();
    if trimmed.is_empty() {
        bail!(
            "MCP HTTP bind address must not be empty \
             (expected a loopback address such as 127.0.0.1:38471 or [::1]:38471)"
        );
    }
    let addr: SocketAddr = trimmed.parse().with_context(|| {
        format!(
            "invalid MCP HTTP bind address {bind:?} \
             (expected a loopback SocketAddr such as 127.0.0.1:38471 or [::1]:38471)"
        )
    })?;
    if !addr.ip().is_loopback() {
        bail!(
            "refusing to bind non-loopback address {addr}: \
             freelens MCP HTTP transport listens on loopback only (127.0.0.1 or ::1)"
        );
    }
    Ok(addr)
}

fn build_router(options: McpOptions, token: String, port: u16) -> Router {
    let server = FreelensServer::new(options);
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts(loopback_hosts(port))
        .with_allowed_origins(loopback_origins(port));
    let service: StreamableHttpService<FreelensServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(server.clone()),
            Arc::new(LocalSessionManager::default()),
            config,
        );
    let state = SecurityState { token, port };
    Router::new()
        .route_service("/mcp", service)
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(state, security_middleware))
}

fn loopback_hosts(port: u16) -> Vec<String> {
    vec![
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ]
}

fn loopback_origins(port: u16) -> Vec<String> {
    loopback_hosts(port)
        .into_iter()
        .map(|host| format!("http://{host}"))
        .collect()
}

#[derive(Clone)]
struct SecurityState {
    token: String,
    port: u16,
}

async fn security_middleware(
    State(state): State<SecurityState>,
    request: Request,
    next: Next,
) -> Response {
    if let Err(message) = validate_host(request.headers(), state.port) {
        return forbidden_response(message);
    }
    if let Err(message) = validate_origin(request.headers(), state.port) {
        return forbidden_response(message);
    }
    if !authorized(request.headers(), &state.token) {
        return unauthorized_response();
    }
    next.run(request).await
}

fn validate_host(headers: &HeaderMap, port: u16) -> Result<(), &'static str> {
    let mut values = headers.get_all(header::HOST).iter();
    let Some(value) = values.next() else {
        return Err("Host header is required and must be a loopback authority");
    };
    if values.next().is_some() {
        return Err("multiple Host headers are not allowed");
    }
    let host = value
        .to_str()
        .map_err(|_| "Host header is not valid ASCII")?;
    if host.contains('@') {
        return Err("Host header must be a loopback authority without userinfo");
    }
    let authority =
        Authority::try_from(host).map_err(|_| "Host header must be a loopback authority")?;
    if authority.port_u16() != Some(port) {
        return Err("Host header port does not match the MCP listener port");
    }
    let host_name = authority
        .host()
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if !matches!(host_name.as_str(), "127.0.0.1" | "localhost" | "::1") {
        return Err("Host header must be a loopback authority");
    }
    Ok(())
}

fn validate_origin(headers: &HeaderMap, port: u16) -> Result<(), &'static str> {
    let mut values = headers.get_all(header::ORIGIN).iter();
    let Some(value) = values.next() else {
        return Ok(());
    };
    if values.next().is_some() {
        return Err("multiple Origin headers are not allowed");
    }
    let origin = value
        .to_str()
        .map_err(|_| "Origin header is not valid ASCII")?
        .trim();
    let allowed = loopback_origins(port);
    if allowed
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(origin))
    {
        Ok(())
    } else {
        Err("Origin header is not an allowed loopback origin")
    }
}

fn authorized(headers: &HeaderMap, expected: &str) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let Ok(value) = value.to_str() else {
        return false;
    };
    let Some((scheme, credentials)) = value.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") || credentials.is_empty() {
        return false;
    }
    constant_time_eq(credentials.as_bytes(), expected.as_bytes())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in left.iter().zip(right) {
        diff |= left ^ right;
    }
    diff == 0
}

async fn not_found() -> Response {
    json_error(
        StatusCode::NOT_FOUND,
        "not_found",
        "route not found; the MCP endpoint is /mcp",
    )
}

fn unauthorized_response() -> Response {
    let mut response = json_error(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "missing or invalid bearer token",
    );
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

fn forbidden_response(message: &str) -> Response {
    json_error(StatusCode::FORBIDDEN, "forbidden", message)
}

fn json_error(status: StatusCode, error: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": error,
            "message": message,
        })),
    )
        .into_response()
}

fn ensure_token_file(token_file: &Path) -> anyhow::Result<String> {
    if let Ok(contents) = std::fs::read_to_string(token_file) {
        let token = contents.trim();
        if !token.is_empty() {
            return Ok(token.to_string());
        }
    }
    let token = generate_token();
    create_private_parent_dirs(token_file)?;
    write_token_file(token_file, &token)?;
    Ok(token)
}

fn generate_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn create_private_parent_dirs(token_file: &Path) -> anyhow::Result<()> {
    let Some(parent) = token_file.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent.exists() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut current = parent.to_path_buf();
    while !current.exists() {
        missing.push(current.clone());
        match current.parent() {
            Some(next) if next != current && !next.as_os_str().is_empty() => {
                current = next.to_path_buf();
            }
            _ => break,
        }
    }
    for dir in missing.iter().rev() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            use std::os::unix::fs::PermissionsExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("failed to create token directory {}", dir.display()))?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("failed to secure token directory {}", dir.display()))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("failed to create token directory {}", dir.display()))?;
        }
    }
    Ok(())
}

fn write_token_file(token_file: &Path, token: &str) -> anyhow::Result<()> {
    use std::io::Write;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(token_file)
        .with_context(|| format!("failed to open token file {}", token_file.display()))?;
    file.write_all(token.as_bytes())
        .with_context(|| format!("failed to write token file {}", token_file.display()))?;
    file.sync_all()
        .with_context(|| format!("failed to sync token file {}", token_file.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(token_file, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("failed to secure token file {}", token_file.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_validation_accepts_only_loopback_socket_addrs() {
        assert_eq!(
            parse_bind_address("127.0.0.1:38471").expect("ipv4 loopback"),
            "127.0.0.1:38471".parse::<SocketAddr>().expect("addr")
        );
        assert_eq!(
            parse_bind_address("[::1]:38471").expect("ipv6 loopback"),
            "[::1]:38471".parse::<SocketAddr>().expect("addr")
        );
        assert_eq!(
            parse_bind_address("127.0.0.1:0").expect("ephemeral loopback"),
            "127.0.0.1:0".parse::<SocketAddr>().expect("addr")
        );

        for rejected in [
            "0.0.0.0:38471",
            "[::]:38471",
            "192.168.1.10:38471",
            "10.0.0.1:38471",
            "localhost:38471",
            "127.0.0.1",
            "not-an-address",
            "",
        ] {
            let error = parse_bind_address(rejected).expect_err("bind address must be rejected");
            let message = error.to_string();
            assert!(
                message.contains("loopback") || message.contains("bind address"),
                "unexpected error for {rejected:?}: {message}"
            );
        }
        for rejected in ["0.0.0.0:38471", "[::]:38471", "192.168.1.10:38471"] {
            let message = parse_bind_address(rejected)
                .expect_err("non-loopback bind must fail")
                .to_string();
            assert!(
                message.contains("loopback only"),
                "non-loopback error must say loopback only: {message}"
            );
        }
    }

    #[test]
    fn token_generation_creates_private_file_and_dir_then_reuses_token() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let token_file = dir.path().join("state").join("mcp.token");

        let token = ensure_token_file(&token_file).expect("generate token");
        assert!(token.len() >= 32, "token length {}", token.len());
        assert!(token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()));
        let contents = std::fs::read_to_string(&token_file).expect("token file");
        assert_eq!(contents, token);
        let file_mode = std::fs::metadata(&token_file)
            .expect("token metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = std::fs::metadata(token_file.parent().expect("parent"))
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);

        let again = ensure_token_file(&token_file).expect("reuse token");
        assert_eq!(again, token);
        assert_eq!(
            std::fs::read_to_string(&token_file).expect("token file"),
            token
        );
    }

    #[test]
    fn token_file_trim_reuses_existing_and_whitespace_regenerates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let token_file = dir.path().join("mcp.token");
        std::fs::write(&token_file, "  existing-token-value  \n").expect("write token");
        assert_eq!(
            ensure_token_file(&token_file).expect("reuse"),
            "existing-token-value"
        );
        assert_eq!(
            std::fs::read_to_string(&token_file).expect("token file"),
            "  existing-token-value  \n"
        );

        std::fs::write(&token_file, "   \n").expect("write whitespace");
        let regenerated = ensure_token_file(&token_file).expect("regenerate");
        assert_ne!(regenerated, "existing-token-value");
        assert_eq!(
            std::fs::read_to_string(&token_file).expect("token file"),
            regenerated
        );
    }

    #[test]
    fn host_origin_and_bearer_validation() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:38471"));
        assert!(validate_host(&headers, 38471).is_ok());
        headers.insert(header::HOST, HeaderValue::from_static("LOCALHOST:38471"));
        assert!(validate_host(&headers, 38471).is_ok());
        headers.insert(header::HOST, HeaderValue::from_static("[::1]:38471"));
        assert!(validate_host(&headers, 38471).is_ok());
        headers.insert(header::HOST, HeaderValue::from_static("evil.example"));
        assert!(validate_host(&headers, 38471).is_err());
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:1234"));
        assert!(validate_host(&headers, 38471).is_err());
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1"));
        assert!(validate_host(&headers, 38471).is_err());
        headers.remove(header::HOST);
        assert!(validate_host(&headers, 38471).is_err());

        let mut headers = HeaderMap::new();
        assert!(validate_origin(&headers, 38471).is_ok());
        for allowed in [
            "http://127.0.0.1:38471",
            "http://localhost:38471",
            "http://[::1]:38471",
        ] {
            headers.insert(
                header::ORIGIN,
                HeaderValue::from_str(allowed).expect("header"),
            );
            assert!(validate_origin(&headers, 38471).is_ok(), "{allowed}");
        }
        for rejected in [
            "http://evil.example",
            "https://127.0.0.1:38471",
            "http://127.0.0.1:1234",
            "http://127.0.0.1:38471/",
            "null",
        ] {
            headers.insert(
                header::ORIGIN,
                HeaderValue::from_str(rejected).expect("header"),
            );
            assert!(validate_origin(&headers, 38471).is_err(), "{rejected}");
        }

        let mut headers = HeaderMap::new();
        assert!(!authorized(&headers, "secret-token"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer secret-token"),
        );
        assert!(authorized(&headers, "secret-token"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer secret-token"),
        );
        assert!(authorized(&headers, "secret-token"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer wrong-token"),
        );
        assert!(!authorized(&headers, "secret-token"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Basic secret-token"),
        );
        assert!(!authorized(&headers, "secret-token"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer "));
        assert!(!authorized(&headers, "secret-token"));
    }
}
