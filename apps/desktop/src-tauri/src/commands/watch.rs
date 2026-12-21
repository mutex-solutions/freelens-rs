//! live watches: background polling over `freelens-core` list with
//! snapshot + added/modified/deleted events emitted as Tauri `watch-event`s.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use freelens_core::{
    ResourceCatalog, ResourceDescriptor, ResourceQuery, Session, list_resources, summarize_resource,
};
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

use crate::commands::{ApiError, ApiResult, connect, non_empty, util};

/// Managed state for active watches: watch_id -> stop flag.
#[derive(Clone, Default)]
pub struct Watches {
    inner: Arc<Mutex<BTreeMap<String, Arc<AtomicBool>>>>,
}

#[derive(Debug, Clone)]
struct WatchRequest {
    context: Option<String>,
    kind: String,
    namespace: Option<String>,
    all_namespaces: bool,
    label_selector: Option<String>,
    field_selector: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SnapshotItem {
    pub(crate) key: String,
    pub(crate) resource_version: Option<String>,
    pub(crate) summary: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WatchDelta {
    Added(SnapshotItem),
    Modified(SnapshotItem),
    Deleted(SnapshotItem),
}

fn watch_payload(
    watch_id: &str,
    event: &str,
    items: Option<Vec<Value>>,
    item: Option<Value>,
    error: Option<String>,
    resource_version: Option<String>,
) -> Value {
    let mut map = Map::new();
    map.insert("watch_id".to_string(), Value::String(watch_id.to_string()));
    map.insert("event".to_string(), Value::String(event.to_string()));
    if let Some(items) = items {
        map.insert("items".to_string(), Value::Array(items));
    }
    if let Some(item) = item {
        map.insert("item".to_string(), item);
    }
    if let Some(error) = error {
        map.insert("error".to_string(), Value::String(error));
    }
    if let Some(resource_version) = resource_version {
        map.insert(
            "resource_version".to_string(),
            Value::String(resource_version),
        );
    }
    Value::Object(map)
}

fn emit_watch(app: &AppHandle, payload: Value) {
    let _ = app.emit("watch-event", payload);
}

fn api_error_text(err: &ApiError) -> String {
    if err.reason.is_empty() {
        err.message.clone()
    } else {
        format!("{} [{}]", err.message, err.reason)
    }
}

fn emit_watch_error(app: &AppHandle, watch_id: &str, message: &str) {
    emit_watch(
        app,
        watch_payload(
            watch_id,
            "error",
            None,
            None,
            Some(message.to_string()),
            None,
        ),
    );
}

fn item_key(value: &Value, descriptor: &ResourceDescriptor) -> String {
    if let Some(uid) = value
        .pointer("/metadata/uid")
        .and_then(Value::as_str)
        .filter(|uid| !uid.is_empty())
    {
        return format!("uid:{uid}");
    }
    let namespace = value
        .pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .unwrap_or("");
    let name = value
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    format!("{}/{namespace}/{name}", descriptor.plural)
}

fn resource_version_of(value: &Value) -> Option<String> {
    value
        .pointer("/metadata/resourceVersion")
        .and_then(Value::as_str)
        .filter(|rv| !rv.is_empty())
        .map(str::to_string)
}

/// Convert raw objects into summary items compatible with `list_resources`.
pub(crate) fn summarize_snapshot(
    objects: &[Value],
    descriptor: &ResourceDescriptor,
    now: DateTime<Utc>,
) -> Vec<SnapshotItem> {
    objects
        .iter()
        .take(1000)
        .filter_map(|object| {
            let summary = serde_json::to_value(summarize_resource(object, now)).ok()?;
            Some(SnapshotItem {
                key: item_key(object, descriptor),
                resource_version: resource_version_of(object),
                summary,
            })
        })
        .collect()
}

/// Compute added/modified/deleted deltas between two snapshots.
pub(crate) fn diff_snapshots(
    previous: &BTreeMap<String, SnapshotItem>,
    current: &[SnapshotItem],
) -> Vec<WatchDelta> {
    let mut current_keys = std::collections::BTreeSet::new();
    let mut deltas = Vec::new();
    for item in current {
        current_keys.insert(item.key.clone());
        match previous.get(&item.key) {
            None => deltas.push(WatchDelta::Added(item.clone())),
            Some(prev) => {
                let changed = match (&prev.resource_version, &item.resource_version) {
                    (Some(old), Some(new)) => old != new,
                    _ => prev.summary != item.summary,
                };
                if changed {
                    deltas.push(WatchDelta::Modified(item.clone()));
                }
            }
        }
    }
    for (key, prev) in previous {
        if !current_keys.contains(key) {
            deltas.push(WatchDelta::Deleted(prev.clone()));
        }
    }
    deltas
}

fn snapshot_map(items: &[SnapshotItem]) -> BTreeMap<String, SnapshotItem> {
    items
        .iter()
        .cloned()
        .map(|item| (item.key.clone(), item))
        .collect()
}

async fn sleep_with_stop(stop: &AtomicBool, duration: Duration) -> bool {
    let step = Duration::from_millis(100);
    let mut remaining = duration;
    while remaining > Duration::ZERO {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let chunk = remaining.min(step);
        tokio::time::sleep(chunk).await;
        remaining = remaining.saturating_sub(chunk);
    }
    !stop.load(Ordering::Relaxed)
}

async fn run_watch(
    app: AppHandle,
    watches: Arc<Mutex<BTreeMap<String, Arc<AtomicBool>>>>,
    watch_id: String,
    stop: Arc<AtomicBool>,
    request: WatchRequest,
) {
    let mut session: Option<Session> = None;
    let mut descriptor: Option<ResourceDescriptor> = None;
    let mut previous: Option<BTreeMap<String, SnapshotItem>> = None;
    let mut backoff = Duration::from_secs(1);

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if session.is_none() {
            match connect(request.context.clone(), None).await {
                Ok(connected) => {
                    session = Some(connected);
                    backoff = Duration::from_secs(1);
                }
                Err(err) => {
                    let api_error = err.clone();
                    emit_watch_error(&app, &watch_id, &api_error_text(&api_error));
                    if api_error.exit_code == 3 {
                        break;
                    }
                    if !sleep_with_stop(&stop, backoff).await {
                        break;
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
            }
        }
        if descriptor.is_none() {
            let current_session = match session.as_ref() {
                Some(session) => session,
                None => continue,
            };
            match ResourceCatalog::discover(current_session.client()).await {
                Ok(catalog) => match catalog.resolve(&request.kind) {
                    Ok(resolved) => {
                        if !resolved.supports_list() {
                            emit_watch_error(
                                &app,
                                &watch_id,
                                &format!(
                                    "resource {} does not support list/watch",
                                    resolved.plural
                                ),
                            );
                            break;
                        }
                        descriptor = Some(resolved);
                    }
                    Err(err) => {
                        let api: ApiError = err.into();
                        emit_watch_error(&app, &watch_id, &api_error_text(&api));
                        break;
                    }
                },
                Err(err) => {
                    let api: ApiError = err.into();
                    emit_watch_error(&app, &watch_id, &api_error_text(&api));
                    if api.exit_code == 3 {
                        break;
                    }
                    session = None;
                    if !sleep_with_stop(&stop, backoff).await {
                        break;
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
            }
        }

        let (Some(current_session), Some(current_descriptor)) =
            (session.as_ref(), descriptor.as_ref())
        else {
            continue;
        };
        let effective_ns = if current_descriptor.namespaced {
            current_session.namespace_for(request.namespace.as_deref(), request.all_namespaces)
        } else {
            None
        };
        let query = ResourceQuery {
            label_selector: request.label_selector.clone(),
            field_selector: request.field_selector.clone(),
            limit: Some(1000),
            continue_token: None,
        };
        match list_resources(
            current_session,
            current_descriptor,
            effective_ns.as_deref(),
            &query,
        )
        .await
        {
            Ok(listed) => {
                backoff = Duration::from_secs(1);
                let now = Utc::now();
                let mut objects = Vec::with_capacity(listed.items().len().min(1000));
                for object in listed.items().iter().take(1000) {
                    match serde_json::to_value(object) {
                        Ok(value) => objects.push(value),
                        Err(err) => {
                            eprintln!(
                                "freelens-desktop: watch {watch_id}: could not serialize item: {err}"
                            );
                        }
                    }
                }
                let items = summarize_snapshot(&objects, current_descriptor, now);
                let resource_version = listed
                    .list_meta()
                    .resource_version
                    .clone()
                    .filter(|rv| !rv.is_empty());
                match previous.as_ref() {
                    None => {
                        let all: Vec<Value> =
                            items.iter().map(|item| item.summary.clone()).collect();
                        emit_watch(
                            &app,
                            watch_payload(
                                &watch_id,
                                "snapshot",
                                Some(all),
                                None,
                                None,
                                resource_version,
                            ),
                        );
                        previous = Some(snapshot_map(&items));
                    }
                    Some(prev) => {
                        for delta in diff_snapshots(prev, &items) {
                            let (event, item) = match delta {
                                WatchDelta::Added(item) => ("added", item),
                                WatchDelta::Modified(item) => ("modified", item),
                                WatchDelta::Deleted(item) => ("deleted", item),
                            };
                            emit_watch(
                                &app,
                                watch_payload(
                                    &watch_id,
                                    event,
                                    None,
                                    Some(item.summary),
                                    None,
                                    resource_version.clone(),
                                ),
                            );
                        }
                        previous = Some(snapshot_map(&items));
                    }
                }
            }
            Err(err) => {
                let api: ApiError = err.into();
                emit_watch_error(&app, &watch_id, &api_error_text(&api));
                if api.exit_code == 3 {
                    break;
                }
                session = None;
                if !sleep_with_stop(&stop, backoff).await {
                    break;
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        }
        if !sleep_with_stop(&stop, Duration::from_secs(2)).await {
            break;
        }
    }

    if let Ok(mut map) = watches.lock() {
        map.remove(&watch_id);
    }
}

/// Start a live watch and return its UUID watch id.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn watch_start(
    app: AppHandle,
    state: State<'_, Watches>,
    context: Option<String>,
    kind: String,
    namespace: Option<String>,
    all_namespaces: bool,
    label_selector: Option<String>,
    field_selector: Option<String>,
) -> ApiResult<String> {
    let kind = util::require_non_empty(&kind, "kind")?;
    let request = WatchRequest {
        context: non_empty(context),
        kind,
        namespace: non_empty(namespace),
        all_namespaces,
        label_selector: non_empty(label_selector),
        field_selector: non_empty(field_selector),
    };
    let watch_id = Uuid::new_v4().to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let inner = state.inner.clone();
    {
        let mut map = state
            .inner
            .lock()
            .map_err(|_| util::other("watch state lock poisoned"))?;
        map.insert(watch_id.clone(), stop.clone());
    }
    tauri::async_runtime::spawn(run_watch(app, inner, watch_id.clone(), stop, request));
    Ok(watch_id)
}

/// Stop an active watch by id.
#[tauri::command]
pub fn watch_stop(state: State<'_, Watches>, watch_id: String) -> ApiResult<Value> {
    let id = util::require_non_empty(&watch_id, "watch_id")?;
    let removed = state.inner.lock().ok().and_then(|mut map| map.remove(&id));
    let stopped = removed.is_some();
    if let Some(stop) = removed {
        stop.store(true, Ordering::Relaxed);
    }
    Ok(json!({ "watch_id": id, "stopped": stopped }))
}

pub(crate) fn shutdown_all(state: &Watches) {
    let drained_map = match state.inner.lock() {
        Ok(mut map) => std::mem::take(&mut *map),
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            std::mem::take(&mut *guard)
        }
    };
    for flag in drained_map.into_values() {
        flag.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor() -> ResourceDescriptor {
        ResourceDescriptor {
            api_version: "v1".to_string(),
            group: String::new(),
            version: "v1".to_string(),
            kind: "Pod".to_string(),
            plural: "pods".to_string(),
            namespaced: true,
            verbs: vec!["get".to_string(), "list".to_string()],
            short_names: vec!["po".to_string()],
        }
    }

    fn pod(name: &str, uid: &str, rv: &str, phase: &str) -> Value {
        json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": {"name": name, "namespace": "shop", "uid": uid, "resourceVersion": rv},
            "status": {"phase": phase}
        })
    }

    #[test]
    fn snapshot_items_match_resource_summary_shape() {
        let now = DateTime::parse_from_rfc3339("2026-12-20T10:00:00Z")
            .expect("time")
            .with_timezone(&Utc);
        let objects = vec![pod("api-1", "uid-1", "10", "Running")];
        let items = summarize_snapshot(&objects, &descriptor(), now);
        assert_eq!(items.len(), 1);
        let summary = &items[0].summary;
        assert_eq!(summary["kind"], json!("Pod"));
        assert_eq!(summary["name"], json!("api-1"));
        assert_eq!(summary["namespace"], json!("shop"));
        assert_eq!(summary["status"], json!("Running"));
        assert_eq!(summary["uid"], json!("uid-1"));
        assert!(summary["columns"].is_object());
        assert_eq!(items[0].key, "uid:uid-1");
        assert_eq!(items[0].resource_version.as_deref(), Some("10"));
    }

    #[test]
    fn diff_detects_added_modified_and_deleted() {
        let now = Utc::now();
        let first = summarize_snapshot(
            &[
                pod("a", "uid-a", "1", "Running"),
                pod("b", "uid-b", "2", "Running"),
            ],
            &descriptor(),
            now,
        );
        let previous = snapshot_map(&first);
        let mut b_modified = pod("b", "uid-b", "3", "Running");
        b_modified["status"]["phase"] = json!("Failed");
        let current = summarize_snapshot(
            &[b_modified, pod("c", "uid-c", "4", "Pending")],
            &descriptor(),
            now,
        );
        let deltas = diff_snapshots(&previous, &current);
        let mut added = Vec::new();
        let mut modified = Vec::new();
        let mut deleted = Vec::new();
        for delta in deltas {
            match delta {
                WatchDelta::Added(item) => added.push(item.summary["name"].clone()),
                WatchDelta::Modified(item) => modified.push(item.summary["name"].clone()),
                WatchDelta::Deleted(item) => deleted.push(item.summary["name"].clone()),
            }
        }
        assert_eq!(added, vec![json!("c")]);
        assert_eq!(modified, vec![json!("b")]);
        assert_eq!(deleted, vec![json!("a")]);

        // Unchanged snapshots produce no deltas even when ages shift.
        let unchanged_previous = snapshot_map(&current);
        let later = summarize_snapshot(
            &[
                pod("b", "uid-b", "3", "Running"),
                pod("c", "uid-c", "4", "Pending"),
            ],
            &descriptor(),
            now + chrono::Duration::minutes(5),
        );
        assert!(diff_snapshots(&unchanged_previous, &later).is_empty());
    }

    #[test]
    fn payload_shape_omits_absent_optional_fields() {
        let snapshot = watch_payload(
            "w1",
            "snapshot",
            Some(vec![json!({"name": "a"})]),
            None,
            None,
            Some("42".to_string()),
        );
        assert_eq!(snapshot["watch_id"], json!("w1"));
        assert_eq!(snapshot["event"], json!("snapshot"));
        assert!(snapshot["items"].is_array());
        assert!(snapshot.get("item").is_none());
        assert!(snapshot.get("error").is_none());
        assert_eq!(snapshot["resource_version"], json!("42"));

        let error = watch_payload("w1", "error", None, None, Some("boom".to_string()), None);
        assert_eq!(error["error"], json!("boom"));
        assert!(error.get("items").is_none());
    }
}
