//! Local state directory layout (plans, approvals, audit, temp files).

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{CoreError, Result};

/// Paths under the local Freelens state directory.
#[derive(Debug, Clone)]
pub struct StatePaths {
    pub root: PathBuf,
}

impl Default for StatePaths {
    fn default() -> Self {
        Self::from_env()
    }
}

impl StatePaths {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolve state root: `FREELENS_STATE_DIR`, else `$XDG_STATE_HOME/freelens`,
    /// else `$HOME/.local/state/freelens`, else a temp fallback.
    #[must_use]
    pub fn from_env() -> Self {
        if let Some(dir) = std::env::var_os("FREELENS_STATE_DIR").filter(|v| !v.is_empty()) {
            return Self::new(PathBuf::from(dir));
        }
        if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            return Self::new(PathBuf::from(dir).join("freelens"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Self::new(PathBuf::from(home).join(".local/state/freelens"));
        }
        Self::new(std::env::temp_dir().join("freelens-state"))
    }

    #[must_use]
    pub fn plans_dir(&self) -> PathBuf {
        self.root.join("plans")
    }

    #[must_use]
    pub fn audit_file(&self) -> PathBuf {
        self.root.join("audit.jsonl")
    }

    #[must_use]
    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    /// Create the directory layout with private permissions where supported.
    pub fn ensure(&self) -> Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(self.plans_dir())?;
        fs::create_dir_all(self.tmp_dir())?;
        restrict_dir(&self.root);
        restrict_dir(&self.plans_dir());
        restrict_dir(&self.tmp_dir());
        Ok(())
    }

    /// Path for a plan record file.
    #[must_use]
    pub fn plan_file(&self, plan_id: &str) -> PathBuf {
        self.plans_dir().join(format!("{plan_id}.json"))
    }
}

/// Atomic private write: write a sibling temp file with mode 0600, then rename.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        restrict_dir(parent);
    }
    let parent = path
        .parent()
        .ok_or_else(|| CoreError::Other(format!("path has no parent: {}", path.display())))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("freelens");
    let tmp = parent.join(format!(
        ".{file_name}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    restrict_file(path);
    Ok(())
}

pub(crate) fn restrict_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(path) {
            let mut permissions = metadata.permissions();
            if permissions.mode() & 0o777 != 0o700 {
                permissions.set_mode(0o700);
                let _ = fs::set_permissions(path, permissions);
            }
        }
    }
}

pub(crate) fn restrict_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(path) {
            let mut permissions = metadata.permissions();
            if permissions.mode() & 0o777 != 0o600 {
                permissions.set_mode(0o600);
                let _ = fs::set_permissions(path, permissions);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_private_layout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = StatePaths::new(dir.path().join("state"));
        paths.ensure().expect("ensure");
        assert!(paths.plans_dir().is_dir());
        assert!(paths.tmp_dir().is_dir());
        let plan_file = paths.plan_file("plan_test");
        write_private_file(&plan_file, b"{}").expect("write");
        assert_eq!(fs::read(&plan_file).expect("read"), b"{}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&plan_file).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
