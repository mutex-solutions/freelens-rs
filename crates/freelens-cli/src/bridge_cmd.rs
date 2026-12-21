//! CLI commands for the bridge daemon.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use freelens_bridge::{BridgeConfig, BridgeError};
use freelens_core::CoreError;
use serde_json::json;

use crate::Cli;
use crate::format::{
    Envelope, OutputFormat, parse_output, print_envelope, print_json, render_table,
};

#[derive(Debug, Clone, Args)]
pub struct DaemonArgs {
    /// Unix socket path (default: $XDG_RUNTIME_DIR/freelens/agent.sock or state dir)
    #[arg(long, value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// Per-launch bearer token file path
    #[arg(long = "token-file", value_name = "PATH")]
    pub token_file: Option<PathBuf>,
    /// State directory for plans/audit (default: $FREELENS_STATE_DIR or XDG state dir)
    #[arg(long = "state-dir", value_name = "PATH")]
    pub state_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BridgeCommand {
    /// Show bridge daemon status/health
    Status,
    /// Call a bridge RPC method (debug/scripting)
    Call {
        method: String,
        /// JSON object of parameters
        #[arg(long, value_name = "JSON")]
        params: Option<String>,
    },
}

pub(crate) fn bridge_err(err: BridgeError) -> CoreError {
    match err {
        BridgeError::Remote { code, message, .. } => match code.as_str() {
            "not_found" => CoreError::NotFound(message),
            "timeout" => CoreError::Timeout(message),
            "conflict" => CoreError::Conflict(message),
            "approval_required" | "approval_denied" => CoreError::Approval(message),
            "invalid_params" => CoreError::InvalidArgument(message),
            _ => CoreError::Other(format!("{code}: {message}")),
        },
        BridgeError::AlreadyRunning(message) => CoreError::Conflict(message),
        BridgeError::InvalidParams(message) | BridgeError::InvalidRequest(message) => {
            CoreError::InvalidArgument(message)
        }
        BridgeError::MethodNotFound(message) => CoreError::Unsupported(message),
        BridgeError::Unauthorized(message) => {
            CoreError::Approval(format!("bridge auth: {message}"))
        }
        BridgeError::Timeout(message) => CoreError::Timeout(message),
        BridgeError::NotFound(message) => CoreError::NotFound(message),
        other => CoreError::Other(other.to_string()),
    }
}

pub async fn run_daemon(cli: &Cli, args: DaemonArgs) -> Result<i32, CoreError> {
    let mut config = BridgeConfig::default_paths();
    if let Some(socket) = args.socket {
        config.socket_path = socket;
    }
    if let Some(token_file) = args.token_file {
        config.token_path = token_file;
    }
    if let Some(state_dir) = args.state_dir {
        config.state = freelens_core::StatePaths::new(state_dir);
    }
    if let Some(kubeconfig) = cli.kubeconfig.clone() {
        config.kubeconfig = Some(kubeconfig);
    }
    let token_path = config.token_path.clone();
    let socket_path = config.socket_path.clone();
    let handle = freelens_bridge::start_server(config)
        .await
        .map_err(bridge_err)?;
    eprintln!(
        "freelens bridge listening on unix://{} (protocol {})",
        socket_path.display(),
        handle.protocol
    );
    eprintln!("token file: {}", token_path.display());
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .map_err(CoreError::Io)?;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    eprintln!("shutting down bridge");
    handle.shutdown().await;
    Ok(0)
}

pub async fn run_bridge(cli: &Cli, command: BridgeCommand) -> Result<i32, CoreError> {
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match command {
        BridgeCommand::Status => {
            let running = freelens_bridge::is_running_default().await;
            let socket = freelens_bridge::default_socket_path();
            let token = freelens_bridge::default_token_path();
            let data = if running {
                let health = freelens_bridge::request_default("health", json!({}))
                    .await
                    .map_err(bridge_err)?;
                json!({
                    "running": true,
                    "protocol": freelens_bridge::PROTOCOL,
                    "socket_path": socket,
                    "token_path": token,
                    "health": health,
                })
            } else {
                json!({
                    "running": false,
                    "protocol": freelens_bridge::PROTOCOL,
                    "socket_path": socket,
                    "token_path": token,
                })
            };
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(data, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    let running = data["running"].as_bool().unwrap_or(false);
                    println!(
                        "Bridge:     {}",
                        if running { "running" } else { "offline" }
                    );
                    println!("Socket:     {}", socket.display());
                    println!("Token file: {}", token.display());
                    if running && let Some(health) = data.get("health") {
                        let version = health.get("version").and_then(|v| v.as_str()).unwrap_or("");
                        let pending = health
                            .get("pending_approvals")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let clients = health.get("clients").and_then(|v| v.as_u64()).unwrap_or(0);
                        println!("Version:    {version}");
                        println!("Pending:    {pending} approvals");
                        println!("Clients:    {clients}");
                    }
                }
            }
            Ok(0)
        }
        BridgeCommand::Call { method, params } => {
            let params_value = match params.as_deref() {
                Some(raw) => serde_json::from_str(raw).map_err(|err| {
                    CoreError::InvalidArgument(format!("invalid --params JSON: {err}"))
                })?,
                None => json!({}),
            };
            let data = freelens_bridge::request_default(&method, params_value)
                .await
                .map_err(bridge_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(data, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    let headers: Vec<String> =
                        ["FIELD", "VALUE"].into_iter().map(str::to_string).collect();
                    let rows: Vec<Vec<String>> = data
                        .as_object()
                        .map(|object| {
                            object
                                .iter()
                                .map(|(key, value)| vec![key.clone(), value.to_string()])
                                .collect()
                        })
                        .unwrap_or_default();
                    if rows.is_empty() {
                        print_json(&data)?;
                    } else {
                        print!("{}", render_table(&headers, &rows));
                    }
                }
            }
            Ok(0)
        }
    }
}
