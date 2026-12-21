//! Interface presentation commands (native webview zoom).

use tauri::{AppHandle, Manager};

use crate::commands::{ApiResult, util};

pub(crate) const MIN_ZOOM: f64 = 0.75;
pub(crate) const MAX_ZOOM: f64 = 1.5;

pub(crate) fn normalize_zoom(zoom: f64) -> Option<f64> {
    zoom.is_finite().then(|| zoom.clamp(MIN_ZOOM, MAX_ZOOM))
}

/// Set the native webview zoom factor so the layout reflows to the real viewport.
#[tauri::command]
pub fn set_interface_zoom(app: AppHandle, zoom: f64) -> ApiResult<()> {
    let scale = normalize_zoom(zoom)
        .ok_or_else(|| util::invalid_argument("zoom must be a finite number"))?;
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| util::not_found("main window is not available"))?;
    window
        .set_zoom(scale)
        .map_err(|err| util::other(format!("set interface zoom failed: {err}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_clamps_zoom_factor() {
        assert_eq!(normalize_zoom(1.0), Some(1.0));
        assert_eq!(normalize_zoom(0.5), Some(MIN_ZOOM));
        assert_eq!(normalize_zoom(2.0), Some(MAX_ZOOM));
        assert_eq!(normalize_zoom(f64::NAN), None);
        assert_eq!(normalize_zoom(f64::INFINITY), None);
    }
}
