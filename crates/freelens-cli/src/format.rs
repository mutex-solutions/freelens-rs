//! Output formats, tables, JSON envelopes and small CLI parsers.

use std::time::Duration;

use freelens_core::{ClusterIdentity, CoreError, ResourceSummary};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Table,
    Wide,
    Json,
    Yaml,
    Name,
    Ndjson,
}

pub fn parse_output(value: Option<&str>, default: OutputFormat) -> Result<OutputFormat, CoreError> {
    let Some(value) = value else {
        return Ok(default);
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "table" | "text" => Ok(OutputFormat::Table),
        "wide" => Ok(OutputFormat::Wide),
        "json" => Ok(OutputFormat::Json),
        "yaml" | "yml" => Ok(OutputFormat::Yaml),
        "name" => Ok(OutputFormat::Name),
        "ndjson" => Ok(OutputFormat::Ndjson),
        other => Err(CoreError::InvalidArgument(format!(
            "unsupported output format {other:?}; expected table, text, wide, json, yaml, name or ndjson"
        ))),
    }
}

#[derive(Debug, Serialize)]
pub struct Envelope {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    pub warnings: Vec<String>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<ClusterIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Value>,
}

impl Envelope {
    pub fn new<T: Serialize>(
        data: T,
        context: Option<&ClusterIdentity>,
    ) -> Result<Self, CoreError> {
        Ok(Self {
            ok: true,
            data: Some(serde_json::to_value(data)?),
            warnings: Vec::new(),
            truncated: false,
            next: None,
            context: context.cloned(),
            coverage: None,
        })
    }

    pub fn with_warnings(mut self, warnings: Vec<String>) -> Self {
        self.warnings = warnings;
        self
    }

    pub fn truncated(mut self, truncated: bool, next: Option<Value>) -> Self {
        self.truncated = truncated;
        self.next = next;
        self
    }

    pub fn coverage(mut self, coverage: Value) -> Self {
        self.coverage = Some(coverage);
        self
    }
}

pub fn print_json<T: Serialize>(value: &T) -> Result<(), CoreError> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub fn print_yaml<T: Serialize>(value: &T) -> Result<(), CoreError> {
    print!("{}", serde_yaml_ng::to_string(value)?);
    Ok(())
}

pub fn print_envelope(envelope: &Envelope, format: OutputFormat) -> Result<(), CoreError> {
    match format {
        OutputFormat::Yaml => print_yaml(envelope),
        _ => print_json(envelope),
    }
}

/// Render a simple padded text table with two spaces between columns.
pub fn render_table(headers: &[String], rows: &[Vec<String>]) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
    }
    let mut output = String::new();
    let write_row = |cells: &[String], output: &mut String| {
        let mut line = String::new();
        for (i, width) in widths.iter().enumerate() {
            let cell = cells.get(i).map(String::as_str).unwrap_or("");
            if i + 1 == widths.len() {
                line.push_str(cell);
            } else {
                let pad = width.saturating_sub(cell.chars().count());
                line.push_str(cell);
                line.push_str(&" ".repeat(pad + 2));
            }
        }
        output.push_str(line.trim_end());
        output.push('\n');
    };
    write_row(headers, &mut output);
    for row in rows {
        write_row(row, &mut output);
    }
    output
}

