//! Coding-agent integration installer for Claude Code, Codex and DSH.
//!
//! Every operation plans first and mutates nothing unless
//! [`InstallRequest::apply`] is true and `dry_run` is false. Existing files
//! are backed up before modification, owned files are recorded in manifests,
//! and MCP registration uses the official CLIs (`claude mcp`, `codex mcp`,
//! `dsh plugin`) rather than hand-editing user configuration files.
//!
//! Ownership is tracked per directory with `.freelens-manifest.json` files
//! (skills roots and the generated DSH bundle under the Freelens data
//! directory). Uninstall only removes entries recorded in those manifests and
//! never touches unrelated settings or secrets.

mod dsh;
mod mcp;
mod plan;
mod runner;
mod skills;

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Supported coding agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    /// Claude Code (`~/.claude/skills`, `claude mcp ...`).
    Claude,
    /// OpenAI Codex CLI (`~/.agents/skills`, `codex mcp ...`).
    Codex,
    /// DeepSeek Harness (`~/.agents/skills`, generated DSH bundle).
    Dsh,
}

impl AgentKind {
    /// All supported agents in deterministic order.
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Dsh];

    /// Lowercase canonical name used in manifests and serialized reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Dsh => "dsh",
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentKind {
    type Err = InstallError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "dsh" => Ok(Self::Dsh),
            other => Err(InstallError::UnknownAgent(other.to_string())),
        }
    }
}

/// Request passed to [`install`], [`uninstall`], and [`status`].
///
/// A request is a dry-run unless both `apply` is true and `dry_run` is false.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRequest {
    /// Agent integration to manage.
    pub agent: AgentKind,
    /// DSH profile name. Required for DSH; falls back to the `DSH_PROFILE`
    /// environment variable when omitted.
    pub profile: Option<String>,
    /// Path to the `freelens` executable. Relative paths are resolved against
    /// the current directory; the stored/planned command always uses the
    /// absolute path.
    pub binary_path: PathBuf,
    /// Explicitly request a dry-run even when `apply` is true.
    pub dry_run: bool,
    /// Allow mutations. Without this flag nothing on disk or in agent
    /// configuration is changed.
    pub apply: bool,
    /// Replace conflicting or locally modified owned files.
    pub force: bool,
    /// Override the home directory (used by tests and portable installs).
    pub home_dir: Option<PathBuf>,
    /// Override the PATH used to locate `claude`, `codex`, and `dsh` (and pass
    /// to child processes, used by tests with mock CLIs).
    pub path_env: Option<String>,
}

impl InstallRequest {
    /// Create a dry-run request for `agent` with the given Freelens binary.
    #[must_use]
    pub fn new(agent: AgentKind, binary_path: impl Into<PathBuf>) -> Self {
        Self {
            agent,
            profile: None,
            binary_path: binary_path.into(),
            dry_run: false,
            apply: false,
            force: false,
            home_dir: None,
            path_env: None,
        }
    }
}

/// Which operation produced an [`InstallReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportOperation {
    /// Installing MCP registration, skills, and (for DSH) the bundle.
    Install,
    /// Removing owned MCP registration, skills, and (for DSH) the bundle.
    Uninstall,
    /// Read-only status inspection.
    Status,
}

/// Outcome state of an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    /// Desired state is already present; nothing to do.
    Unchanged,
    /// Dry-run found changes that would be applied.
    Planned,
    /// Apply completed all planned changes (install operation).
    Installed,
    /// Apply completed all planned removals (uninstall operation).
    Uninstalled,
    /// Nothing owned by Freelens was found (uninstall/status).
    NotInstalled,
    /// Status found only part of the integration present.
    Partial,
    /// Dry-run or status found conflicts that require `force` to replace.
    Conflict,
}

/// Kind of a planned or reported action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// Create a new owned file.
    CreateFile,
    /// Replace an existing owned file (after a backup).
    UpdateFile,
    /// Remove an owned file (after a backup).
    RemoveFile,
    /// Remove an empty owned directory.
    RemoveDir,
    /// Back up an existing file before modifying or removing it.
    BackupFile,
    /// Run an agent CLI command.
    RunCommand,
    /// A component is already in the desired state.
    Keep,
    /// A conflict blocks the operation until `force` is used.
    Conflict,
}

/// One planned or performed action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    /// Action category.
    pub kind: ActionKind,
    /// File path or formatted command line.
    pub target: String,
    /// Optional detail such as a SHA-256 digest or backup destination.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Serializable result of [`install`], [`uninstall`], or [`status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    /// Agent integration this report is about.
    pub agent: AgentKind,
    /// Operation that produced the report.
    pub operation: ReportOperation,
    /// DSH profile, when the agent is DSH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Overall outcome state.
    pub status: ReportStatus,
    /// Whether the integration is fully installed after this operation.
    pub installed: bool,
    /// Whether no mutation was attempted (apply false, explicit dry-run, or
    /// status inspection).
    pub dry_run: bool,
    /// Whether apply actually performed at least one mutation.
    pub applied: bool,
    /// Structured actions in execution order.
    pub actions: Vec<Action>,
    /// Human-readable plan lines (exact files and commands).
    pub plan: Vec<String>,
    /// Non-fatal warnings (for example a missing CLI during dry-run).
    pub warnings: Vec<String>,
    /// Conflicts found during planning.
    pub conflicts: Vec<String>,
    /// Result of post-apply verification, when apply ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
}

