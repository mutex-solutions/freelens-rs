//! metrics.k8s.io usage (kubectl top equivalent) with quantity parsing.

use kube::api::{Api, ApiResource, DynamicObject, ListParams};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{CoreError, Result};
use crate::session::Session;

/// CPU/memory usage of one container.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ContainerUsage {
    pub name: String,
    pub cpu_millicores: f64,
    pub memory_bytes: f64,
}

/// Pod usage entry from `metrics.k8s.io/v1beta1`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PodUsage {
    pub namespace: Option<String>,
    pub name: String,
    pub timestamp: Option<String>,
    pub containers: Vec<ContainerUsage>,
    pub cpu_millicores: f64,
    pub memory_bytes: f64,
}

/// Node usage entry from `metrics.k8s.io/v1beta1`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NodeUsage {
    pub name: String,
    pub timestamp: Option<String>,
    pub cpu_millicores: f64,
    pub memory_bytes: f64,
}

fn metrics_api_resource(kind: &str, plural: &str) -> ApiResource {
    ApiResource {
        group: "metrics.k8s.io".to_string(),
        version: "v1beta1".to_string(),
        api_version: "metrics.k8s.io/v1beta1".to_string(),
        kind: kind.to_string(),
        plural: plural.to_string(),
    }
}

/// Parse a Kubernetes resource quantity into its base unit (cores for CPU, bytes for memory).
pub fn parse_quantity(input: &str) -> Option<f64> {
    let value = input.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(number) = value.parse::<f64>() {
        return Some(number);
    }
    const SUFFIXES: &[(&str, f64)] = &[
        ("Ki", 1024.0),
        ("Mi", 1024.0 * 1024.0),
        ("Gi", 1024.0 * 1024.0 * 1024.0),
        ("Ti", 1024.0 * 1024.0 * 1024.0 * 1024.0),
        ("Pi", 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0),
        ("Ei", 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0),
        ("n", 1e-9),
        ("u", 1e-6),
        ("m", 1e-3),
        ("k", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("P", 1e15),
        ("E", 1e18),
    ];
    for (suffix, multiplier) in SUFFIXES {
        if let Some(number) = value.strip_suffix(suffix)
            && let Ok(parsed) = number.parse::<f64>()
        {
            return Some(parsed * multiplier);
        }
    }
    None
}

fn usage_field(value: &Value, key: &str) -> Option<String> {
    value
        .get("usage")
        .and_then(|usage| usage.get(key))
        .and_then(Value::as_str)
        .map(|s| s.to_string())
}

/// List node metrics. Returns an explicit error if metrics-server is unavailable.
pub async fn top_nodes(session: &Session) -> Result<Vec<NodeUsage>> {
    let ar = metrics_api_resource("NodeMetrics", "nodes");
    let api: Api<DynamicObject> = Api::all_with(session.client().clone(), &ar);
    let list = api
        .list(&ListParams::default())
        .await
        .map_err(map_metrics_error)?;
    let mut nodes = Vec::new();
    for object in list.items {
        let value = serde_json::to_value(&object)?;
        let name = object
            .metadata
            .name
            .clone()
            .ok_or_else(|| CoreError::Other("node metrics item without name".to_string()))?;
        let cpu = usage_field(&value, "cpu")
            .and_then(|q| parse_quantity(&q))
            .unwrap_or(0.0)
            * 1000.0;
        let memory = usage_field(&value, "memory")
            .and_then(|q| parse_quantity(&q))
            .unwrap_or(0.0);
        nodes.push(NodeUsage {
            name,
            timestamp: value
                .get("timestamp")
                .and_then(Value::as_str)
                .map(|s| s.to_string()),
            cpu_millicores: cpu,
            memory_bytes: memory,
        });
    }
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(nodes)
}

/// List pod metrics in one namespace or across all namespaces.
pub async fn top_pods(
    session: &Session,
    namespace: Option<&str>,
    all_namespaces: bool,
) -> Result<Vec<PodUsage>> {
    let ar = metrics_api_resource("PodMetrics", "pods");
    let api: Api<DynamicObject> = match session.namespace_for(namespace, all_namespaces) {
        Some(ns) => Api::namespaced_with(session.client().clone(), &ns, &ar),
        None => Api::all_with(session.client().clone(), &ar),
    };
    let list = api
        .list(&ListParams::default())
        .await
        .map_err(map_metrics_error)?;
    let mut pods = Vec::new();
    for object in list.items {
        let value = serde_json::to_value(&object)?;
        let name = object
            .metadata
            .name
            .clone()
            .ok_or_else(|| CoreError::Other("pod metrics item without name".to_string()))?;
        let mut containers = Vec::new();
        if let Some(items) = value.get("containers").and_then(Value::as_array) {
            for container in items {
                let cname = container
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let cpu = usage_field(container, "cpu")
                    .and_then(|q| parse_quantity(&q))
                    .unwrap_or(0.0)
                    * 1000.0;
                let memory = usage_field(container, "memory")
                    .and_then(|q| parse_quantity(&q))
                    .unwrap_or(0.0);
                containers.push(ContainerUsage {
                    name: cname,
                    cpu_millicores: cpu,
                    memory_bytes: memory,
                });
            }
        }
        let cpu_millicores = containers.iter().map(|c| c.cpu_millicores).sum();
        let memory_bytes = containers.iter().map(|c| c.memory_bytes).sum();
        pods.push(PodUsage {
            namespace: object.metadata.namespace.clone(),
            name,
            timestamp: value
                .get("timestamp")
                .and_then(Value::as_str)
                .map(|s| s.to_string()),
            containers,
            cpu_millicores,
            memory_bytes,
        });
    }
    pods.sort_by(|a, b| {
        a.namespace
            .cmp(&b.namespace)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(pods)
}

fn map_metrics_error(err: kube::Error) -> CoreError {
    match &err {
        kube::Error::Api(status) if status.is_not_found() || status.code == 404 => {
            CoreError::Unsupported(
                "metrics-server API (metrics.k8s.io/v1beta1) is not available in this cluster"
                    .to_string(),
            )
        }
        kube::Error::Api(status) if status.is_forbidden() || status.code == 403 => {
            CoreError::Kube(err)
        }
        _ => CoreError::Kube(err),
    }
}

/// Format millicores like kubectl top: e.g. `250m`.
pub fn format_cpu_millicores(millicores: f64) -> String {
    let rounded = millicores.round();
    if rounded.is_finite() {
        format!("{}m", rounded as i64)
    } else {
        "0m".to_string()
    }
}

/// Format bytes as MiB like kubectl top: e.g. `128Mi`.
pub fn format_memory_mib(bytes: f64) -> String {
    let mib = (bytes / (1024.0 * 1024.0)).round();
    if mib.is_finite() {
        format!("{}Mi", mib as i64)
    } else {
        "0Mi".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quantity_units() {
        assert_eq!(parse_quantity("2"), Some(2.0));
        assert_eq!(parse_quantity("250m"), Some(0.25));
        let nano = parse_quantity("100n").expect("100n parses");
        assert!((nano - 1e-7).abs() < 1e-15);
        assert_eq!(parse_quantity("1Ki"), Some(1024.0));
        assert_eq!(parse_quantity("2Mi"), Some(2.0 * 1024.0 * 1024.0));
        assert_eq!(parse_quantity("1Gi"), Some(1024.0 * 1024.0 * 1024.0));
        assert_eq!(parse_quantity("1e3"), Some(1000.0));
        assert_eq!(parse_quantity(""), None);
        assert_eq!(parse_quantity("garbage"), None);
    }

    #[test]
    fn formats_cpu_and_memory() {
        assert_eq!(format_cpu_millicores(250.4), "250m");
        assert_eq!(format_memory_mib(1024.0 * 1024.0), "1Mi");
    }
}
