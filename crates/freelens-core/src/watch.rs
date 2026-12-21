//! Streaming Kubernetes watches.

use std::time::Duration;

use futures::StreamExt;
use kube::Client;
use kube::api::{Api, DynamicObject, ListParams, WatchEvent, WatchParams};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::ResourceDescriptor;
use crate::error::{CoreError, Result};
use crate::resources::ResourceQuery;
use crate::session::Session;

/// One watch update delivered to a consumer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchUpdate {
    /// `ADDED`, `MODIFIED`, `DELETED` or `ERROR`.
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl WatchUpdate {
    fn object(event: &str, value: Value) -> Self {
        let resource_version = value
            .get("metadata")
            .and_then(|m| m.get("resourceVersion"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Self {
            event: event.to_string(),
            object: Some(value),
            resource_version,
            error: None,
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            event: "ERROR".to_string(),
            object: None,
            resource_version: None,
            error: Some(message.into()),
        }
    }
}

fn dynamic_api(
    client: Client,
    descriptor: &ResourceDescriptor,
    namespace: Option<&str>,
) -> Api<DynamicObject> {
    let resource = descriptor.api_resource();
    match namespace {
        Some(namespace) if descriptor.namespaced => {
            Api::namespaced_with(client, namespace, &resource)
        }
        _ => Api::all_with(client, &resource),
    }
}

fn list_params(query: &ResourceQuery) -> ListParams {
    let mut params = ListParams::default();
    if let Some(selector) = query.label_selector.as_deref() {
        params = params.labels(selector);
    }
    if let Some(selector) = query.field_selector.as_deref() {
        params = params.fields(selector);
    }
    if let Some(limit) = query.limit {
        params = params.limit(limit);
    }
    params
}

fn watch_params(query: &ResourceQuery) -> WatchParams {
    let mut params = WatchParams::default().timeout(290);
    params.bookmarks = true;
    if let Some(selector) = query.label_selector.as_deref() {
        params.label_selector = Some(selector.to_string());
    }
    if let Some(selector) = query.field_selector.as_deref() {
        params.field_selector = Some(selector.to_string());
    }
    params
}

/// List current objects and stream changes via Kubernetes watch (reconnecting with the
/// last resourceVersion, relisting on expiration). `on_update` returns `false` to stop.
pub async fn watch_resources<F>(
    session: &Session,
    descriptor: &ResourceDescriptor,
    namespace: Option<&str>,
    query: &ResourceQuery,
    watch_only: bool,
    mut on_update: F,
) -> Result<()>
where
    F: FnMut(WatchUpdate) -> bool,
{
    if !descriptor.supports_list() {
        return Err(CoreError::Unsupported(format!(
            "resource {} does not support list/watch",
            descriptor.plural
        )));
    }
    let api = dynamic_api(session.client().clone(), descriptor, namespace);
    let lp = list_params(query);
    let wp = watch_params(query);
    let mut resource_version: String;

    loop {
        let listed = match api.list(&lp).await {
            Ok(list) => list,
            Err(err) => return Err(CoreError::from(err)),
        };
        resource_version = listed.metadata.resource_version.clone().unwrap_or_default();
        if !watch_only {
            for item in &listed.items {
                let value = serde_json::to_value(item)?;
                if !on_update(WatchUpdate::object("ADDED", value)) {
                    return Ok(());
                }
            }
        } else if !resource_version.is_empty() {
            // Initial listing is suppressed in watch-only mode; clients that only want new
            // events still need the bookmark/resourceVersion.
        }

        loop {
            let version = resource_version.clone();
            let mut stream = match api.watch(&wp, &version).await {
                Ok(stream) => stream.boxed(),
                Err(err) => {
                    return Err(CoreError::from(err));
                }
            };
            let mut reconnect = false;
            while let Some(next) = stream.next().await {
                match next {
                    Ok(WatchEvent::Added(obj)) => {
                        if let Some(rv) = obj.metadata.resource_version.as_deref() {
                            resource_version = rv.to_string();
                        }
                        let value = serde_json::to_value(&obj)?;
                        if !on_update(WatchUpdate::object("ADDED", value)) {
                            return Ok(());
                        }
                    }
                    Ok(WatchEvent::Modified(obj)) => {
                        if let Some(rv) = obj.metadata.resource_version.as_deref() {
                            resource_version = rv.to_string();
                        }
                        let value = serde_json::to_value(&obj)?;
                        if !on_update(WatchUpdate::object("MODIFIED", value)) {
                            return Ok(());
                        }
                    }
                    Ok(WatchEvent::Deleted(obj)) => {
                        if let Some(rv) = obj.metadata.resource_version.as_deref() {
                            resource_version = rv.to_string();
                        }
                        let value = serde_json::to_value(&obj)?;
                        if !on_update(WatchUpdate::object("DELETED", value)) {
                            return Ok(());
                        }
                    }
                    Ok(WatchEvent::Bookmark(bookmark)) => {
                        resource_version = bookmark.metadata.resource_version;
                    }
                    Ok(WatchEvent::Error(status)) => {
                        let expired = status.code == 410;
                        let message = status.message.clone();
                        if !expired && !on_update(WatchUpdate::error(message)) {
                            return Ok(());
                        }
                        if expired {
                            resource_version.clear();
                        }
                        reconnect = true;
                        break;
                    }
                    Err(err) => {
                        if !on_update(WatchUpdate::error(err.to_string())) {
                            return Ok(());
                        }
                        reconnect = true;
                        break;
                    }
                }
            }
            if !reconnect {
                // Server closed the watch (timeout) — reconnect from the last resourceVersion.
                tokio::time::sleep(Duration::from_millis(500)).await;
            } else if resource_version.is_empty() {
                // Expired resourceVersion: relist at the outer loop.
                break;
            } else {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn update_serializes_and_extracts_rv() {
        let update = WatchUpdate::object(
            "MODIFIED",
            json!({"metadata": {"name": "pod", "resourceVersion": "42"}}),
        );
        assert_eq!(update.event, "MODIFIED");
        assert_eq!(update.resource_version.as_deref(), Some("42"));
        let value = serde_json::to_value(&update).unwrap();
        assert_eq!(value["event"], "MODIFIED");
        assert_eq!(value["object"]["metadata"]["name"], "pod");
        let err = WatchUpdate::error("gone");
        assert_eq!(err.event, "ERROR");
        assert!(err.object.is_none());
    }
}
