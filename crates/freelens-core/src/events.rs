//! Kubernetes Event listing and filtering.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::ResourceCatalog;
use crate::error::Result;
use crate::resources::{ResourceQuery, list_resources};
use crate::session::Session;

/// Event query parameters.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EventQuery {
    pub namespace: Option<String>,
    pub all_namespaces: bool,
    pub field_selector: Option<String>,
    pub warning_only: bool,
    pub limit: Option<u32>,
}

/// List events as raw JSON objects, newest first.
pub async fn list_events(
    session: &Session,
    catalog: &ResourceCatalog,
    query: &EventQuery,
) -> Result<Vec<Value>> {
    let descriptor = catalog.resolve("events")?;
    let namespace = if descriptor.namespaced {
        session.namespace_for(query.namespace.as_deref(), query.all_namespaces)
    } else {
        None
    };
    let resource_query = ResourceQuery {
        label_selector: None,
        field_selector: query.field_selector.clone(),
        limit: query.limit,
        continue_token: None,
    };
    let listed =
        list_resources(session, &descriptor, namespace.as_deref(), &resource_query).await?;
    let mut events: Vec<Value> = listed
        .items()
        .iter()
        .filter_map(|item| serde_json::to_value(item).ok())
        .collect();
    if query.warning_only {
        events.retain(|event| {
            event
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("Warning"))
        });
    }
    events.sort_by_key(|event| std::cmp::Reverse(event_time(event)));
    Ok(events)
}

/// Sort key for an event: lastTimestamp, then eventTime, then creationTimestamp.
pub fn event_time(event: &Value) -> String {
    for field in ["lastTimestamp", "eventTime", "firstTimestamp"] {
        if let Some(value) = event.get(field).and_then(Value::as_str)
            && !value.is_empty()
        {
            return value.to_string();
        }
    }
    let series_last = event
        .get("series")
        .and_then(|s| s.get("lastObservedTime"))
        .and_then(Value::as_str);
    if let Some(value) = series_last {
        return value.to_string();
    }
    event
        .get("metadata")
        .and_then(|m| m.get("creationTimestamp"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Filter events that involve an object with the given name (and optional kind/namespace).
pub fn events_for_object<'a>(
    events: &'a [Value],
    kind: Option<&str>,
    name: &str,
    uid: Option<&str>,
) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| {
            let involved = event.get("involvedObject");
            let matches_name = involved
                .and_then(|i| i.get("name"))
                .and_then(Value::as_str)
                .is_some_and(|n| n == name);
            let matches_uid = uid.is_some_and(|uid| {
                involved
                    .and_then(|i| i.get("uid"))
                    .and_then(Value::as_str)
                    .is_some_and(|u| u == uid)
            });
            let matches_kind = kind.is_none_or(|kind| {
                involved
                    .and_then(|i| i.get("kind"))
                    .and_then(Value::as_str)
                    .is_some_and(|k| k.eq_ignore_ascii_case(kind))
            });
            (matches_name || matches_uid) && matches_kind
        })
        .collect()
}
