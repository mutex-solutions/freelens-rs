//! Local bridge daemon and typed RPC client for Freelens.
//!
//! The bridge exposes the shared `freelens-core` read and change-approval
//! operations over a Unix-domain socket (or a loopback named pipe on Windows)
//! using the `freelens.bridge/v1` newline-delimited JSON protocol. Access is
//! restricted by a per-launch bearer token file with mode 0600 and, on Unix,
//! a peer UID check. A cross-process `agent.lock` file prevents concurrent
//! daemons.

pub mod client;
pub mod config;
mod lock;
pub mod methods;
pub mod protocol;
pub mod server;
mod transport;

pub use client::{
    is_running, is_running_default, request, request_default, request_with_timeout,
    wait_for_approval,
};
pub use config::{BridgeConfig, default_socket_path, default_token_path, lock_path_for_socket};
pub use protocol::{BridgeError, BridgeEvent, MAX_MESSAGE_BYTES, METHODS, WireError};
pub use server::{BridgeHandle, start_server};

/// Protocol version carried by every request, response and event envelope.
pub const PROTOCOL: &str = "freelens.bridge/v1";

/// Crate version reported by `hello`, `capabilities` and `health`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
