//! Bridge configuration, default socket/token locations and token generation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use freelens_core::StatePaths;
use uuid::Uuid;

/// Runtime paths and defaults for a bridge server or client.
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub socket_path: PathBuf,
    pub token_path: PathBuf,
    pub state: StatePaths,
    pub kubeconfig: Option<PathBuf>,
}

impl BridgeConfig {
    /// Default paths from the environment.
    ///
    /// Socket: `$XDG_RUNTIME_DIR/freelens/agent.sock` if set, else
    /// `$XDG_STATE_HOME/freelens/agent.sock`, else
    /// `$HOME/.local/state/freelens/agent.sock`. The token lives next to the
    /// socket as `bridge.token`. State uses `StatePaths::from_env()`.
    #[must_use]
    pub fn default_paths() -> Self {
        let socket_path = default_socket_path();
        let token_path = token_path_for_socket(&socket_path);
        Self {
            socket_path,
            token_path,
            state: StatePaths::from_env(),
            kubeconfig: None,
        }
    }

    /// Hermetic configuration rooted at `root`: `root/agent.sock`,
    /// `root/bridge.token` and state rooted at `root`.
    #[must_use]
    pub fn for_state_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let socket_path = root.join("agent.sock");
        let token_path = root.join("bridge.token");
        Self {
            socket_path,
            token_path,
            state: StatePaths::new(root),
            kubeconfig: None,
        }
    }

    /// Path of the cross-process lock file for this bridge configuration.
    ///
    /// Defaults to `agent.lock` next to the socket; can be overridden with
    /// `FREELENS_BRIDGE_LOCK_PATH`.
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        lock_path_for_socket(&self.socket_path)
    }
}

/// Resolve the default bridge socket path from the environment.
#[must_use]
pub fn default_socket_path() -> PathBuf {
    if let Some(runtime) = env_if_set("XDG_RUNTIME_DIR") {
        return PathBuf::from(runtime).join("freelens").join("agent.sock");
    }
    if let Some(state_home) = env_if_set("XDG_STATE_HOME") {
        return PathBuf::from(state_home)
            .join("freelens")
            .join("agent.sock");
    }
    if let Some(home) = env_if_set("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("freelens")
            .join("agent.sock");
    }
    std::env::temp_dir().join("freelens").join("agent.sock")
}

/// Resolve the default bridge token path next to [`default_socket_path`].
#[must_use]
pub fn default_token_path() -> PathBuf {
    token_path_for_socket(&default_socket_path())
}

/// Resolve the bridge lock path for a socket path.
///
/// The default is `agent.lock` in the socket's parent directory. Setting
/// `FREELENS_BRIDGE_LOCK_PATH` overrides the location.
#[must_use]
pub fn lock_path_for_socket(socket_path: &Path) -> PathBuf {
    if let Some(overridden) = env_if_set("FREELENS_BRIDGE_LOCK_PATH") {
        return PathBuf::from(overridden);
    }
    socket_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(
            || PathBuf::from("agent.lock"),
            |parent| parent.join("agent.lock"),
        )
}

fn token_path_for_socket(socket_path: &Path) -> PathBuf {
    socket_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(
            || PathBuf::from("bridge.token"),
            |parent| parent.join("bridge.token"),
        )
}

fn env_if_set(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// Per-launch bearer token: two UUIDv4 simple strings concatenated (64 hex chars).
pub(crate) fn generate_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
