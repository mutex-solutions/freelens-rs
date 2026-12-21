//! Pod log retrieval and streaming.

use futures::{AsyncBufReadExt, TryStreamExt};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, LogParams};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::session::Session;

/// Options for pod log retrieval.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct LogOptions {
    pub container: Option<String>,
    pub previous: bool,
    pub timestamps: bool,
    pub tail_lines: Option<i64>,
    pub since_seconds: Option<i64>,
    pub limit_bytes: Option<i64>,
    pub follow: bool,
}

impl LogOptions {
    fn to_params(&self) -> LogParams {
        LogParams {
            container: self.container.clone(),
            follow: self.follow,
            limit_bytes: self.limit_bytes,
            pretty: false,
            previous: self.previous,
            since_seconds: self.since_seconds,
            since_time: None,
            tail_lines: self.tail_lines,
            timestamps: self.timestamps,
        }
    }
}

fn pod_api(session: &Session, namespace: &str) -> Api<Pod> {
    Api::namespaced(session.client().clone(), namespace)
}

/// List container names and init containers of a pod.
pub async fn pod_containers(
    session: &Session,
    namespace: &str,
    pod: &str,
) -> Result<(Vec<String>, Vec<String>)> {
    let api = pod_api(session, namespace);
    let object = match api.get(pod).await {
        Ok(pod) => pod,
        Err(kube::Error::Api(status)) if status.is_not_found() || status.code == 404 => {
            return Err(CoreError::NotFound(format!("Pod {pod:?}")));
        }
        Err(err) => return Err(CoreError::from(err)),
    };
    let containers = object
        .spec
        .as_ref()
        .map(|spec| spec.containers.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    let init_containers = object
        .spec
        .as_ref()
        .and_then(|spec| spec.init_containers.as_ref())
        .map(|cs| cs.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    Ok((containers, init_containers))
}

/// Choose a single container when the caller did not specify one.
/// Single-container pods resolve automatically; multi-container pods require `--container`.
pub async fn resolve_single_container(
    session: &Session,
    namespace: &str,
    pod: &str,
    container: Option<&str>,
) -> Result<Option<String>> {
    if let Some(container) = container.filter(|c| !c.is_empty()) {
        return Ok(Some(container.to_string()));
    }
    let (containers, _) = pod_containers(session, namespace, pod).await?;
    match containers.len() {
        0 => Ok(None),
        1 => Ok(containers.first().cloned()),
        _ => Err(CoreError::InvalidArgument(format!(
            "pod {pod:?} has multiple containers ({}); specify --container",
            containers.join(", ")
        ))),
    }
}

/// Fetch logs of one pod/container as a string.
pub async fn pod_logs(
    session: &Session,
    namespace: &str,
    pod: &str,
    options: &LogOptions,
) -> Result<String> {
    let options = LogOptions {
        container: resolve_single_container(session, namespace, pod, options.container.as_deref())
            .await?,
        follow: false,
        ..options.clone()
    };
    let api = pod_api(session, namespace);
    match api.logs(pod, &options.to_params()).await {
        Ok(text) => Ok(text),
        Err(kube::Error::Api(status)) if status.is_not_found() || status.code == 404 => {
            Err(CoreError::NotFound(format!("Pod {pod:?}")))
        }
        Err(err) => Err(CoreError::from(err)),
    }
}

/// Follow logs of one pod/container, calling `on_line` for each line.
pub async fn follow_pod_logs<F>(
    session: &Session,
    namespace: &str,
    pod: &str,
    options: &LogOptions,
    mut on_line: F,
) -> Result<()>
where
    F: FnMut(&str),
{
    let options = LogOptions {
        container: resolve_single_container(session, namespace, pod, options.container.as_deref())
            .await?,
        follow: true,
        ..options.clone()
    };
    let api = pod_api(session, namespace);
    let stream = match api.log_stream(pod, &options.to_params()).await {
        Ok(stream) => stream,
        Err(kube::Error::Api(status)) if status.is_not_found() || status.code == 404 => {
            return Err(CoreError::NotFound(format!("Pod {pod:?}")));
        }
        Err(err) => return Err(CoreError::from(err)),
    };
    let mut lines = stream.lines();
    while let Some(line) = lines.try_next().await? {
        on_line(&line);
    }
    Ok(())
}

/// Truncate log text to a maximum number of bytes/chars with an explicit marker.
pub fn truncate_log_text(text: &str, max_bytes: usize) -> (String, bool, usize) {
    if text.len() <= max_bytes {
        return (text.to_string(), false, 0);
    }
    let keep_head = max_bytes / 2;
    let keep_tail = max_bytes.saturating_sub(keep_head);
    let mut start = 0;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let head_end = floor_char_boundary(text, keep_head);
    let tail_start = floor_char_boundary(text, text.len().saturating_sub(keep_tail));
    let head = &text[..head_end];
    let tail = &text[tail_start..];
    let omitted = text.len().saturating_sub(head.len() + tail.len());
    (
        format!("{head}\n... [truncated {omitted} bytes] ...\n{tail}"),
        true,
        omitted,
    )
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Apply a simple regex grep filter to log lines, preserving order.
pub fn filter_log_lines(text: &str, pattern: Option<&str>) -> Result<String> {
    let Some(pattern) = pattern.filter(|p| !p.is_empty()) else {
        return Ok(text.to_string());
    };
    let regex = regex::Regex::new(pattern)
        .map_err(|err| CoreError::InvalidArgument(format!("invalid grep pattern: {err}")))?;
    let filtered: Vec<&str> = text.lines().filter(|line| regex.is_match(line)).collect();
    Ok(filtered.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_text_with_marker() {
        let text = "a".repeat(100);
        let (truncated, did_truncate, omitted) = truncate_log_text(&text, 20);
        assert!(did_truncate);
        assert_eq!(omitted, 80);
        assert!(truncated.contains("truncated 80 bytes"));
        assert!(truncated.len() < text.len() + 60);
    }

    #[test]
    fn keeps_short_text_unchanged() {
        let text = "line one\nline two\n";
        let (unchanged, did_truncate, omitted) = truncate_log_text(text, 100);
        assert!(!did_truncate);
        assert_eq!(omitted, 0);
        assert_eq!(unchanged, text);
    }

    #[test]
    fn filters_lines_with_regex() {
        let text = "INFO started\nERROR broken\nINFO done";
        let filtered = filter_log_lines(text, Some("ERROR")).unwrap();
        assert_eq!(filtered, "ERROR broken");
        assert!(filter_log_lines(text, Some("[")).is_err());
        assert_eq!(filter_log_lines(text, None).unwrap(), text);
    }
}
