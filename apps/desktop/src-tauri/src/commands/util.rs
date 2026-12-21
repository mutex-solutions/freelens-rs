//! Shared helpers for the desktop commands.

use std::path::{Path, PathBuf};

use freelens_core::{CoreError, StatePaths};

use crate::commands::ApiError;

pub(crate) fn invalid_argument(message: impl Into<String>) -> ApiError {
    CoreError::InvalidArgument(message.into()).into()
}

pub(crate) fn not_found(message: impl Into<String>) -> ApiError {
    CoreError::NotFound(message.into()).into()
}

pub(crate) fn unsupported(message: impl Into<String>) -> ApiError {
    CoreError::Unsupported(message.into()).into()
}

pub(crate) fn other(message: impl Into<String>) -> ApiError {
    CoreError::Other(message.into()).into()
}

pub(crate) fn command_not_found(program: &str, env_var: &str) -> ApiError {
    unsupported(format!(
        "{program} binary not found; install {program} or set {env_var} to its path"
    ))
}

/// kubectl binary path: `KUBECTL_BIN` override, else `kubectl` on PATH.
pub(crate) fn kubectl_binary() -> String {
    std::env::var("KUBECTL_BIN")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "kubectl".to_string())
}

/// Validate a lowercase identifier used as a file stem (`[a-z0-9][a-z0-9_-]*`).
pub(crate) fn validate_safe_name(name: &str, label: &str, max_len: usize) -> Result<(), ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(invalid_argument(format!("{label} must not be empty")));
    }
    if trimmed.len() > max_len {
        return Err(invalid_argument(format!(
            "{label} must be at most {max_len} characters"
        )));
    }
    let mut chars = trimmed.chars();
    let first = chars.next().unwrap_or_default();
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err(invalid_argument(format!(
            "{label} {trimmed:?} must start with a lowercase letter or digit"
        )));
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
        return Err(invalid_argument(format!(
            "{label} {trimmed:?} may contain only lowercase letters, digits, '-' and '_'"
        )));
    }
    Ok(())
}

/// Resolve the Freelens config root: `$XDG_CONFIG_HOME/freelens`, then
/// `$HOME/.config/freelens`, then the state root.
pub(crate) fn resolve_config_root(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
    state_root: &Path,
) -> PathBuf {
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return xdg.join("freelens");
    }
    if let Some(home) = home.filter(|p| !p.as_os_str().is_empty()) {
        return home.join(".config").join("freelens");
    }
    state_root.to_path_buf()
}

pub(crate) fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn config_root() -> PathBuf {
    let xdg = env_path("XDG_CONFIG_HOME");
    let home = env_path("HOME");
    let state = StatePaths::from_env().root;
    resolve_config_root(xdg.as_deref(), home.as_deref(), &state)
}

pub(crate) fn non_empty_string(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn require_non_empty(value: &str, label: &str) -> Result<String, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid_argument(format!("{label} must not be empty")));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn validate_token_arg(value: &str, label: &str) -> Result<String, ApiError> {
    let trimmed = require_non_empty(value, label)?;
    if trimmed.starts_with('-') {
        return Err(invalid_argument(format!("{label} must not start with '-'")));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid_argument(format!(
            "{label} must not contain whitespace or control characters"
        )));
    }
    Ok(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_safe_names() {
        assert!(validate_safe_name("demo-theme_1", "name", 64).is_ok());
        assert!(validate_safe_name("../escape", "name", 64).is_err());
        assert!(validate_safe_name("UpperCase", "name", 64).is_err());
        assert!(validate_safe_name("-leading", "name", 64).is_err());
        assert!(validate_safe_name("", "name", 64).is_err());
        assert!(validate_safe_name("has space", "name", 64).is_err());
        assert!(validate_safe_name(&"a".repeat(65), "name", 64).is_err());
    }

    #[test]
    fn resolves_config_root_precedence() {
        let state = Path::new("/tmp/state");
        assert_eq!(
            resolve_config_root(Some(Path::new("/xdg")), Some(Path::new("/home/u")), state),
            PathBuf::from("/xdg/freelens")
        );
        assert_eq!(
            resolve_config_root(None, Some(Path::new("/home/u")), state),
            PathBuf::from("/home/u/.config/freelens")
        );
        assert_eq!(resolve_config_root(None, None, state), PathBuf::from(state));
    }
}
