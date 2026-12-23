//! In-app update checks, staged downloads and installation through
//! `tauri-plugin-updater`.
//!
//! Updates are verified against the public key configured in `tauri.conf.json`
//! and downloaded over HTTPS from the GitHub release manifest. Downloads are
//! verified and staged in memory first; installation is a separate explicit
//! step so Windows (where the installer exits the app) never interrupts a long
//! download or edits in progress.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_updater::{Error as UpdaterError, Update, UpdaterExt};

use crate::commands::{ApiError, ApiResult, util};

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub available: bool,
    pub current_version: String,
    pub version: Option<String>,
    pub date: Option<String>,
    pub body: Option<String>,
    /// Windows installer launches and exits the app; macOS/Linux need an
    /// explicit restart after install.
    pub install_restarts_app: bool,
}

#[derive(Debug, Clone, Serialize)]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
    percent: Option<u8>,
    phase: &'static str,
}

struct StagedUpdate {
    version: String,
    update: Update,
    bytes: Vec<u8>,
}

/// Process-memory only staging for one verified update package.
#[derive(Default)]
pub struct UpdateDownloads {
    staged: Mutex<Option<StagedUpdate>>,
    busy: AtomicBool,
}

impl UpdateDownloads {
    fn lock_staged(&self) -> std::sync::MutexGuard<'_, Option<StagedUpdate>> {
        self.staged
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn acquire_busy(state: &UpdateDownloads) -> ApiResult<BusyGuard<'_>> {
    if state
        .busy
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(util::invalid_argument(
            "an update operation is already in progress",
        ));
    }
    Ok(BusyGuard(&state.busy))
}

fn updater_error(action: &str, err: UpdaterError) -> ApiError {
    util::other(format!("update {action} failed: {err}"))
}

fn updater_with_exit_cleanup(
    app: &AppHandle,
) -> Result<tauri_plugin_updater::Updater, UpdaterError> {
    let handle = app.clone();
    app.updater_builder()
        .on_before_exit(move || {
            crate::commands::prepare_for_exit(&handle);
            handle.cleanup_before_exit();
        })
        .build()
}

fn require_expected_version(raw: &str) -> ApiResult<String> {
    let expected = raw.trim();
    if expected.is_empty() {
        return Err(util::invalid_argument(
            "expected update version is required",
        ));
    }
    Ok(expected.to_string())
}

fn update_percent(downloaded: u64, total: Option<u64>) -> Option<u8> {
    let total = total?;
    if total == 0 {
        return None;
    }
    let ratio = downloaded.min(total) as f64 / total as f64;
    Some((ratio * 100.0).round().clamp(0.0, 100.0) as u8)
}

fn validate_staged_version(staged_version: &str, expected: &str) -> ApiResult<()> {
    if staged_version != expected {
        return Err(util::invalid_argument(format!(
            "downloaded update version {staged_version} does not match expected version {expected}; download the update again"
        )));
    }
    Ok(())
}

/// Check the configured updater endpoint for a newer version.
#[tauri::command]
pub async fn update_check(
    app: AppHandle,
    state: State<'_, UpdateDownloads>,
) -> ApiResult<UpdateInfo> {
    let updater = updater_with_exit_cleanup(&app).map_err(|err| updater_error("init", err))?;
    let update = updater
        .check()
        .await
        .map_err(|err| updater_error("check", err))?;
    let info = match &update {
        Some(update) => UpdateInfo {
            available: true,
            current_version: update.current_version.clone(),
            version: Some(update.version.clone()),
            date: update.date.map(|date| date.to_string()),
            body: update.body.clone(),
            install_restarts_app: cfg!(windows),
        },
        None => UpdateInfo {
            available: false,
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            version: None,
            date: None,
            body: None,
            install_restarts_app: cfg!(windows),
        },
    };
    // A fresh check at a different version (or no update) drops any staged
    // package; the same version keeps it for offline completion.
    if !state.busy.load(Ordering::SeqCst) {
        let keep = match (&update, state.lock_staged().as_ref()) {
            (Some(update), Some(staged)) => staged.version == update.version,
            _ => false,
        };
        if !keep {
            *state.lock_staged() = None;
        }
    }
    Ok(info)
}