/// Errors returned by the installer.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// Unknown agent name passed to [`AgentKind::from_str`].
    #[error("unknown agent `{0}`; expected claude, codex, or dsh")]
    UnknownAgent(String),
    /// No home directory could be determined.
    #[error("missing home directory; pass home_dir or set HOME")]
    HomeNotFound,
    /// The Freelens binary path is empty or unusable.
    #[error("invalid binary path: {0}")]
    InvalidBinaryPath(String),
    /// DSH was selected without a profile flag or `DSH_PROFILE`.
    #[error("DSH requires a profile: pass profile or set DSH_PROFILE")]
    MissingProfile,
    /// The DSH profile name is not safe/valid.
    #[error("invalid DSH profile name `{0}`")]
    InvalidProfile(String),
    /// An agent CLI was not found on PATH.
    #[error("`{cli}` CLI not found; {hint}")]
    CliNotFound {
        /// CLI name (`claude`, `codex`, `dsh`).
        cli: &'static str,
        /// Actionable hint.
        hint: String,
    },
    /// An agent CLI exited unsuccessfully.
    #[error("command `{command}` failed with exit code {code}")]
    CommandFailed {
        /// Formatted command line.
        command: String,
        /// Exit code, or -1 when terminated by a signal.
        code: i32,
    },
    /// An agent CLI process could not be started.
    #[error("command `{command}` could not be started: {source}")]
    CommandSpawn {
        /// Program path/name.
        command: String,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// Post-apply verification did not observe the expected state.
    #[error("verification failed after {operation}: {detail}")]
    VerificationFailed {
        /// Operation name.
        operation: &'static str,
        /// What verification expected.
        detail: String,
    },
    /// Existing state conflicts with the requested state.
    #[error("conflict at {target}: {reason}; re-run with force to replace")]
    Conflict {
        /// Conflicting path or registration.
        target: String,
        /// Why the existing state conflicts.
        reason: String,
    },
    /// An ownership manifest could not be parsed.
    #[error("invalid ownership manifest at {path:?}: {reason}")]
    InvalidManifest {
        /// Manifest path.
        path: PathBuf,
        /// Parse/validation reason.
        reason: String,
    },
    /// Filesystem operation failed.
    #[error("I/O error at {path:?}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// Serialization failed.
    #[error("serialization error: {0}")]
    Serialization(String),
}

/// Plan and (with `apply`) install the integration for `req.agent`.
///
/// Without `apply` (or with `dry_run`) this returns the exact commands and
/// files that would be changed and touches nothing.
pub fn install(req: &InstallRequest) -> Result<InstallReport, InstallError> {
    let ctx = plan::Ctx::new(req, ReportOperation::Install)?;
    match req.agent {
        AgentKind::Claude | AgentKind::Codex => {
            let spec = mcp::McpSpec::for_agent(req.agent, &ctx.binary_display)
                .ok_or_else(|| InstallError::UnknownAgent(req.agent.to_string()))?;
            mcp::install(&ctx, &spec)
        }
        AgentKind::Dsh => dsh::install(&ctx),
    }
}

/// Plan and (with `apply`) remove only the entries owned by Freelens.
pub fn uninstall(req: &InstallRequest) -> Result<InstallReport, InstallError> {
    let ctx = plan::Ctx::new(req, ReportOperation::Uninstall)?;
    match req.agent {
        AgentKind::Claude | AgentKind::Codex => {
            let spec = mcp::McpSpec::for_agent(req.agent, &ctx.binary_display)
                .ok_or_else(|| InstallError::UnknownAgent(req.agent.to_string()))?;
            mcp::uninstall(&ctx, &spec)
        }
        AgentKind::Dsh => dsh::uninstall(&ctx),
    }
}

/// Inspect the installed state without modifying anything.
pub fn status(req: &InstallRequest) -> Result<InstallReport, InstallError> {
    let ctx = plan::Ctx::new(req, ReportOperation::Status)?;
    match req.agent {
        AgentKind::Claude | AgentKind::Codex => {
            let spec = mcp::McpSpec::for_agent(req.agent, &ctx.binary_display)
                .ok_or_else(|| InstallError::UnknownAgent(req.agent.to_string()))?;
            mcp::status(&ctx, &spec)
        }
        AgentKind::Dsh => dsh::status(&ctx),
    }
}
