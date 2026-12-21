//! In-app update checks and installation through `tauri-plugin-updater`.
//!
//! Updates are verified against the public key configured in `tauri.conf.json`
//! and downloaded over HTTPS from the GitHub release manifest.

use serde::Serialize;
use serde_json::{Value, json};
use tauri::AppHandle;
use tauri_plugin_updater::{Error as UpdaterError, UpdaterExt};

use crate::commands::{ApiError, ApiResult, util};

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub available: bool,
    pub current_version: String,
    pub version: Option<String>,
    pub date: Option<String>,
    pub body: Option<String>,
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

/// Check the configured updater endpoint for a newer version.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> ApiResult<UpdateInfo> {
    let updater = app.updater().map_err(|err| updater_error("init", err))?;
    let update = updater
        .check()
        .await
        .map_err(|err| updater_error("check", err))?;
    match update {
        Some(update) => Ok(UpdateInfo {
            available: true,
            current_version: update.current_version,
            version: Some(update.version),
            date: update.date.map(|date| date.to_string()),
            body: update.body,
        }),
        None => Ok(UpdateInfo {
            available: false,
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            version: None,
            date: None,
            body: None,
        }),
    }
}

/// Download, verify the signature, and install the pending update.
#[tauri::command]
pub async fn update_install(app: AppHandle, expected_version: Option<String>) -> ApiResult<Value> {
    let updater = updater_with_exit_cleanup(&app).map_err(|err| updater_error("init", err))?;
    let Some(update) = updater
        .check()
        .await
        .map_err(|err| updater_error("check", err))?
    else {
        return Ok(json!({"installed": false, "up_to_date": true}));
    };
    if let Some(expected) = expected_version
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        && update.version != expected
    {
        return Err(util::invalid_argument(format!(
            "available update changed from {expected} to {}",
            update.version
        )));
    }
    let version = update.version.clone();
    let previous_version = update.current_version.clone();
    update
        .download_and_install(|_chunk, _total| {}, || {})
        .await
        .map_err(|err| updater_error("install", err))?;
    Ok(json!({
        "installed": true,
        "version": version,
        "previous_version": previous_version,
        "restart_required": true,
    }))
}

/// Restart the application to finish applying an installed update.
#[tauri::command]
pub fn update_restart(app: AppHandle) {
    app.request_restart();
}
