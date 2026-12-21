//! Cross-process bridge startup lock (`agent.lock`).
//!
//! The lock file is created atomically with `create_new` and contains the
//! owning process id and start timestamp as JSON. A stale lock whose PID is no
//! longer alive (checked through an OS process liveness probe) is removed and
//! recreated. The live owner's lock is never removed.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::protocol::{BridgeError, now_ts};

/// Contents of `agent.lock`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct LockInfo {
    pid: u32,
    #[serde(default)]
    started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    socket_path: Option<String>,
}

/// Guard that removes the lock file on release/drop.
#[derive(Debug)]
pub(crate) struct LockGuard {
    path: PathBuf,
    active: bool,
}

impl LockGuard {
    pub(crate) fn release(&mut self) {
        if self.active {
            self.active = false;
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Acquire the cross-process bridge lock at `lock_path`.
///
/// Returns [`BridgeError::AlreadyRunning`] when another live process (or
/// another bridge in this process) owns the lock. A malformed or dead-PID
/// lock is treated as stale and replaced.
pub(crate) fn acquire_lock(lock_path: &Path, socket_path: &Path) -> Result<LockGuard, BridgeError> {
    if let Some(parent) = lock_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| BridgeError::Io(format!("create {}: {err}", parent.display())))?;
    }
    for attempt in 0..3 {
        match create_lock_file(lock_path, socket_path) {
            Ok(()) => {
                return Ok(LockGuard {
                    path: lock_path.to_path_buf(),
                    active: true,
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if lock_owner_is_live(lock_path) {
                    return Err(BridgeError::AlreadyRunning(lock_path.display().to_string()));
                }
                match std::fs::remove_file(lock_path) {
                    Ok(()) => {
                        tracing::debug!(
                            lock = %lock_path.display(),
                            attempt,
                            "removed stale bridge lock"
                        );
                    }
                    Err(remove_err) if remove_err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(remove_err) => {
                        return Err(BridgeError::Io(format!(
                            "remove stale lock {}: {remove_err}",
                            lock_path.display()
                        )));
                    }
                }
            }
            Err(err) => {
                return Err(BridgeError::Io(format!(
                    "write lock file {}: {err}",
                    lock_path.display()
                )));
            }
        }
    }
    Err(BridgeError::AlreadyRunning(lock_path.display().to_string()))
}

fn create_lock_file(lock_path: &Path, socket_path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(lock_path)?;
    let info = LockInfo {
        pid: std::process::id(),
        started_at: now_ts(),
        socket_path: Some(socket_path.display().to_string()),
    };
    let bytes = serde_json::to_vec(&info)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    if let Err(err) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(lock_path);
        return Err(err);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(lock_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn lock_owner_is_live(lock_path: &Path) -> bool {
    for attempt in 0..3 {
        let Ok(contents) = std::fs::read_to_string(lock_path) else {
            return false;
        };
        match serde_json::from_str::<LockInfo>(contents.trim()) {
            Ok(info) => return pid_is_alive(info.pid),
            Err(_) if attempt < 2 => {
                // A concurrent owner may have created the file with `create_new`
                // and not yet written its JSON payload.
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => return false,
        }
    }
    false
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 performs existence and permission checks without
    // delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    const ERROR_INVALID_PARAMETER: i32 = 87;
    // SAFETY: OpenProcess/GetExitCodeProcess are plain Win32 queries and the
    // handle is closed before returning. Only ERROR_INVALID_PARAMETER (the PID
    // does not exist) is treated as dead; other errors stay conservative.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return std::io::Error::last_os_error().raw_os_error() != Some(ERROR_INVALID_PARAMETER);
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok == 0 || code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn pid_is_alive(pid: u32) -> bool {
    // Other platforms have no liveness probe; never displace a live bridge.
    pid != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_guard_creates_and_releases_private_lock_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = dir.path().join("agent.lock");
        let socket_path = dir.path().join("agent.sock");
        let guard = acquire_lock(&lock_path, &socket_path).expect("acquire lock");
        assert!(lock_path.exists());
        let info: LockInfo =
            serde_json::from_str(&std::fs::read_to_string(&lock_path).expect("read lock"))
                .expect("parse lock");
        assert_eq!(info.pid, std::process::id());
        assert!(!info.started_at.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&lock_path)
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        drop(guard);
        assert!(!lock_path.exists());
    }

    #[test]
    fn pid_liveness_detects_current_process() {
        assert!(pid_is_alive(std::process::id()));
        assert!(!pid_is_alive(0));
    }

    #[test]
    fn nonzero_dead_pid_is_replaced() {
        let mut child = {
            #[cfg(windows)]
            {
                std::process::Command::new("cmd")
                    .args(["/C", "exit", "7"])
                    .spawn()
                    .expect("spawn dead-pid helper")
            }
            #[cfg(unix)]
            {
                std::process::Command::new("/bin/sh")
                    .args(["-c", "exit 7"])
                    .spawn()
                    .expect("spawn dead-pid helper")
            }
            #[cfg(not(any(unix, windows)))]
            {
                return;
            }
        };
        let pid = child.id();
        let _ = child.wait();
        assert_ne!(pid, 0);
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = dir.path().join("agent.lock");
        let socket_path = dir.path().join("agent.sock");
        std::fs::write(
            &lock_path,
            format!(r#"{{"pid":{pid},"started_at":"2020-01-01T00:00:00.000Z"}}"#),
        )
        .expect("write stale lock");
        let guard = acquire_lock(&lock_path, &socket_path).expect("replace dead-pid lock");
        let info: LockInfo =
            serde_json::from_str(&std::fs::read_to_string(&lock_path).expect("read lock"))
                .expect("parse lock");
        assert_eq!(info.pid, std::process::id());
        drop(guard);
    }

    #[test]
    fn live_lock_blocks_second_acquire_without_removing_owner_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = dir.path().join("agent.lock");
        let socket_path = dir.path().join("agent.sock");
        let _first = acquire_lock(&lock_path, &socket_path).expect("first lock");
        let second = acquire_lock(&lock_path, &socket_path).expect_err("second lock");
        assert!(matches!(second, BridgeError::AlreadyRunning(_)));
        assert_eq!(second.code(), "already_running");
        assert!(lock_path.exists());
        let info: LockInfo =
            serde_json::from_str(&std::fs::read_to_string(&lock_path).expect("read lock"))
                .expect("parse lock");
        assert_eq!(info.pid, std::process::id());
    }

    #[test]
    fn stale_lock_with_dead_pid_and_malformed_lock_are_replaced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = dir.path().join("agent.lock");
        let socket_path = dir.path().join("agent.sock");

        // A PID that is not alive on Unix (PID 0 is never a live process).
        std::fs::write(
            &lock_path,
            r#"{"pid":0,"started_at":"2020-01-01T00:00:00.000Z"}"#,
        )
        .expect("write stale lock");
        let guard = acquire_lock(&lock_path, &socket_path).expect("replace stale lock");
        let info: LockInfo =
            serde_json::from_str(&std::fs::read_to_string(&lock_path).expect("read lock"))
                .expect("parse lock");
        assert_eq!(info.pid, std::process::id());
        drop(guard);
        assert!(!lock_path.exists());

        std::fs::write(&lock_path, "not json").expect("write malformed lock");
        let guard = acquire_lock(&lock_path, &socket_path).expect("replace malformed lock");
        assert!(lock_path.exists());
        drop(guard);
        assert!(!lock_path.exists());
    }
}
