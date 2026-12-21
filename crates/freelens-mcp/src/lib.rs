//! MCP server for Freelens.
//!
//! Exposes read-only Kubernetes/Helm tools plus approval-gated write tools
//! backed by `freelens-core`, embedded documentation resources and prompt
//! templates. Write tools accept `elicitation: true` on pending plans to
//! prompt the human in the MCP client: legacy clients with form elicitation
//! receive `elicitation/create`, while 2026-07-28 clients use MRTR
//! `InputRequiredResult` with an HMAC-bound, 300s-TTL `requestState`; clients
//! without elicitation support get a non-error `approval_required` fallback
//! with `how_to_approve`. Stdout is reserved for MCP JSON-RPC; logs go to
//! stderr.

mod bridge;
mod docs;
mod elicitation;
mod envelope;
mod http;
mod params;
mod planning;
mod server;
mod shape;

use anyhow::Context;
use rmcp::ServiceExt;
use tracing_subscriber::EnvFilter;

pub use crate::http::{HttpOptions, run_http, serve_http};
use crate::server::FreelensServer;

/// Options for starting the Freelens MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOptions {
    /// Read-only mode: hides every write/plan/approval tool from `tools/list`
    /// and rejects calls to them.
    pub read_only: bool,
}

impl Default for McpOptions {
    fn default() -> Self {
        Self { read_only: true }
    }
}

/// Run the Freelens MCP server over stdio until the client closes the pipe.
///
/// Logs and diagnostics are written to stderr only; stdout carries MCP
/// JSON-RPC messages exclusively.
pub async fn run_stdio(options: McpOptions) -> anyhow::Result<()> {
    init_stderr_tracing();
    let server = FreelensServer::new(options);
    let service = server
        .serve(rmcp::transport::stdio())
        .await
        .context("failed to start MCP stdio server")?;
    service
        .waiting()
        .await
        .context("MCP stdio server stopped unexpectedly")?;
    Ok(())
}

fn init_stderr_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .with_ansi(false)
        .try_init();
}