fn headers_for_kind(kind: &str, wide: bool) -> Vec<&'static str> {
    match kind {
        "Pod" => {
            if wide {
                vec![
                    "NAME", "READY", "STATUS", "RESTARTS", "AGE", "NODE", "IP", "QOS",
                ]
            } else {
                vec!["NAME", "READY", "STATUS", "RESTARTS", "AGE"]
            }
        }
        "Deployment" => vec!["NAME", "READY", "STATUS", "UP-TO-DATE", "AVAILABLE", "AGE"],
        "StatefulSet" | "ReplicaSet" | "ReplicationController" => {
            vec!["NAME", "READY", "STATUS", "AGE"]
        }
        "DaemonSet" => vec![
            "NAME",
            "DESIRED",
            "CURRENT",
            "READY",
            "UP-TO-DATE",
            "AVAILABLE",
            "AGE",
        ],
        "Job" => vec!["NAME", "READY", "STATUS", "ACTIVE", "FAILED", "AGE"],
        "CronJob" => vec![
            "NAME",
            "SCHEDULE",
            "SUSPEND",
            "ACTIVE",
            "LAST SCHEDULE",
            "AGE",
        ],
        "Service" => vec!["NAME", "TYPE", "CLUSTER-IP", "EXTERNAL-IP", "PORTS", "AGE"],
        "Ingress" => vec!["NAME", "CLASS", "HOSTS", "ADDRESS", "AGE"],
        "Node" => vec!["NAME", "STATUS", "ROLES", "VERSION", "AGE"],
        "Namespace" => vec!["NAME", "STATUS", "AGE"],
        "ConfigMap" => vec!["NAME", "DATA", "AGE"],
        "Secret" => vec!["NAME", "TYPE", "DATA", "AGE"],
        "Event" => vec!["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"],
        "PersistentVolumeClaim" | "PersistentVolume" => {
            vec![
                "NAME",
                "STATUS",
                "CAPACITY",
                "ACCESS MODES",
                "STORAGECLASS",
                "AGE",
            ]
        }
        "ServiceAccount" => vec!["NAME", "SECRETS", "AGE"],
        "CustomResourceDefinition" => {
            vec!["NAME", "GROUP", "KIND", "ESTABLISHED", "AGE"]
        }
        _ => vec!["NAME", "STATUS", "AGE"],
    }
}

fn cell_for(summary: &ResourceSummary, header: &str) -> String {
    match header {
        "NAME" => summary.name.clone(),
        "NAMESPACE" => summary.namespace.clone().unwrap_or_default(),
        "STATUS" | "TYPE" => summary.status.clone(),
        "READY" => summary.ready.clone().unwrap_or_default(),
        "RESTARTS" => summary.restarts.map(|r| r.to_string()).unwrap_or_default(),
        "AGE" => summary.age.clone(),
        "LAST SEEN" => summary.column("last_seen"),
        "KIND" => summary
            .columns
            .get("kind")
            .cloned()
            .unwrap_or_else(|| summary.kind.clone()),
        other => {
            let key = other.to_ascii_lowercase().replace(['-', ' '], "_");
            summary
                .columns
                .get(&key)
                .cloned()
                .or_else(|| match key.as_str() {
                    "ip" => summary.columns.get("pod_ip").cloned(),
                    "established" => summary
                        .columns
                        .get("established")
                        .cloned()
                        .or_else(|| Some(summary.status.clone())),
                    _ => None,
                })
                .unwrap_or_default()
        }
    }
}

/// Render summaries as a kubectl-like table for the given resource kind.
pub fn summary_table(
    summaries: &[ResourceSummary],
    kind: &str,
    namespaced: bool,
    all_namespaces: bool,
    wide: bool,
) -> String {
    let mut headers: Vec<String> = headers_for_kind(kind, wide)
        .into_iter()
        .map(str::to_string)
        .collect();
    if namespaced && all_namespaces {
        if let Some(position) = headers.iter().position(|h| h == "NAME") {
            headers.insert(position + 1, "NAMESPACE".to_string());
        } else {
            headers.insert(1.min(headers.len()), "NAMESPACE".to_string());
        }
    }
    let rows: Vec<Vec<String>> = summaries
        .iter()
        .map(|summary| {
            headers
                .iter()
                .map(|header| cell_for(summary, header))
                .collect()
        })
        .collect();
    render_table(&headers, &rows)
}

pub fn parse_timeout(value: Option<&str>) -> Result<Option<Duration>, CoreError> {
    match value {
        None => Ok(None),
        Some(raw) => parse_duration(raw)
            .map(Some)
            .ok_or_else(|| CoreError::InvalidArgument(format!("invalid duration {raw:?}"))),
    }
}