/// Download and verify the available update into process memory, emitting
/// throttled `update-progress` events. Safe and non-disruptive: no installer
/// is launched and the app stays open.
#[tauri::command]
pub async fn update_download(
    app: AppHandle,
    state: State<'_, UpdateDownloads>,
    expected_version: String,
) -> ApiResult<Value> {
    let expected = require_expected_version(&expected_version)?;
    let _busy = acquire_busy(&state)?;
    let updater = updater_with_exit_cleanup(&app).map_err(|err| updater_error("init", err))?;
    let Some(update) = updater
        .check()
        .await
        .map_err(|err| updater_error("check", err))?
    else {
        *state.lock_staged() = None;
        return Ok(json!({
            "downloaded": false,
            "up_to_date": true,
            "current_version": env!("CARGO_PKG_VERSION"),
            "install_restarts_app": cfg!(windows),
        }));
    };
    if update.version != expected {
        *state.lock_staged() = None;
        return Err(util::invalid_argument(format!(
            "available update changed from {expected} to {}; check for updates again",
            update.version
        )));
    }
    // Drop any previous staged package so at most one large package is resident.
    *state.lock_staged() = None;
    let version = update.version.clone();
    let previous_version = update.current_version.clone();
    let downloaded_state = Arc::new(Mutex::new((0u64, None::<u64>)));
    let last_emit = Arc::new(Mutex::new(None::<Instant>));
    let progress_app = app.clone();
    let progress_bytes = downloaded_state.clone();
    let progress_last = last_emit.clone();
    let finish_app = app;
    let finish_bytes = downloaded_state;
    let bytes = update
        .download(
            move |chunk, total| {
                let (downloaded, total_now) = {
                    let Ok(mut state) = progress_bytes.lock() else {
                        return;
                    };
                    state.0 = state.0.saturating_add(chunk as u64);
                    state.1 = total;
                    (state.0, state.1)
                };
                let due = {
                    let Ok(mut last) = progress_last.lock() else {
                        return;
                    };
                    let due = last
                        .map(|at: Instant| at.elapsed() >= Duration::from_millis(200))
                        .unwrap_or(true)
                        || total_now.is_some_and(|total| total > 0 && downloaded >= total);
                    if due {
                        *last = Some(Instant::now());
                    }
                    due
                };
                if due {
                    let _ = progress_app.emit(
                        "update-progress",
                        UpdateProgress {
                            downloaded,
                            total: total_now,
                            percent: update_percent(downloaded, total_now),
                            phase: "downloading",
                        },
                    );
                }
            },
            move || {
                let (downloaded, total) =
                    finish_bytes.lock().map(|state| *state).unwrap_or((0, None));
                // The plugin calls this callback after the last chunk but
                // before signature verification; never report success here.
                let _ = finish_app.emit(
                    "update-progress",
                    UpdateProgress {
                        downloaded,
                        total,
                        percent: update_percent(downloaded, total),
                        phase: "verifying",
                    },
                );
            },
        )
        .await
        .map_err(|err| updater_error("download", err))?;
    let size = bytes.len();
    {
        let mut staged = state.lock_staged();
        *staged = Some(StagedUpdate {
            version: version.clone(),
            update,
            bytes,
        });
    }
    Ok(json!({
        "downloaded": true,
        "version": version,
        "previous_version": previous_version,
        "size": size,
        "install_restarts_app": cfg!(windows),
    }))
}

/// Install the previously downloaded and verified update. macOS/Linux returns
/// with `restart_required`; Windows launches the installer and exits the app.
#[tauri::command]
pub async fn update_install(
    _app: AppHandle,
    state: State<'_, UpdateDownloads>,
    expected_version: String,
) -> ApiResult<Value> {
    let expected = require_expected_version(&expected_version)?;
    let _busy = acquire_busy(&state)?;
    let staged = state.lock_staged().take();
    let Some(staged) = staged else {
        return Err(util::invalid_argument(
            "update is not downloaded yet; download the update first",
        ));
    };
    if let Err(err) = validate_staged_version(&staged.version, &expected) {
        let mut guard = state.lock_staged();
        if guard.is_none() {
            *guard = Some(staged);
        }
        return Err(err);
    }
    let version = staged.version.clone();
    let previous_version = staged.update.current_version.clone();
    match staged.update.install(&staged.bytes) {
        Ok(()) => Ok(json!({
            "installed": true,
            "version": version,
            "previous_version": previous_version,
            "restart_required": true,
            "install_restarts_app": cfg!(windows),
        })),
        Err(err) => {
            let mut guard = state.lock_staged();
            if guard.is_none() {
                *guard = Some(staged);
            }
            Err(updater_error("install", err))
        }
    }
}

/// Restart the application to finish applying an installed update.
#[tauri::command]
pub fn update_restart(app: AppHandle) {
    app.request_restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_percent_handles_unknown_and_saturated_totals() {
        assert_eq!(update_percent(0, None), None);
        assert_eq!(update_percent(0, Some(0)), None);
        assert_eq!(update_percent(50, Some(100)), Some(50));
        assert_eq!(update_percent(150, Some(100)), Some(100));
        assert_eq!(update_percent(1, Some(3)), Some(33));
    }

    #[test]
    fn progress_phases_serialize_cumulative_bytes() {
        let payload = UpdateProgress {
            downloaded: 1_024,
            total: None,
            percent: None,
            phase: "verifying",
        };
        let value = serde_json::to_value(payload).expect("serialize");
        assert_eq!(value["downloaded"], json!(1_024));
        assert_eq!(value["total"], Value::Null);
        assert_eq!(value["percent"], Value::Null);
        assert_eq!(value["phase"], json!("verifying"));
    }

    #[test]
    fn expected_and_staged_versions_are_strict() {
        assert!(require_expected_version("   ").is_err());
        assert_eq!(require_expected_version(" 0.1.9 ").expect("valid"), "0.1.9");
        assert!(validate_staged_version("0.1.9", "0.1.9").is_ok());
        let err = validate_staged_version("0.1.9", "0.1.10").expect_err("mismatch");
        assert_eq!(err.reason, "InvalidArgument");
        assert!(
            err.message.contains("check for updates again")
                || err.message.contains("download the update again")
        );
    }
}