pub fn parse_duration(raw: &str) -> Option<Duration> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    const UNITS: &[(&str, f64)] = &[
        ("ms", 0.001),
        ("s", 1.0),
        ("m", 60.0),
        ("h", 3600.0),
        ("d", 86400.0),
    ];
    for (suffix, multiplier) in UNITS {
        if let Some(number) = value.strip_suffix(suffix)
            && let Ok(parsed) = number.trim().parse::<f64>()
            && parsed.is_finite()
            && parsed >= 0.0
        {
            return Some(Duration::from_secs_f64(parsed * multiplier));
        }
    }
    None
}

/// Parse a `--since` flag into seconds for the Kubernetes log API.
pub fn parse_since_seconds(raw: &str) -> Result<i64, CoreError> {
    let duration = parse_duration(raw)
        .ok_or_else(|| CoreError::InvalidArgument(format!("invalid --since duration {raw:?}")))?;
    Ok(duration.as_secs().min(i64::MAX as u64) as i64)
}

pub fn json_list(items: &[Value]) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "List",
        "items": items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use freelens_core::ResourceSummary;
    use std::collections::BTreeMap;

    #[test]
    fn parses_output_formats() {
        assert_eq!(
            parse_output(None, OutputFormat::Table).unwrap(),
            OutputFormat::Table
        );
        assert_eq!(
            parse_output(Some("json"), OutputFormat::Table).unwrap(),
            OutputFormat::Json
        );
        assert_eq!(
            parse_output(Some("YAML"), OutputFormat::Table).unwrap(),
            OutputFormat::Yaml
        );
        assert_eq!(
            parse_output(Some("ndjson"), OutputFormat::Table).unwrap(),
            OutputFormat::Ndjson
        );
        assert_eq!(
            parse_output(Some("text"), OutputFormat::Table).unwrap(),
            OutputFormat::Table
        );
        assert!(parse_output(Some("xml"), OutputFormat::Table).is_err());
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("30s"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("45"), Some(Duration::from_secs(45)));
        assert_eq!(parse_duration("bogus"), None);
        assert_eq!(parse_since_seconds("5m").unwrap(), 300);
        assert!(parse_since_seconds("bogus").is_err());
    }

    #[test]
    fn renders_aligned_table() {
        let headers = vec!["NAME".to_string(), "STATUS".to_string()];
        let rows = vec![
            vec!["pod-a".to_string(), "Running".to_string()],
            vec!["pod-bb".to_string(), "Pending".to_string()],
        ];
        let table = render_table(&headers, &rows);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("NAME"));
        assert!(lines[1].starts_with("pod-a"));
        assert!(lines[2].starts_with("pod-bb"));
        assert!(lines[1].contains("Running"));
        assert!(lines[2].contains("Pending"));
    }

    fn summary(kind: &str, name: &str, namespace: Option<&str>) -> ResourceSummary {
        ResourceSummary {
            api_version: "v1".to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
            namespace: namespace.map(str::to_string),
            uid: None,
            status: "Running".to_string(),
            ready: Some("1/1".to_string()),
            restarts: Some(0),
            created_at: None,
            age: "5m".to_string(),
            columns: BTreeMap::new(),
        }
    }

    #[test]
    fn renders_pod_table_with_namespace_when_all_namespaces() {
        let summaries = vec![
            summary("Pod", "pod-a", Some("shop")),
            summary("Pod", "pod-b", Some("default")),
        ];
        let table = summary_table(&summaries, "Pod", true, true, false);
        let header = table.lines().next().unwrap_or("");
        assert!(header.contains("NAME"));
        assert!(header.contains("NAMESPACE"));
        assert!(table.contains("shop"));
        assert!(table.contains("pod-b"));

        let scoped = summary_table(&summaries, "Pod", true, false, false);
        assert!(!scoped.lines().next().unwrap_or("").contains("NAMESPACE"));
    }
}
