//! Terminal UI (`freelens tui`) built on `freelens-core` and `ratatui` 0.30
//! (with ratatui's re-exported `crossterm`).
//!
//! Read-only mode keeps the read-only views and keys. When writes are enabled,
//! mutations only go through the core plan → approval → execute workflow and
//! are recorded in the local audit log; `--read-only` blocks every write key.

use std::io::{self, IsTerminal};
use std::time::Duration;

use chrono::{DateTime, Utc};
use freelens_core::{
    ActionExecution, ActionPlan, ChangeRequest, ClusterIdentity, ConnectOptions, CoreError,
    EventQuery, ResourceCatalog, ResourceQuery, ResourceSummary, Session, StatePaths, VERSION,
    approve_plan, deny_plan, execute_plan, list_events, list_resources, plan_change,
    summarize_resource,
};
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Cell, Clear, List, ListItem, Paragraph, Row, Table, TableState, Wrap,
};
use serde_json::Value;

/// Default upper bound for a single list request when the user did not pass
/// `--request-timeout`, so the UI can never freeze forever on a wedged API.
const DEFAULT_LOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a single non-blocking terminal poll waits before the loop checks
/// for new input.
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Number of resource views in the left pane.
const VIEW_COUNT: usize = 13;

const EMPTY_RECT: Rect = Rect::new(0, 0, 0, 0);

/// Plan lifetime requested by the TUI approval flow.
const PLAN_TTL: Duration = Duration::from_secs(300);

/// Client identifier attached to plans, approvals, executions and audit rows.
const TUI_CLIENT: &str = "tui";

/// Maximum dimensions of the centered confirmation/result popup.
const MODAL_MAX_WIDTH: u16 = 92;
const MODAL_MAX_HEIGHT: u16 = 24;

/// Width used to wrap modal text before vertical scrolling; chosen so lines fit
/// an 80-column terminal as well as the widest popup.
const MODAL_WRAP_WIDTH: usize = 76;

/// Number of logical lines scrolled by PgUp/PgDn in a modal.
const MODAL_SCROLL_PAGE: usize = 10;

/// Bounds for diff and result previews inside a modal.
const MAX_DIFF_LINES: usize = 400;
const MAX_RESULT_LINES: usize = 120;

/// Maximum digits accepted by the scale input modal (i32::MAX has 10 digits).
const MAX_SCALE_INPUT_DIGITS: usize = 10;

/// One resource view in the left-hand list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceView {
    Pods,
    Deployments,
    StatefulSets,
    DaemonSets,
    Services,
    Ingresses,
    Nodes,
    Namespaces,
    Events,
    ConfigMaps,
    Secrets,
    Jobs,
    CronJobs,
}

impl ResourceView {
    /// Views in display order; the first nine map to number keys 1-9.
    const ALL: [ResourceView; VIEW_COUNT] = [
        ResourceView::Pods,
        ResourceView::Deployments,
        ResourceView::StatefulSets,
        ResourceView::DaemonSets,
        ResourceView::Services,
        ResourceView::Ingresses,
        ResourceView::Nodes,
        ResourceView::Namespaces,
        ResourceView::Events,
        ResourceView::ConfigMaps,
        ResourceView::Secrets,
        ResourceView::Jobs,
        ResourceView::CronJobs,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Pods => "Pods",
            Self::Deployments => "Deployments",
            Self::StatefulSets => "StatefulSets",
            Self::DaemonSets => "DaemonSets",
            Self::Services => "Services",
            Self::Ingresses => "Ingresses",
            Self::Nodes => "Nodes",
            Self::Namespaces => "Namespaces",
            Self::Events => "Events",
            Self::ConfigMaps => "ConfigMaps",
            Self::Secrets => "Secrets",
            Self::Jobs => "Jobs",
            Self::CronJobs => "CronJobs",
        }
    }

    /// Resource query understood by `ResourceCatalog::resolve`.
    fn query(self) -> &'static str {
        match self {
            Self::Pods => "pods",
            Self::Deployments => "deployments",
            Self::StatefulSets => "statefulsets",
            Self::DaemonSets => "daemonsets",
            Self::Services => "services",
            Self::Ingresses => "ingresses",
            Self::Nodes => "nodes",
            Self::Namespaces => "namespaces",
            Self::Events => "events",
            Self::ConfigMaps => "configmaps",
            Self::Secrets => "secrets",
            Self::Jobs => "jobs",
            Self::CronJobs => "cronjobs",
        }
    }

    /// Kubernetes kind, used to pick the table columns.
    fn kind(self) -> &'static str {
        match self {
            Self::Pods => "Pod",
            Self::Deployments => "Deployment",
            Self::StatefulSets => "StatefulSet",
            Self::DaemonSets => "DaemonSet",
            Self::Services => "Service",
            Self::Ingresses => "Ingress",
            Self::Nodes => "Node",
            Self::Namespaces => "Namespace",
            Self::Events => "Event",
            Self::ConfigMaps => "ConfigMap",
            Self::Secrets => "Secret",
            Self::Jobs => "Job",
            Self::CronJobs => "CronJob",
        }
    }

    fn is_namespaced(self) -> bool {
        !matches!(self, Self::Nodes | Self::Namespaces)
    }

    fn is_events(self) -> bool {
        matches!(self, Self::Events)
    }

    /// Column headers for this view. Namespaced views get a NAMESPACE column
    /// when `show_namespace` is true (the all-namespaces scope).
    fn headers(self, show_namespace: bool) -> Vec<&'static str> {
        let headers = base_headers_for_kind(self.kind());
        if show_namespace && self.is_namespaced() {
            insert_namespace_column(headers)
        } else {
            headers
        }
    }
}

/// Table headers per kind, mirroring the CLI table conventions.
fn base_headers_for_kind(kind: &str) -> Vec<&'static str> {
    match kind {
        "Pod" => vec!["NAME", "READY", "STATUS", "RESTARTS", "AGE"],
        "Deployment" => vec!["NAME", "READY", "UP-TO-DATE", "AVAILABLE", "AGE"],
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
        "Event" => vec!["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"],
        "ConfigMap" => vec!["NAME", "DATA", "AGE"],
        "Secret" => vec!["NAME", "TYPE", "DATA", "AGE"],
        _ => vec!["NAME", "STATUS", "AGE"],
    }
}

/// Insert a NAMESPACE column after NAME, or at the front when there is no NAME.
fn insert_namespace_column(mut headers: Vec<&'static str>) -> Vec<&'static str> {
    if let Some(position) = headers.iter().position(|header| *header == "NAME") {
        headers.insert(position + 1, "NAMESPACE");
    } else {
        headers.insert(0, "NAMESPACE");
    }
    headers
}

/// Normalize a value for a single-line table cell.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn display_or_dash(value: &str) -> &str {
    if value.is_empty() { "-" } else { value }
}

/// Resolve one `ResourceSummary` field/column for a table header.
fn cell_for(summary: &ResourceSummary, header: &str) -> String {
    let value = match header {
        "NAME" => summary.name.clone(),
        "NAMESPACE" => summary.namespace.clone().unwrap_or_default(),
        "STATUS" | "TYPE" => summary.status.clone(),
        "READY" => summary.ready.clone().unwrap_or_default(),
        "RESTARTS" => summary
            .restarts
            .map(|restarts| restarts.to_string())
            .unwrap_or_default(),
        "AGE" => summary.age.clone(),
        "LAST SEEN" => summary.column("last_seen"),
        other => {
            let key = other.to_ascii_lowercase().replace(['-', ' '], "_");
            summary.columns.get(&key).cloned().unwrap_or_default()
        }
    };
    one_line(&value)
}

fn row_cells(summary: &ResourceSummary, headers: &[&str]) -> Vec<String> {
    headers
        .iter()
        .map(|header| cell_for(summary, header))
        .collect()
}

fn column_width(header: &str) -> Constraint {
    match header {
        "NAME" => Constraint::Length(24),
        "NAMESPACE" => Constraint::Length(14),
        "READY" => Constraint::Length(7),
        "STATUS" | "TYPE" => Constraint::Length(12),
        "RESTARTS" => Constraint::Length(8),
        "AGE" | "LAST SEEN" => Constraint::Length(8),
        "UP-TO-DATE" => Constraint::Length(10),
        "AVAILABLE" => Constraint::Length(9),
        "DESIRED" | "CURRENT" => Constraint::Length(7),
        "CLUSTER-IP" | "EXTERNAL-IP" => Constraint::Length(14),
        "PORTS" => Constraint::Length(14),
        "CLASS" => Constraint::Length(10),
        "HOSTS" => Constraint::Length(20),
        "ADDRESS" => Constraint::Length(16),
        "ROLES" => Constraint::Length(14),
        "VERSION" => Constraint::Length(10),
        "DATA" => Constraint::Length(6),
        "SCHEDULE" => Constraint::Length(14),
        "SUSPEND" => Constraint::Length(7),
        "ACTIVE" | "FAILED" => Constraint::Length(6),
        "LAST SCHEDULE" => Constraint::Length(13),
        "REASON" => Constraint::Length(16),
        "OBJECT" => Constraint::Length(20),
        "MESSAGE" => Constraint::Min(20),
        _ => Constraint::Length(12),
    }
}

/// Namespace scope for namespaced views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NamespaceScope {
    All,
    Default,
}

impl NamespaceScope {
    fn toggled(self) -> Self {
        match self {
            Self::All => Self::Default,
            Self::Default => Self::All,
        }
    }

    fn label(self, default_namespace: &str) -> String {
        match self {
            Self::All => "*".to_string(),
            Self::Default => default_namespace.to_string(),
        }
    }
}

/// Effective API namespace for a view: `None` means all namespaces, which is
/// also what cluster-scoped views always request.
fn scope_namespace(
    namespaced: bool,
    scope: NamespaceScope,
    default_namespace: &str,
) -> Option<&str> {
    if !namespaced {
        return None;
    }
    match scope {
        NamespaceScope::All => None,
        NamespaceScope::Default => Some(default_namespace),
    }
}

fn events_query(scope: NamespaceScope) -> EventQuery {
    EventQuery {
        namespace: None,
        all_namespaces: matches!(scope, NamespaceScope::All),
        field_selector: None,
        warning_only: false,
        limit: None,
    }
}

fn header_scope_label(
    view: ResourceView,
    scope: NamespaceScope,
    default_namespace: &str,
) -> String {
    if view.is_namespaced() {
        scope.label(default_namespace)
    } else {
        "-".to_string()
    }
}

fn scope_description(view: ResourceView, scope: NamespaceScope, default_namespace: &str) -> String {
    if !view.is_namespaced() {
        "cluster-scoped".to_string()
    } else {
        match scope {
            NamespaceScope::All => "all namespaces".to_string(),
            NamespaceScope::Default => format!("namespace {default_namespace}"),
        }
    }
}

/// One-line header with context identity, scope, version and the read-only badge.
fn header_text(
    identity: &ClusterIdentity,
    view: ResourceView,
    scope: NamespaceScope,
    default_namespace: &str,
) -> String {
    header_text_with_badge(identity, view, scope, default_namespace, true)
}

fn header_text_with_badge(
    identity: &ClusterIdentity,
    view: ResourceView,
    scope: NamespaceScope,
    default_namespace: &str,
    read_only: bool,
) -> String {
    let version = identity
        .server_version
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("-");
    let scope = header_scope_label(view, scope, default_namespace);
    let badge = if read_only {
        "[READ-ONLY]"
    } else {
        "[READ-WRITE]"
    };
    format!(
        "freelens tui v{VERSION} | ctx:{} | cluster:{} | ns:{} | k8s:{} | {badge}",
        display_or_dash(&identity.context),
        display_or_dash(&identity.cluster),
        scope,
        version,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    None,
    Quit,
    CloseHelp,
    ToggleHelp,
    Refresh,
    ToggleScope,
    NextView,
    PrevView,
    SelectView(usize),
    SelectNext,
    SelectPrev,
    SelectFirst,
    SelectLast,
    WriteBlocked,
    DeleteSelected,
    ScaleSelected,
    RestartSelected,
    CordonSelected,
    DrainSelected,
    DebugSelected,
}

fn select_view_action(index: usize, view_count: usize) -> Action {
    if index < view_count {
        Action::SelectView(index)
    } else {
        Action::None
    }
}

/// Pure key mapping for the TUI.
fn map_key(key: &KeyEvent, help_visible: bool, view_count: usize) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
    {
        return Action::Quit;
    }
    if help_visible {
        return match key.code {
            KeyCode::Esc | KeyCode::Char('?') => Action::CloseHelp,
            KeyCode::Char('q') => Action::Quit,
            _ => Action::None,
        };
    }
    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => Action::Quit,
        KeyCode::Char('?') => Action::ToggleHelp,
        KeyCode::Char('r') => Action::Refresh,
        KeyCode::Char('a') => Action::ToggleScope,
        KeyCode::Tab | KeyCode::Right => Action::NextView,
        KeyCode::BackTab | KeyCode::Left => Action::PrevView,
        KeyCode::Char('1') => select_view_action(0, view_count),
        KeyCode::Char('2') => select_view_action(1, view_count),
        KeyCode::Char('3') => select_view_action(2, view_count),
        KeyCode::Char('4') => select_view_action(3, view_count),
        KeyCode::Char('5') => select_view_action(4, view_count),
        KeyCode::Char('6') => select_view_action(5, view_count),
        KeyCode::Char('7') => select_view_action(6, view_count),
        KeyCode::Char('8') => select_view_action(7, view_count),
        KeyCode::Char('9') => select_view_action(8, view_count),
        KeyCode::Char('j') | KeyCode::Down => Action::SelectNext,
        KeyCode::Char('k') | KeyCode::Up => Action::SelectPrev,
        KeyCode::Char('g') | KeyCode::Home => Action::SelectFirst,
        KeyCode::Char('G') | KeyCode::End => Action::SelectLast,
        _ => Action::None,
    }
}

/// Pure key mapping for the TUI with mode awareness. The read-only mapping is
/// the read-only key mapping plus an explicit refusal for write keys.
fn map_key_mode(key: &KeyEvent, help_visible: bool, view_count: usize, read_only: bool) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
    {
        return Action::Quit;
    }
    if help_visible {
        return map_key(key, true, view_count);
    }
    let is_write_key = matches!(
        key.code,
        KeyCode::Char('d' | 's' | 'c' | 'x' | 'E') | KeyCode::Delete
    );
    if read_only {
        if is_write_key {
            return Action::WriteBlocked;
        }
        return map_key(key, false, view_count);
    }
    match key.code {
        KeyCode::Char('d') | KeyCode::Delete => Action::DeleteSelected,
        KeyCode::Char('s') => Action::ScaleSelected,
        KeyCode::Char('r') => Action::RestartSelected,
        KeyCode::Char('c') => Action::CordonSelected,
        KeyCode::Char('x') => Action::DrainSelected,
        KeyCode::Char('E') => Action::DebugSelected,
        KeyCode::Char('R') => Action::Refresh,
        _ => map_key(key, false, view_count),
    }
}

fn clamp_selection(selected: usize, len: usize) -> usize {
    if len == 0 { 0 } else { selected.min(len - 1) }
}

fn next_selection(selected: usize, len: usize) -> usize {
    if len == 0 {
        0
    } else {
        selected.saturating_add(1).min(len - 1)
    }
}

fn prev_selection(selected: usize, len: usize) -> usize {
    if len == 0 {
        0
    } else {
        selected.min(len - 1).saturating_sub(1)
    }
}

fn last_selection(len: usize) -> usize {
    len.saturating_sub(1)
}

fn next_view_index(current: usize, count: usize) -> usize {
    if count == 0 { 0 } else { (current + 1) % count }
}

fn prev_view_index(current: usize, count: usize) -> usize {
    if count == 0 {
        0
    } else {
        (current + count.saturating_sub(1)) % count
    }
}

/// One loaded table row: summary plus the object's labels for the detail pane.
#[derive(Debug, Clone)]
struct RowData {
    summary: ResourceSummary,
    labels: Vec<(String, String)>,
}

fn extract_labels(value: &Value) -> Vec<(String, String)> {
    let mut labels: Vec<(String, String)> = value
        .pointer("/metadata/labels")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|text| (key.clone(), text.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    labels.sort_by(|left, right| left.0.cmp(&right.0));
    labels
}

fn row_data_from_value(value: &Value, now: DateTime<Utc>) -> RowData {
    let mut summary = summarize_resource(value, now);
    if summary.kind.eq_ignore_ascii_case("Node")
        && let Some(flag) = value
            .pointer("/spec/unschedulable")
            .and_then(Value::as_bool)
    {
        summary
            .columns
            .insert("unschedulable".to_string(), flag.to_string());
    }
    RowData {
        summary,
        labels: extract_labels(value),
    }
}

/// Whether the selected Node is currently cordoned. Uses the flag captured at
/// load time when available, falling back to the kubectl-style status text.
fn node_is_cordoned(summary: &ResourceSummary) -> bool {
    if let Some(flag) = summary.columns.get("unschedulable") {
        return flag.eq_ignore_ascii_case("true");
    }
    summary
        .status
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case("SchedulingDisabled"))
}

/// Fill in kind/apiVersion from discovery when a list item omits them.
fn with_type_meta(mut value: Value, kind: &str, api_version: &str) -> Value {
    if let Some(object) = value.as_object_mut() {
        let missing_kind = object
            .get("kind")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if missing_kind && !kind.is_empty() {
            object.insert("kind".to_string(), Value::String(kind.to_string()));
        }
        let missing_api_version = object
            .get("apiVersion")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if missing_api_version && !api_version.is_empty() {
            object.insert(
                "apiVersion".to_string(),
                Value::String(api_version.to_string()),
            );
        }
    }
    value
}

/// Lines for the details pane: summary fields, extra columns and labels.
fn detail_lines(row: &RowData) -> Vec<String> {
    let summary = &row.summary;
    let mut lines = vec![
        format!("kind: {}", display_or_dash(&summary.kind)),
        format!("name: {}", display_or_dash(&summary.name)),
    ];
    if let Some(namespace) = summary.namespace.as_deref().filter(|ns| !ns.is_empty()) {
        lines.push(format!("namespace: {namespace}"));
    }
    lines.push(format!("status: {}", display_or_dash(&summary.status)));
    if let Some(ready) = summary.ready.as_deref().filter(|value| !value.is_empty()) {
        lines.push(format!("ready: {ready}"));
    }
    if let Some(restarts) = summary.restarts {
        lines.push(format!("restarts: {restarts}"));
    }
    lines.push(format!("age: {}", display_or_dash(&summary.age)));
    if let Some(created) = summary
        .created_at
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        lines.push(format!("created: {created}"));
    }
    if !summary.api_version.is_empty() {
        lines.push(format!("apiVersion: {}", summary.api_version));
    }
    if let Some(uid) = summary.uid.as_deref().filter(|value| !value.is_empty()) {
        lines.push(format!("uid: {uid}"));
    }
    if !summary.columns.is_empty() {
        lines.push(String::new());
        lines.push("Columns:".to_string());
        for (key, value) in &summary.columns {
            lines.push(format!("  {key}: {}", display_or_dash(value)));
        }
    }
    if !row.labels.is_empty() {
        lines.push(String::new());
        lines.push("Labels:".to_string());
        for (key, value) in &row.labels {
            lines.push(format!("  {key}={value}"));
        }
    }
    lines
}

/// Selected resource identity used to build guarded change requests.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResourceTarget {
    kind: String,
    name: String,
    namespace: Option<String>,
}

impl ResourceTarget {
    fn label(&self) -> String {
        match self.namespace.as_deref() {
            Some(namespace) if !namespace.is_empty() => {
                format!("{}/{}/{}", self.kind, namespace, self.name)
            }
            _ => format!("{}/{}", self.kind, self.name),
        }
    }
}

fn is_scale_kind(kind: &str) -> bool {
    matches!(
        kind,
        "Deployment" | "StatefulSet" | "ReplicaSet" | "ReplicationController"
    )
}

fn is_restart_kind(kind: &str) -> bool {
    matches!(kind, "Deployment" | "StatefulSet" | "DaemonSet")
}

fn is_delete_kind(kind: &str) -> bool {
    !kind.eq_ignore_ascii_case("Event")
}

fn delete_request(target: &ResourceTarget) -> Result<ChangeRequest, String> {
    if !is_delete_kind(&target.kind) {
        return Err(format!("delete is not supported for {}", target.kind));
    }
    Ok(ChangeRequest::Delete {
        kind: target.kind.clone(),
        name: target.name.clone(),
        namespace: target.namespace.clone(),
        force: false,
        grace_period_seconds: None,
        propagation_policy: None,
    })
}

fn scale_request(target: &ResourceTarget, replicas: i32) -> Result<ChangeRequest, String> {
    if !is_scale_kind(&target.kind) {
        return Err(format!("scale is not supported for {}", target.kind));
    }
    if replicas < 0 {
        return Err("replicas must be a non-negative integer".to_string());
    }
    Ok(ChangeRequest::Scale {
        kind: target.kind.clone(),
        name: target.name.clone(),
        namespace: target.namespace.clone(),
        replicas,
    })
}

fn restart_request(target: &ResourceTarget) -> Result<ChangeRequest, String> {
    if !is_restart_kind(&target.kind) {
        return Err(format!(
            "rollout restart is not supported for {}",
            target.kind
        ));
    }
    Ok(ChangeRequest::Restart {
        kind: target.kind.clone(),
        name: target.name.clone(),
        namespace: target.namespace.clone(),
    })
}

fn cordon_request(
    target: &ResourceTarget,
    currently_cordoned: bool,
) -> Result<ChangeRequest, String> {
    if !target.kind.eq_ignore_ascii_case("Node") {
        return Err(format!(
            "cordon/uncordon is not supported for {}",
            target.kind
        ));
    }
    Ok(ChangeRequest::Cordon {
        node: target.name.clone(),
        unschedulable: !currently_cordoned,
    })
}

fn drain_request(target: &ResourceTarget) -> Result<ChangeRequest, String> {
    if !target.kind.eq_ignore_ascii_case("Node") {
        return Err(format!("drain is not supported for {}", target.kind));
    }
    Ok(ChangeRequest::Drain {
        node: target.name.clone(),
        ignore_daemonsets: true,
        delete_emptydir_data: true,
        force: false,
        timeout_seconds: Some(120),
    })
}

fn debug_request(target: &ResourceTarget) -> Result<ChangeRequest, String> {
    if !target.kind.eq_ignore_ascii_case("Pod") {
        return Err(format!("debug is not supported for {}", target.kind));
    }
    Ok(ChangeRequest::Debug {
        pod: target.name.clone(),
        namespace: target.namespace.clone(),
        container_name: None,
        image: Some("busybox:1.36".to_string()),
        container: None,
        target: None,
        command: None,
    })
}

/// Parse the scale modal input as a non-negative 32-bit replica count.
fn validate_scale_input(input: &str) -> Result<i32, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("replicas is required (non-negative integer)".to_string());
    }
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("replicas must be a non-negative integer".to_string());
    }
    text.parse::<i32>()
        .map_err(|_| "replicas is too large".to_string())
}

/// Keep at most `max_lines` diff lines, returning the omitted line count.
fn truncate_diff_lines(diff: &str, max_lines: usize) -> (Vec<String>, usize) {
    let total = diff.lines().count();
    let kept = diff
        .lines()
        .take(max_lines)
        .map(str::to_string)
        .collect::<Vec<_>>();
    let omitted = total.saturating_sub(kept.len());
    (kept, omitted)
}

/// Wrap one logical line at a fixed character width for modal scrolling.
fn wrap_modal_line(line: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    if line.is_empty() {
        return vec![String::new()];
    }
    let mut wrapped = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for ch in line.chars() {
        if count == width {
            wrapped.push(std::mem::take(&mut current));
            count = 0;
        }
        current.push(ch);
        count += 1;
    }
    if !current.is_empty() {
        wrapped.push(current);
    }
    wrapped
}

fn wrap_modal_lines(lines: &[String], width: usize) -> Vec<String> {
    lines
        .iter()
        .flat_map(|line| wrap_modal_line(line, width))
        .collect()
}

fn truncate_to_width(text: &str, width: usize) -> String {
    text.chars().take(width).collect()
}

/// Full logical content shown in the plan confirmation modal.
fn confirmation_lines(plan: &ActionPlan) -> Vec<String> {
    let mut lines = vec![
        format!("Summary: {}", one_line(&plan.summary)),
        format!("Plan ID: {}", plan.plan_id),
        format!("Risk: {}", plan.risk.as_str()),
        format!("Expires: {}", plan.expires_at),
        "Targets:".to_string(),
    ];
    if plan.targets.is_empty() {
        lines.push("  (none)".to_string());
    } else {
        for target in &plan.targets {
            let path = match target.namespace.as_deref() {
                Some(namespace) if !namespace.is_empty() => {
                    format!("{namespace}/{}", target.name)
                }
                _ => target.name.clone(),
            };
            lines.push(format!("  {}/{}", target.kind, one_line(&path)));
        }
    }
    lines.push(String::new());
    lines.push("Diff:".to_string());
    if plan.diff.trim().is_empty() {
        lines.push("  (no diff)".to_string());
    } else {
        let (diff_lines, omitted) = truncate_diff_lines(&plan.diff, MAX_DIFF_LINES);
        lines.extend(diff_lines.into_iter().map(|line| one_line(&line)));
        if omitted > 0 {
            lines.push(format!("... ({omitted} more diff lines truncated)"));
        }
    }
    lines
}

/// Confirmation modal lines wrapped for scrolling/rendering.
fn confirmation_display_lines(plan: &ActionPlan) -> Vec<String> {
    wrap_modal_lines(&confirmation_lines(plan), MODAL_WRAP_WIDTH)
}

fn clamp_scroll(scroll: usize, line_count: usize, height: usize) -> usize {
    if height == 0 {
        return 0;
    }
    scroll.min(line_count.saturating_sub(height))
}

fn scroll_modal(scroll: usize, code: KeyCode, line_count: usize) -> usize {
    let max_scroll = line_count.saturating_sub(1);
    let next = match code {
        KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => scroll.saturating_add(1),
        KeyCode::PageUp => scroll.saturating_sub(MODAL_SCROLL_PAGE),
        KeyCode::PageDown => scroll.saturating_add(MODAL_SCROLL_PAGE),
        KeyCode::Home | KeyCode::Char('g') => 0,
        KeyCode::End | KeyCode::Char('G') => max_scroll,
        _ => return scroll,
    };
    next.min(max_scroll)
}

/// Slice of a modal's wrapped lines visible at `scroll`, truncated to `width`.
fn modal_window(lines: &[String], scroll: usize, height: usize, width: usize) -> Vec<String> {
    if height == 0 || width == 0 {
        return Vec::new();
    }
    let start = clamp_scroll(scroll, lines.len(), height);
    lines
        .iter()
        .skip(start)
        .take(height)
        .map(|line| truncate_to_width(line, width))
        .collect()
}

/// Active modal overlay. Normal navigation is blocked while this is not `None`.
#[derive(Debug)]
enum Modal {
    None,
    ConfirmPlan {
        plan: Box<ActionPlan>,
        scroll: usize,
    },
    ScaleInput {
        target: ResourceTarget,
        input: String,
        error: Option<String>,
    },
    Result {
        title: String,
        lines: Vec<String>,
        scroll: usize,
        is_error: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Error,
}

#[derive(Debug)]
struct App {
    identity: ClusterIdentity,
    default_namespace: String,
    selected_view: usize,
    scope: NamespaceScope,
    rows: Vec<RowData>,
    selected_row: usize,
    loading: bool,
    status: String,
    status_kind: StatusKind,
    help_visible: bool,
    read_only: bool,
    modal: Modal,
}

impl App {
    fn new(identity: ClusterIdentity, default_namespace: String, read_only: bool) -> Self {
        Self {
            identity,
            default_namespace,
            selected_view: 0,
            scope: NamespaceScope::All,
            rows: Vec::new(),
            selected_row: 0,
            loading: true,
            status: "Loading Pods...".to_string(),
            status_kind: StatusKind::Info,
            help_visible: false,
            read_only,
            modal: Modal::None,
        }
    }

    fn current_view(&self) -> ResourceView {
        ResourceView::ALL
            .get(self.selected_view)
            .copied()
            .unwrap_or(ResourceView::Pods)
    }

    fn show_namespace(&self) -> bool {
        self.current_view().is_namespaced() && matches!(self.scope, NamespaceScope::All)
    }

    fn selected_data(&self) -> Option<&RowData> {
        self.rows.get(self.selected_row)
    }

    fn apply_load(
        &mut self,
        view: ResourceView,
        scope: NamespaceScope,
        reset_selection: bool,
        result: Result<Vec<RowData>, String>,
    ) {
        self.loading = false;
        match result {
            Ok(rows) => {
                self.rows = rows;
                self.selected_row = if reset_selection {
                    0
                } else {
                    clamp_selection(self.selected_row, self.rows.len())
                };
                let scope_text = scope_description(view, scope, &self.default_namespace);
                self.status = format!("Loaded {} {} ({scope_text})", self.rows.len(), view.label());
                self.status_kind = StatusKind::Info;
            }
            Err(message) => {
                if reset_selection {
                    self.rows.clear();
                    self.selected_row = 0;
                }
                self.status = format!("Error loading {}: {}", view.label(), one_line(&message));
                self.status_kind = StatusKind::Error;
            }
        }
    }
}

fn selected_target(app: &App) -> Result<ResourceTarget, String> {
    let row = app
        .selected_data()
        .ok_or_else(|| "no resource selected".to_string())?;
    let name = row.summary.name.trim();
    if name.is_empty() {
        return Err("selected resource has no name".to_string());
    }
    let kind = if row.summary.kind.trim().is_empty() {
        app.current_view().kind().to_string()
    } else {
        row.summary.kind.trim().to_string()
    };
    let namespace = row
        .summary
        .namespace
        .as_deref()
        .map(str::trim)
        .filter(|namespace| !namespace.is_empty())
        .map(str::to_string);
    Ok(ResourceTarget {
        kind,
        name: name.to_string(),
        namespace,
    })
}

/// Build a ChangeRequest for the selected row, or explain why the action does
/// not apply to that resource kind.
fn request_for_action(app: &App, action: Action) -> Result<ChangeRequest, String> {
    let target = selected_target(app)?;
    match action {
        Action::DeleteSelected => delete_request(&target),
        Action::RestartSelected => restart_request(&target),
        Action::CordonSelected => {
            let row = app
                .selected_data()
                .ok_or_else(|| "no resource selected".to_string())?;
            cordon_request(&target, node_is_cordoned(&row.summary))
        }
        Action::DrainSelected => drain_request(&target),
        Action::DebugSelected => debug_request(&target),
        _ => Err("unsupported write action".to_string()),
    }
}

#[derive(Debug)]
enum KeyResult {
    Noop,
    Redraw,
    Reload { reset_selection: bool },
    Quit,
    PlanRequest(Box<ChangeRequest>),
    DenyPlan { plan_id: String },
    ApprovePlan { plan_id: String },
}

impl PartialEq for KeyResult {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Noop, Self::Noop) | (Self::Redraw, Self::Redraw) | (Self::Quit, Self::Quit) => {
                true
            }
            (
                Self::Reload {
                    reset_selection: left,
                },
                Self::Reload {
                    reset_selection: right,
                },
            ) => left == right,
            (Self::PlanRequest(left), Self::PlanRequest(right)) => {
                serde_json::to_value(left.as_ref()).ok()
                    == serde_json::to_value(right.as_ref()).ok()
            }
            (Self::DenyPlan { plan_id: left }, Self::DenyPlan { plan_id: right }) => left == right,
            (Self::ApprovePlan { plan_id: left }, Self::ApprovePlan { plan_id: right }) => {
                left == right
            }
            _ => false,
        }
    }
}

impl Eq for KeyResult {}

fn switch_view(app: &mut App, index: usize) -> KeyResult {
    if index >= VIEW_COUNT || index == app.selected_view {
        return KeyResult::Noop;
    }
    app.selected_view = index;
    app.rows.clear();
    app.selected_row = 0;
    KeyResult::Reload {
        reset_selection: true,
    }
}

#[derive(Debug)]
enum ScaleKeyOutcome {
    Noop,
    Redraw,
    Cancel,
    Request(Box<ChangeRequest>),
}

fn handle_scale_input_key(app: &mut App, key: &KeyEvent) -> KeyResult {
    let outcome = match &mut app.modal {
        Modal::ScaleInput {
            target,
            input,
            error,
        } => match key.code {
            KeyCode::Esc => ScaleKeyOutcome::Cancel,
            KeyCode::Backspace => {
                input.pop();
                *error = None;
                ScaleKeyOutcome::Redraw
            }
            KeyCode::Enter => match validate_scale_input(input) {
                Ok(replicas) => match scale_request(target, replicas) {
                    Ok(request) => ScaleKeyOutcome::Request(Box::new(request)),
                    Err(message) => {
                        *error = Some(message);
                        ScaleKeyOutcome::Redraw
                    }
                },
                Err(message) => {
                    *error = Some(message);
                    ScaleKeyOutcome::Redraw
                }
            },
            KeyCode::Char(ch) if ch.is_ascii_digit() => {
                if input.len() < MAX_SCALE_INPUT_DIGITS {
                    input.push(ch);
                    *error = None;
                    ScaleKeyOutcome::Redraw
                } else {
                    ScaleKeyOutcome::Noop
                }
            }
            _ => ScaleKeyOutcome::Noop,
        },
        _ => ScaleKeyOutcome::Noop,
    };
    match outcome {
        ScaleKeyOutcome::Noop => KeyResult::Noop,
        ScaleKeyOutcome::Redraw => KeyResult::Redraw,
        ScaleKeyOutcome::Cancel => {
            app.modal = Modal::None;
            app.status = "Scale canceled".to_string();
            app.status_kind = StatusKind::Info;
            KeyResult::Redraw
        }
        ScaleKeyOutcome::Request(request) => {
            app.modal = Modal::None;
            KeyResult::PlanRequest(request)
        }
    }
}

fn handle_modal_key(app: &mut App, key: &KeyEvent) -> KeyResult {
    let modal = std::mem::replace(&mut app.modal, Modal::None);
    match modal {
        Modal::None => KeyResult::Noop,
        Modal::ConfirmPlan { plan, scroll } => {
            let plan_id = plan.plan_id.clone();
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') => KeyResult::DenyPlan { plan_id },
                KeyCode::Char('y') | KeyCode::Enter => KeyResult::ApprovePlan { plan_id },
                code => {
                    let line_count = confirmation_display_lines(&plan).len();
                    let next_scroll = scroll_modal(scroll, code, line_count);
                    let changed = next_scroll != scroll;
                    app.modal = Modal::ConfirmPlan {
                        plan,
                        scroll: next_scroll,
                    };
                    if changed {
                        KeyResult::Redraw
                    } else {
                        KeyResult::Noop
                    }
                }
            }
        }
        Modal::ScaleInput { .. } => {
            app.modal = modal;
            handle_scale_input_key(app, key)
        }
        Modal::Result {
            title,
            lines,
            scroll,
            is_error,
        } => match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => KeyResult::Redraw,
            code => {
                let next_scroll = scroll_modal(scroll, code, lines.len());
                let changed = next_scroll != scroll;
                app.modal = Modal::Result {
                    title,
                    lines,
                    scroll: next_scroll,
                    is_error,
                };
                if changed {
                    KeyResult::Redraw
                } else {
                    KeyResult::Noop
                }
            }
        },
    }
}

fn handle_key(app: &mut App, key: &KeyEvent) -> KeyResult {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
    {
        return KeyResult::Quit;
    }
    if !matches!(app.modal, Modal::None) {
        return handle_modal_key(app, key);
    }
    match map_key_mode(key, app.help_visible, VIEW_COUNT, app.read_only) {
        Action::None => KeyResult::Noop,
        Action::Quit => KeyResult::Quit,
        Action::CloseHelp => {
            app.help_visible = false;
            KeyResult::Redraw
        }
        Action::ToggleHelp => {
            app.help_visible = !app.help_visible;
            KeyResult::Redraw
        }
        Action::Refresh => KeyResult::Reload {
            reset_selection: false,
        },
        Action::ToggleScope => {
            app.scope = app.scope.toggled();
            let view = app.current_view();
            if view.is_namespaced() {
                app.rows.clear();
                app.selected_row = 0;
                KeyResult::Reload {
                    reset_selection: true,
                }
            } else {
                let label = app.scope.label(&app.default_namespace);
                app.status_kind = StatusKind::Info;
                app.status = format!(
                    "Namespace scope set to {label} ({} is cluster-scoped)",
                    view.label()
                );
                KeyResult::Redraw
            }
        }
        Action::NextView => switch_view(app, next_view_index(app.selected_view, VIEW_COUNT)),
        Action::PrevView => switch_view(app, prev_view_index(app.selected_view, VIEW_COUNT)),
        Action::SelectView(index) => switch_view(app, index),
        Action::SelectNext => {
            let selected = next_selection(app.selected_row, app.rows.len());
            if selected == app.selected_row {
                KeyResult::Noop
            } else {
                app.selected_row = selected;
                KeyResult::Redraw
            }
        }
        Action::SelectPrev => {
            let selected = prev_selection(app.selected_row, app.rows.len());
            if selected == app.selected_row {
                KeyResult::Noop
            } else {
                app.selected_row = selected;
                KeyResult::Redraw
            }
        }
        Action::SelectFirst => {
            if app.selected_row == 0 {
                KeyResult::Noop
            } else {
                app.selected_row = 0;
                KeyResult::Redraw
            }
        }
        Action::SelectLast => {
            let selected = last_selection(app.rows.len());
            if selected == app.selected_row {
                KeyResult::Noop
            } else {
                app.selected_row = selected;
                KeyResult::Redraw
            }
        }
        Action::WriteBlocked => {
            app.status = "TUI is in read-only mode".to_string();
            app.status_kind = StatusKind::Error;
            KeyResult::Redraw
        }
        action @ (Action::DeleteSelected
        | Action::RestartSelected
        | Action::CordonSelected
        | Action::DrainSelected
        | Action::DebugSelected) => match request_for_action(app, action) {
            Ok(request) => KeyResult::PlanRequest(Box::new(request)),
            Err(message) => {
                app.status = message;
                app.status_kind = StatusKind::Error;
                KeyResult::Redraw
            }
        },
        Action::ScaleSelected => match selected_target(app) {
            Ok(target) if is_scale_kind(&target.kind) => {
                app.modal = Modal::ScaleInput {
                    target,
                    input: String::new(),
                    error: None,
                };
                KeyResult::Redraw
            }
            Ok(target) => {
                app.status = format!("scale is not supported for {}", target.kind);
                app.status_kind = StatusKind::Error;
                KeyResult::Redraw
            }
            Err(message) => {
                app.status = message;
                app.status_kind = StatusKind::Error;
                KeyResult::Redraw
            }
        },
    }
}

fn format_timeout(timeout: Duration) -> String {
    if timeout.as_millis() < 1000 {
        format!("{}ms", timeout.as_millis())
    } else {
        format!("{}s", timeout.as_secs())
    }
}

async fn load_rows(
    session: &Session,
    catalog: &ResourceCatalog,
    view: ResourceView,
    scope: NamespaceScope,
) -> Result<Vec<RowData>, CoreError> {
    let descriptor = catalog.resolve(view.query())?;
    let now = Utc::now();
    if view.is_events() {
        let events = list_events(session, catalog, &events_query(scope)).await?;
        let rows = events
            .into_iter()
            .map(|value| {
                let value = with_type_meta(value, &descriptor.kind, &descriptor.api_version);
                row_data_from_value(&value, now)
            })
            .collect();
        return Ok(rows);
    }

    let namespace = scope_namespace(descriptor.namespaced, scope, session.default_namespace());
    let listed = list_resources(session, &descriptor, namespace, &ResourceQuery::default()).await?;
    let mut rows = Vec::with_capacity(listed.items().len());
    for item in listed.items() {
        let value = serde_json::to_value(item)?;
        let value = with_type_meta(value, &descriptor.kind, &descriptor.api_version);
        rows.push(row_data_from_value(&value, now));
    }
    Ok(rows)
}

async fn load_rows_with_timeout(
    session: &Session,
    catalog: &ResourceCatalog,
    view: ResourceView,
    scope: NamespaceScope,
    timeout: Duration,
) -> Result<Vec<RowData>, String> {
    match tokio::time::timeout(timeout, load_rows(session, catalog, view, scope)).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err(format!("timed out after {}", format_timeout(timeout))),
    }
}

/// Restores the terminal on every exit path, including early `?` returns.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = ratatui::try_restore();
    }
}

/// Start the TUI. Fails immediately when stdin or stdout is not a TTY.
pub async fn run(options: &ConnectOptions, read_only: bool) -> anyhow::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        anyhow::bail!("`freelens tui` requires a TTY: stdin and stdout must both be terminals");
    }

    eprintln!("Connecting to Kubernetes cluster...");
    let mut session = Session::connect(options).await?;
    session.enrich_identity().await;
    let catalog = ResourceCatalog::discover(session.client()).await?;

    let default_namespace = session.default_namespace().to_string();
    let mut app = App::new(session.identity().clone(), default_namespace, read_only);
    let timeout = options.request_timeout.unwrap_or(DEFAULT_LOAD_TIMEOUT);
    let paths = StatePaths::default();

    let mut terminal = ratatui::try_init()?;
    let _guard = TerminalGuard;
    run_ui(&mut terminal, &mut app, &session, &catalog, &paths, timeout).await
}

async fn run_ui(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    session: &Session,
    catalog: &ResourceCatalog,
    paths: &StatePaths,
    timeout: Duration,
) -> anyhow::Result<()> {
    load_current(terminal, app, session, catalog, timeout, true).await?;

    loop {
        let Some(event) = poll_event().await? else {
            continue;
        };
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                match handle_key(app, &key) {
                    KeyResult::Quit => break,
                    KeyResult::Redraw => {
                        terminal.draw(|frame| draw_ui(frame, app))?;
                    }
                    KeyResult::Noop => {}
                    KeyResult::Reload { reset_selection } => {
                        load_current(terminal, app, session, catalog, timeout, reset_selection)
                            .await?;
                    }
                    KeyResult::PlanRequest(request) => {
                        create_plan_feedback(terminal, app, session, catalog, paths, *request)
                            .await?;
                    }
                    KeyResult::DenyPlan { plan_id } => {
                        match deny_plan(paths, &plan_id, TUI_CLIENT, Some("denied in TUI")) {
                            Ok(_) => {
                                app.status = format!("Plan {plan_id} denied.");
                                app.status_kind = StatusKind::Info;
                            }
                            Err(err) => {
                                app.status = core_error_message("Deny failed", &err);
                                app.status_kind = StatusKind::Error;
                            }
                        }
                        app.modal = Modal::None;
                        terminal.draw(|frame| draw_ui(frame, app))?;
                    }
                    KeyResult::ApprovePlan { plan_id } => {
                        run_approved_plan(
                            terminal, app, session, catalog, paths, timeout, &plan_id,
                        )
                        .await?;
                    }
                }
            }
            Event::Resize(_, _) => {
                terminal.draw(|frame| draw_ui(frame, app))?;
            }
            _ => {}
        }
    }
    Ok(())
}

async fn poll_event() -> anyhow::Result<Option<Event>> {
    let event = tokio::task::spawn_blocking(|| -> io::Result<Option<Event>> {
        if event::poll(EVENT_POLL_INTERVAL)? {
            Ok(Some(event::read()?))
        } else {
            Ok(None)
        }
    })
    .await??;
    Ok(event)
}

async fn load_current(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    session: &Session,
    catalog: &ResourceCatalog,
    timeout: Duration,
    reset_selection: bool,
) -> anyhow::Result<()> {
    let view = app.current_view();
    let scope = app.scope;
    app.loading = true;
    app.status_kind = StatusKind::Info;
    app.status = format!("Loading {}...", view.label());
    terminal.draw(|frame| draw_ui(frame, app))?;

    let result = load_rows_with_timeout(session, catalog, view, scope, timeout).await;
    app.apply_load(view, scope, reset_selection, result);
    terminal.draw(|frame| draw_ui(frame, app))?;
    Ok(())
}

fn core_error_message(prefix: &str, err: &CoreError) -> String {
    let detail = match err {
        CoreError::Timeout(message) => format!("expired/timed out: {message}"),
        CoreError::Conflict(message) => format!("conflict: {message}"),
        CoreError::Approval(message) => format!("approval: {message}"),
        other => other.to_string(),
    };
    format!("{prefix}: {}", one_line(&detail))
}

fn execution_result_lines(execution: &ActionExecution) -> Vec<String> {
    let mut lines = vec![
        format!("Plan executed: {}", one_line(&execution.plan_id)),
        format!("Outcome: {}", one_line(&execution.outcome)),
        format!("Approval: {}", one_line(&execution.approval_id)),
    ];
    match serde_json::to_string_pretty(&execution.result) {
        Ok(pretty) => {
            lines.push(String::new());
            lines.push("Result:".to_string());
            let (result_lines, omitted) = truncate_diff_lines(&pretty, MAX_RESULT_LINES);
            lines.extend(result_lines.into_iter().map(|line| one_line(&line)));
            if omitted > 0 {
                lines.push(format!("... ({omitted} more result lines truncated)"));
            }
        }
        Err(err) => lines.push(format!("Result could not be formatted: {err}")),
    }
    lines
}

async fn approve_and_execute(
    session: &Session,
    catalog: &ResourceCatalog,
    paths: &StatePaths,
    plan_id: &str,
) -> Result<ActionExecution, String> {
    let approval = approve_plan(paths, plan_id, TUI_CLIENT)
        .map_err(|err| core_error_message("Approve failed", &err))?;
    execute_plan(
        session,
        catalog,
        paths,
        plan_id,
        &approval.approval_id,
        Some(TUI_CLIENT),
    )
    .await
    .map_err(|err| core_error_message("Execute failed", &err))
}

async fn create_plan_feedback(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    session: &Session,
    catalog: &ResourceCatalog,
    paths: &StatePaths,
    request: ChangeRequest,
) -> anyhow::Result<()> {
    let action = request.action_name().to_string();
    app.modal = Modal::None;
    app.status = format!("Planning {action}...");
    app.status_kind = StatusKind::Info;
    terminal.draw(|frame| draw_ui(frame, app))?;

    match plan_change(
        session,
        catalog,
        paths,
        request,
        Some(TUI_CLIENT.to_string()),
        Some(PLAN_TTL),
        false,
    )
    .await
    {
        Ok(plan) => {
            app.status = format!(
                "Plan {} ready for approval: {}",
                plan.plan_id,
                one_line(&plan.summary)
            );
            app.status_kind = StatusKind::Info;
            app.modal = Modal::ConfirmPlan {
                plan: Box::new(plan),
                scroll: 0,
            };
        }
        Err(err) => {
            let prefix = format!("Plan failed ({action})");
            app.status = core_error_message(&prefix, &err);
            app.status_kind = StatusKind::Error;
            app.modal = Modal::None;
        }
    }
    terminal.draw(|frame| draw_ui(frame, app))?;
    Ok(())
}

async fn run_approved_plan(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    session: &Session,
    catalog: &ResourceCatalog,
    paths: &StatePaths,
    timeout: Duration,
    plan_id: &str,
) -> anyhow::Result<()> {
    app.status = format!("Executing plan {plan_id}...");
    app.status_kind = StatusKind::Info;
    terminal.draw(|frame| draw_ui(frame, app))?;

    let outcome = approve_and_execute(session, catalog, paths, plan_id).await;
    let (message, status_kind, title, lines, is_error) = match outcome {
        Ok(execution) => {
            let message = format!("Executed plan {plan_id}: {}", one_line(&execution.outcome));
            (
                message,
                StatusKind::Info,
                "Plan executed".to_string(),
                execution_result_lines(&execution),
                false,
            )
        }
        Err(message) => {
            let lines = vec![format!("Plan: {plan_id}"), String::new(), message.clone()];
            (
                message,
                StatusKind::Error,
                "Action failed".to_string(),
                lines,
                true,
            )
        }
    };

    let view = app.current_view();
    let scope = app.scope;
    let rows = load_rows_with_timeout(session, catalog, view, scope, timeout).await;
    app.apply_load(view, scope, false, rows);
    app.status = message;
    app.status_kind = status_kind;
    app.modal = Modal::Result {
        title,
        lines: wrap_modal_lines(&lines, MODAL_WRAP_WIDTH),
        scroll: 0,
        is_error,
    };
    terminal.draw(|frame| draw_ui(frame, app))?;
    Ok(())
}

fn draw_ui(frame: &mut Frame, app: &App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(2),
    ])
    .split(area);
    let header_area = chunks[0];
    let body_area = chunks[1];
    let status_area = chunks[2];

    render_header(frame, header_area, app);
    let (views_area, table_area, details_area) = body_rects(body_area);
    render_views(frame, views_area, app);
    render_table(frame, table_area, app);
    render_details(frame, details_area, app);
    render_status(frame, status_area, app);

    if app.help_visible {
        render_help(frame, area, app);
    }
    if !matches!(app.modal, Modal::None) {
        render_modal(frame, area, app);
    }
}

fn body_rects(area: Rect) -> (Rect, Rect, Rect) {
    if area.width == 0 || area.height == 0 {
        let empty = Rect::new(area.x, area.y, 0, 0);
        return (empty, empty, empty);
    }
    let views_width = if area.width >= 48 { 20 } else { area.width / 3 };
    let chunks =
        Layout::horizontal([Constraint::Length(views_width), Constraint::Min(0)]).split(area);
    let views_area = chunks[0];
    let (table_area, details_area) = content_rects(chunks[1]);
    (views_area, table_area, details_area)
}

fn content_rects(area: Rect) -> (Rect, Rect) {
    if area.width == 0 || area.height == 0 {
        return (EMPTY_RECT, EMPTY_RECT);
    }
    if area.width >= 100 && area.height >= 6 {
        let chunks = Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)])
            .split(area);
        return (chunks[0], chunks[1]);
    }
    if area.height >= 8 {
        let chunks =
            Layout::vertical([Constraint::Percentage(65), Constraint::Percentage(35)]).split(area);
        return (chunks[0], chunks[1]);
    }
    (area, Rect::new(area.x, area.y, 0, 0))
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let view = app.current_view();
    let text = if app.read_only {
        header_text(&app.identity, view, app.scope, &app.default_namespace)
    } else {
        header_text_with_badge(
            &app.identity,
            view,
            app.scope,
            &app.default_namespace,
            false,
        )
    };
    let paragraph = Paragraph::new(Line::from(Span::styled(
        text,
        Style::default()
            .fg(Color::White)
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(paragraph, area);
}

fn render_views(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let current = app.current_view();
    let items: Vec<ListItem> = ResourceView::ALL
        .iter()
        .enumerate()
        .map(|(index, view)| {
            let marker = if *view == current { ">" } else { " " };
            let key = if index < 9 {
                (index + 1).to_string()
            } else {
                "·".to_string()
            };
            let text = format!("{marker} {key} {}", view.label());
            let style = if *view == current {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(Span::styled(text, style)))
        })
        .collect();
    let list = List::new(items).block(Block::bordered().title("Views"));
    frame.render_widget(list, area);
}

fn render_table(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let view = app.current_view();
    let headers = view.headers(app.show_namespace());
    let scope_text = scope_description(view, app.scope, &app.default_namespace);
    let title = if app.loading {
        format!("{} ({scope_text}) - loading...", view.label())
    } else {
        format!("{} ({scope_text}) - {} items", view.label(), app.rows.len())
    };
    let block = Block::bordered().title(title);

    if app.rows.is_empty() {
        let message = if app.loading {
            "Loading..."
        } else {
            "No resources found."
        };
        let paragraph = Paragraph::new(message)
            .block(block)
            .wrap(Wrap { trim: true });
        frame.render_widget(paragraph, area);
        return;
    }

    let header_row = Row::new(
        headers
            .iter()
            .map(|header| Cell::from(*header))
            .collect::<Vec<_>>(),
    )
    .style(
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    );
    let rows: Vec<Row> = app
        .rows
        .iter()
        .map(|row| {
            let cells = row_cells(&row.summary, &headers);
            Row::new(cells.into_iter().map(Cell::from).collect::<Vec<_>>())
        })
        .collect();
    let widths: Vec<Constraint> = headers.iter().map(|header| column_width(header)).collect();
    let table = Table::new(rows, widths)
        .header(header_row)
        .block(block)
        .column_spacing(1)
        .highlight_symbol("> ")
        .row_highlight_style(
            Style::default()
                .fg(Color::White)
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );
    let selected = Some(clamp_selection(app.selected_row, app.rows.len()));
    let mut state = TableState::new().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_details(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let selected = app.selected_data();
    let title = match selected {
        Some(row) if !row.summary.name.is_empty() => {
            format!("Details: {}", one_line(&row.summary.name))
        }
        _ => "Details".to_string(),
    };
    let text = match selected {
        Some(row) => Text::from(
            detail_lines(row)
                .into_iter()
                .map(Line::from)
                .collect::<Vec<_>>(),
        ),
        None => Text::from("No resource selected"),
    };
    let paragraph = Paragraph::new(text)
        .block(Block::bordered().title(title))
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

fn render_status(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let status_style = match app.status_kind {
        StatusKind::Error => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        StatusKind::Info => Style::default().fg(Color::Gray),
    };
    let hints = if app.read_only {
        " q quit | r refresh | Tab/Left/Right views | 1-9 view | j/k rows | g/G top/bottom | a namespaces | ? help"
    } else {
        " q quit | R refresh | Tab/Right views | j/k rows | a namespaces | d delete | s scale | r restart | c cordon | x drain | E debug | ? help"
    };
    let lines = vec![
        Line::from(Span::styled(
            format!(" {}", one_line(&app.status)),
            status_style,
        )),
        Line::from(Span::styled(hints, Style::default().fg(Color::DarkGray))),
    ];
    frame.render_widget(Paragraph::new(lines), area);
}

fn popup_rect(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let width = area.width.min(max_width);
    let height = area.height.min(max_height);
    let x = area.x.saturating_add(area.width.saturating_sub(width) / 2);
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(height) / 2);
    Rect::new(x, y, width, height)
}

fn mode_note(read_only: bool) -> &'static str {
    if read_only {
        "Read-only mode: no mutation, exec, delete or edit actions are available."
    } else {
        "Write mode: every action creates a plan that must be approved; denied and executed plans are audited."
    }
}

fn render_help(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (max_width, max_height) = if app.read_only { (68, 20) } else { (80, 28) };
    let popup = popup_rect(area, max_width, max_height);
    if popup.width == 0 || popup.height == 0 {
        return;
    }
    let mut lines = vec![
        Line::from(if app.read_only {
            "freelens tui - read-only"
        } else {
            "freelens tui - write mode (plan + approval)"
        }),
        Line::from(""),
        Line::from("q / Esc         quit"),
        Line::from(if app.read_only {
            "r               refresh current view"
        } else {
            "R               refresh current view"
        }),
        Line::from("Tab / Left / Right  switch views"),
        Line::from("1-9             jump to view"),
        Line::from("j / Down        next row"),
        Line::from("k / Up          previous row"),
        Line::from("g / Home        first row"),
        Line::from("G / End         last row"),
        Line::from("a               toggle all namespaces / default namespace"),
        Line::from("?               toggle this help"),
        Line::from("Esc             close this help"),
    ];
    if !app.read_only {
        lines.push(Line::from(""));
        lines.push(Line::from(
            "Write actions (each creates a plan for approval):",
        ));
        lines.push(Line::from("d / Delete      delete selected resource"));
        lines.push(Line::from(
            "s               scale workload (Deployment/StatefulSet/ReplicaSet/ReplicationController)",
        ));
        lines.push(Line::from(
            "r               rollout restart (Deployment/StatefulSet/DaemonSet)",
        ));
        lines.push(Line::from("c               cordon / uncordon node"));
        lines.push(Line::from("x               drain node"));
        lines.push(Line::from(
            "E               debug pod (ephemeral busybox container)",
        ));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(mode_note(app.read_only)));
    let paragraph = Paragraph::new(lines)
        .block(Block::bordered().title("Help"))
        .wrap(Wrap { trim: false });
    frame.render_widget(Clear, popup);
    frame.render_widget(paragraph, popup);
}

fn render_popup_block(
    frame: &mut Frame,
    area: Rect,
    max_width: u16,
    max_height: u16,
    title: String,
) -> Option<Rect> {
    let popup = popup_rect(area, max_width, max_height);
    if popup.width == 0 || popup.height == 0 {
        return None;
    }
    let block = Block::bordered().title(title);
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        None
    } else {
        Some(inner)
    }
}

fn modal_line_style(line: &str) -> Style {
    if line.starts_with('+') {
        Style::default().fg(Color::Green)
    } else if line.starts_with('-') {
        Style::default().fg(Color::Red)
    } else if line.starts_with('@') {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default()
    }
}

fn render_scrollable_modal(
    frame: &mut Frame,
    inner: Rect,
    lines: &[String],
    scroll: usize,
    footer: &str,
    is_error: bool,
) {
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let footer_rows = u16::from(inner.height >= 2);
    let content_height = inner.height.saturating_sub(footer_rows) as usize;
    let visible = modal_window(lines, scroll, content_height, inner.width as usize);
    let rendered: Vec<Line> = visible
        .into_iter()
        .map(|line| {
            let style = modal_line_style(&line);
            Line::from(Span::styled(one_line(&line), style))
        })
        .collect();
    let content_area = Rect::new(inner.x, inner.y, inner.width, content_height as u16);
    frame.render_widget(Paragraph::new(Text::from(rendered)), content_area);
    if footer_rows == 1 {
        let footer_area = Rect::new(
            inner.x,
            inner.y.saturating_add(inner.height.saturating_sub(1)),
            inner.width,
            1,
        );
        let footer_text = truncate_to_width(footer, inner.width as usize);
        let style = if is_error {
            Style::default().fg(Color::Red)
        } else {
            Style::default().fg(Color::Gray)
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(footer_text, style))),
            footer_area,
        );
    }
}

fn render_modal(frame: &mut Frame, area: Rect, app: &App) {
    match &app.modal {
        Modal::None => {}
        Modal::ConfirmPlan { plan, scroll } => {
            let Some(inner) = render_popup_block(
                frame,
                area,
                MODAL_MAX_WIDTH,
                MODAL_MAX_HEIGHT,
                "Confirm action".to_string(),
            ) else {
                return;
            };
            let lines = confirmation_display_lines(plan);
            render_scrollable_modal(
                frame,
                inner,
                &lines,
                *scroll,
                " y/Enter approve | n/Esc cancel | Up/Down/PgUp/PgDn scroll",
                false,
            );
        }
        Modal::ScaleInput {
            target,
            input,
            error,
        } => {
            let Some(inner) =
                render_popup_block(frame, area, 64, 9, format!("Scale {}", target.label()))
            else {
                return;
            };
            let mut lines = vec![
                Line::from(format!("Target: {}", one_line(&target.label()))),
                Line::from(format!("Replicas (non-negative integer): {input}_")),
            ];
            if let Some(error) = error {
                lines.push(Line::from(Span::styled(
                    one_line(error),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                " digits | Backspace | Enter create plan | Esc cancel",
                Style::default().fg(Color::Gray),
            )));
            let content_area = Rect::new(inner.x, inner.y, inner.width, inner.height);
            frame.render_widget(Paragraph::new(Text::from(lines)), content_area);
        }
        Modal::Result {
            title,
            lines,
            scroll,
            is_error,
        } => {
            let Some(inner) = render_popup_block(
                frame,
                area,
                MODAL_MAX_WIDTH,
                MODAL_MAX_HEIGHT,
                title.clone(),
            ) else {
                return;
            };
            render_scrollable_modal(
                frame,
                inner,
                lines,
                *scroll,
                " Enter/Esc close | Up/Down/PgUp/PgDn scroll",
                *is_error,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freelens_core::{PlanStatus, RiskClass, TargetRef};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn test_identity() -> ClusterIdentity {
        ClusterIdentity {
            context: "dev-ctx".to_string(),
            cluster: "dev-cluster".to_string(),
            server: "https://127.0.0.1:6443".to_string(),
            user: Some("dev".to_string()),
            namespace: "default".to_string(),
            cluster_uid: None,
            server_version: Some("v1.34.0".to_string()),
            principal: Some("dev".to_string()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn summary(
        kind: &str,
        name: &str,
        namespace: Option<&str>,
        status: &str,
        ready: Option<&str>,
        restarts: Option<i64>,
        age: &str,
        columns: &[(&str, &str)],
    ) -> ResourceSummary {
        ResourceSummary {
            api_version: "v1".to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
            namespace: namespace.map(str::to_string),
            uid: None,
            status: status.to_string(),
            ready: ready.map(str::to_string),
            restarts,
            created_at: None,
            age: age.to_string(),
            columns: columns
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
        }
    }

    fn row(summary: ResourceSummary) -> RowData {
        RowData {
            summary,
            labels: Vec::new(),
        }
    }

    fn write_app_for(view: ResourceView, rows: Vec<RowData>) -> App {
        let selected_view = ResourceView::ALL
            .iter()
            .position(|candidate| *candidate == view)
            .expect("view is present");
        let mut app = App::new(test_identity(), "default".to_string(), false);
        app.selected_view = selected_view;
        app.rows = rows;
        app.loading = false;
        app
    }

    fn test_plan() -> ActionPlan {
        let diff = (0..30)
            .map(|index| format!("+line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        ActionPlan {
            plan_id: "plan_test".to_string(),
            plan_hash: "hash".to_string(),
            created_at: "2026-12-20T00:00:00.000Z".to_string(),
            expires_at: "2026-12-20T00:05:00.000Z".to_string(),
            requester: None,
            client: Some("tui".to_string()),
            context: test_identity(),
            request: ChangeRequest::Scale {
                kind: "Deployment".to_string(),
                name: "web".to_string(),
                namespace: Some("default".to_string()),
                replicas: 3,
            },
            targets: vec![TargetRef {
                api_version: "apps/v1".to_string(),
                kind: "Deployment".to_string(),
                plural: "deployments".to_string(),
                namespace: Some("default".to_string()),
                name: "web".to_string(),
                uid: Some("uid-1".to_string()),
                resource_version: Some("42".to_string()),
            }],
            preconditions: Vec::new(),
            diff: format!("--- old\n+++ new\n{diff}"),
            risk: RiskClass::Medium,
            summary: "scale Deployment/default/web replicas 1 -> 3".to_string(),
            dry_run: None,
            status: PlanStatus::Pending,
            approval_id: None,
            decided_at: None,
            decided_by: None,
            executed_at: None,
            result: None,
            error: None,
        }
    }

    #[test]
    fn view_count_matches_all_views() {
        assert_eq!(VIEW_COUNT, ResourceView::ALL.len());
        assert_eq!(ResourceView::ALL[0], ResourceView::Pods);
        assert_eq!(ResourceView::ALL[8], ResourceView::Events);
    }

    #[test]
    fn pod_headers_and_row() {
        let headers = ResourceView::Pods.headers(false);
        assert_eq!(headers, vec!["NAME", "READY", "STATUS", "RESTARTS", "AGE"]);
        let pod = summary(
            "Pod",
            "web-1",
            Some("default"),
            "Running",
            Some("1/1"),
            Some(2),
            "5m",
            &[("pod_ip", "10.0.0.5")],
        );
        assert_eq!(
            row_cells(&pod, &headers),
            vec!["web-1", "1/1", "Running", "2", "5m"]
        );
    }

    #[test]
    fn deployment_headers_and_row() {
        let headers = ResourceView::Deployments.headers(false);
        assert_eq!(
            headers,
            vec!["NAME", "READY", "UP-TO-DATE", "AVAILABLE", "AGE"]
        );
        let deployment = summary(
            "Deployment",
            "api",
            Some("default"),
            "Available",
            Some("2/2"),
            None,
            "3h",
            &[("up_to_date", "2"), ("available", "2")],
        );
        assert_eq!(
            row_cells(&deployment, &headers),
            vec!["api", "2/2", "2", "2", "3h"]
        );
    }

    #[test]
    fn service_headers_and_row() {
        let headers = ResourceView::Services.headers(false);
        assert_eq!(
            headers,
            vec!["NAME", "TYPE", "CLUSTER-IP", "EXTERNAL-IP", "PORTS", "AGE"]
        );
        let service = summary(
            "Service",
            "web",
            Some("default"),
            "ClusterIP",
            None,
            None,
            "2d",
            &[
                ("cluster_ip", "10.96.0.10"),
                ("external_ip", "<none>"),
                ("ports", "80/TCP"),
            ],
        );
        assert_eq!(
            row_cells(&service, &headers),
            vec!["web", "ClusterIP", "10.96.0.10", "<none>", "80/TCP", "2d"]
        );
    }

    #[test]
    fn node_headers_and_row() {
        let headers = ResourceView::Nodes.headers(false);
        assert_eq!(headers, vec!["NAME", "STATUS", "ROLES", "VERSION", "AGE"]);
        let node = summary(
            "Node",
            "worker-1",
            None,
            "Ready",
            None,
            None,
            "10d",
            &[("roles", "worker"), ("version", "v1.34.0")],
        );
        assert_eq!(
            row_cells(&node, &headers),
            vec!["worker-1", "Ready", "worker", "v1.34.0", "10d"]
        );
    }

    #[test]
    fn event_headers_and_row() {
        let headers = ResourceView::Events.headers(false);
        assert_eq!(
            headers,
            vec!["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"]
        );
        let event = summary(
            "Event",
            "web-1.abc",
            Some("default"),
            "Warning",
            None,
            None,
            "1m",
            &[
                ("last_seen", "30s"),
                ("reason", "BackOff"),
                ("object", "Pod/web-1"),
                ("message", "Back-off restarting failed container"),
                ("count", "4"),
            ],
        );
        assert_eq!(
            row_cells(&event, &headers),
            vec![
                "30s",
                "Warning",
                "BackOff",
                "Pod/web-1",
                "Back-off restarting failed container"
            ]
        );
    }

    #[test]
    fn generic_headers_fallback() {
        assert_eq!(
            base_headers_for_kind("Widget"),
            vec!["NAME", "STATUS", "AGE"]
        );
        let widget = summary("Widget", "thing", None, "Active", None, None, "1h", &[]);
        let headers = base_headers_for_kind("Widget");
        assert_eq!(row_cells(&widget, &headers), vec!["thing", "Active", "1h"]);
    }

    #[test]
    fn namespace_column_is_only_added_for_namespaced_views() {
        assert_eq!(
            ResourceView::Pods.headers(true),
            vec!["NAME", "NAMESPACE", "READY", "STATUS", "RESTARTS", "AGE"]
        );
        assert_eq!(
            ResourceView::Events.headers(true),
            vec![
                "NAMESPACE",
                "LAST SEEN",
                "TYPE",
                "REASON",
                "OBJECT",
                "MESSAGE"
            ]
        );
        assert_eq!(
            ResourceView::Nodes.headers(true),
            vec!["NAME", "STATUS", "ROLES", "VERSION", "AGE"]
        );
        assert_eq!(
            ResourceView::Namespaces.headers(true),
            vec!["NAME", "STATUS", "AGE"]
        );
        let pod = summary(
            "Pod",
            "web-1",
            Some("team-a"),
            "Running",
            Some("1/1"),
            Some(0),
            "1m",
            &[],
        );
        assert_eq!(
            row_cells(&pod, &ResourceView::Pods.headers(true)),
            vec!["web-1", "team-a", "1/1", "Running", "0", "1m"]
        );
    }

    #[test]
    fn cell_values_are_single_line_and_missing_fields_are_empty() {
        let event = summary(
            "Event",
            "e1",
            None,
            "Normal",
            None,
            None,
            "1s",
            &[("message", "line one\nline\ttwo")],
        );
        assert_eq!(cell_for(&event, "MESSAGE"), "line one line two");
        assert_eq!(cell_for(&event, "NAMESPACE"), "");
        assert_eq!(cell_for(&event, "UNKNOWN"), "");
        let bare = summary("Pod", "p", None, "", None, None, "", &[]);
        assert_eq!(cell_for(&bare, "READY"), "");
        assert_eq!(cell_for(&bare, "RESTARTS"), "");
    }

    #[test]
    fn scope_toggles_between_all_and_default() {
        assert_eq!(NamespaceScope::All.toggled(), NamespaceScope::Default);
        assert_eq!(NamespaceScope::Default.toggled(), NamespaceScope::All);
        assert_eq!(NamespaceScope::All.label("team"), "*");
        assert_eq!(NamespaceScope::Default.label("team"), "team");
    }

    #[test]
    fn scope_namespace_respects_view_scope_and_scope_toggle() {
        assert_eq!(
            scope_namespace(
                ResourceView::Pods.is_namespaced(),
                NamespaceScope::All,
                "team"
            ),
            None
        );
        assert_eq!(
            scope_namespace(
                ResourceView::Pods.is_namespaced(),
                NamespaceScope::Default,
                "team"
            ),
            Some("team")
        );
        assert_eq!(
            scope_namespace(
                ResourceView::Nodes.is_namespaced(),
                NamespaceScope::All,
                "team"
            ),
            None
        );
        assert_eq!(
            scope_namespace(
                ResourceView::Nodes.is_namespaced(),
                NamespaceScope::Default,
                "team"
            ),
            None
        );
        assert!(events_query(NamespaceScope::All).all_namespaces);
        assert!(!events_query(NamespaceScope::Default).all_namespaces);
        assert_eq!(events_query(NamespaceScope::All).namespace, None);
    }

    #[test]
    fn header_text_contains_identity_scope_version_and_read_only() {
        let identity = test_identity();
        let text = header_text(
            &identity,
            ResourceView::Pods,
            NamespaceScope::All,
            "default",
        );
        assert!(text.contains("ctx:dev-ctx"));
        assert!(text.contains("cluster:dev-cluster"));
        assert!(text.contains("ns:*"));
        assert!(text.contains("k8s:v1.34.0"));
        assert!(text.contains("[READ-ONLY]"));

        let scoped = header_text(
            &identity,
            ResourceView::Pods,
            NamespaceScope::Default,
            "team",
        );
        assert!(scoped.contains("ns:team"));

        let node = header_text(
            &identity,
            ResourceView::Nodes,
            NamespaceScope::All,
            "default",
        );
        assert!(node.contains("ns:-"));

        let mut no_version = test_identity();
        no_version.server_version = None;
        let unknown = header_text(
            &no_version,
            ResourceView::Pods,
            NamespaceScope::All,
            "default",
        );
        assert!(unknown.contains("k8s:-"));
    }

    #[test]
    fn scope_descriptions() {
        assert_eq!(
            scope_description(ResourceView::Pods, NamespaceScope::All, "team"),
            "all namespaces"
        );
        assert_eq!(
            scope_description(ResourceView::Pods, NamespaceScope::Default, "team"),
            "namespace team"
        );
        assert_eq!(
            scope_description(ResourceView::Nodes, NamespaceScope::All, "team"),
            "cluster-scoped"
        );
    }

    #[test]
    fn key_mapping_navigation_and_views() {
        assert_eq!(
            map_key(&key(KeyCode::Char('q')), false, VIEW_COUNT),
            Action::Quit
        );
        assert_eq!(map_key(&key(KeyCode::Esc), false, VIEW_COUNT), Action::Quit);
        assert_eq!(
            map_key(&key(KeyCode::Char('?')), false, VIEW_COUNT),
            Action::ToggleHelp
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('r')), false, VIEW_COUNT),
            Action::Refresh
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('a')), false, VIEW_COUNT),
            Action::ToggleScope
        );
        assert_eq!(
            map_key(&key(KeyCode::Tab), false, VIEW_COUNT),
            Action::NextView
        );
        assert_eq!(
            map_key(&key(KeyCode::Right), false, VIEW_COUNT),
            Action::NextView
        );
        assert_eq!(
            map_key(&key(KeyCode::BackTab), false, VIEW_COUNT),
            Action::PrevView
        );
        assert_eq!(
            map_key(&key(KeyCode::Left), false, VIEW_COUNT),
            Action::PrevView
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('j')), false, VIEW_COUNT),
            Action::SelectNext
        );
        assert_eq!(
            map_key(&key(KeyCode::Down), false, VIEW_COUNT),
            Action::SelectNext
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('k')), false, VIEW_COUNT),
            Action::SelectPrev
        );
        assert_eq!(
            map_key(&key(KeyCode::Up), false, VIEW_COUNT),
            Action::SelectPrev
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('g')), false, VIEW_COUNT),
            Action::SelectFirst
        );
        assert_eq!(
            map_key(&key(KeyCode::Home), false, VIEW_COUNT),
            Action::SelectFirst
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('G')), false, VIEW_COUNT),
            Action::SelectLast
        );
        assert_eq!(
            map_key(&key(KeyCode::End), false, VIEW_COUNT),
            Action::SelectLast
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('0')), false, VIEW_COUNT),
            Action::None
        );

        for digit in 1..=9usize {
            let code = KeyCode::Char(char::from_digit(digit as u32, 10).unwrap_or('1'));
            assert_eq!(
                map_key(&key(code), false, VIEW_COUNT),
                Action::SelectView(digit - 1)
            );
        }
        assert_eq!(map_key(&key(KeyCode::Char('5')), false, 4), Action::None);
    }

    #[test]
    fn key_mapping_help_overlay_and_ctrl_c() {
        assert_eq!(
            map_key(&key(KeyCode::Esc), true, VIEW_COUNT),
            Action::CloseHelp
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('?')), true, VIEW_COUNT),
            Action::CloseHelp
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('q')), true, VIEW_COUNT),
            Action::Quit
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('r')), true, VIEW_COUNT),
            Action::None
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('j')), true, VIEW_COUNT),
            Action::None
        );
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(map_key(&ctrl_c, false, VIEW_COUNT), Action::Quit);
        assert_eq!(map_key(&ctrl_c, true, VIEW_COUNT), Action::Quit);
    }

    #[test]
    fn selection_helpers_handle_empty_and_clamp_ends() {
        assert_eq!(next_selection(0, 0), 0);
        assert_eq!(prev_selection(0, 0), 0);
        assert_eq!(last_selection(0), 0);
        assert_eq!(next_selection(0, 3), 1);
        assert_eq!(next_selection(2, 3), 2);
        assert_eq!(prev_selection(0, 3), 0);
        assert_eq!(prev_selection(2, 3), 1);
        assert_eq!(prev_selection(99, 3), 1);
        assert_eq!(last_selection(3), 2);
        assert_eq!(clamp_selection(9, 3), 2);
        assert_eq!(clamp_selection(9, 0), 0);
    }

    #[test]
    fn view_navigation_wraps() {
        assert_eq!(next_view_index(0, VIEW_COUNT), 1);
        assert_eq!(next_view_index(VIEW_COUNT - 1, VIEW_COUNT), 0);
        assert_eq!(prev_view_index(0, VIEW_COUNT), VIEW_COUNT - 1);
        assert_eq!(prev_view_index(1, VIEW_COUNT), 0);
        assert_eq!(next_view_index(0, 0), 0);
        assert_eq!(prev_view_index(0, 0), 0);
    }

    #[test]
    fn handle_key_switches_views_scope_and_help() {
        let mut app = App::new(test_identity(), "default".to_string(), true);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('?'))),
            KeyResult::Redraw
        );
        assert!(app.help_visible);
        assert_eq!(handle_key(&mut app, &key(KeyCode::Esc)), KeyResult::Redraw);
        assert!(!app.help_visible);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('q'))),
            KeyResult::Quit
        );

        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('2'))),
            KeyResult::Reload {
                reset_selection: true
            }
        );
        assert_eq!(app.current_view(), ResourceView::Deployments);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('2'))),
            KeyResult::Noop
        );

        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('a'))),
            KeyResult::Reload {
                reset_selection: true
            }
        );
        assert_eq!(app.scope, NamespaceScope::Default);
        assert!(!app.show_namespace());

        app.selected_view = 6;
        assert_eq!(app.current_view(), ResourceView::Nodes);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('a'))),
            KeyResult::Redraw
        );
        assert_eq!(app.scope, NamespaceScope::All);
        assert!(app.status.contains("cluster-scoped"));
    }

    #[test]
    fn detail_lines_include_summary_columns_and_labels() {
        let row = RowData {
            summary: ResourceSummary {
                api_version: "v1".to_string(),
                kind: "Pod".to_string(),
                name: "web-1".to_string(),
                namespace: Some("default".to_string()),
                uid: Some("uid-1".to_string()),
                status: "Running".to_string(),
                ready: Some("1/1".to_string()),
                restarts: Some(0),
                created_at: Some("2026-12-20T00:00:00Z".to_string()),
                age: "5m".to_string(),
                columns: [("node".to_string(), "worker-1".to_string())]
                    .into_iter()
                    .collect(),
            },
            labels: vec![("app".to_string(), "web".to_string())],
        };
        let lines = detail_lines(&row);
        let joined = lines.join("\n");
        assert!(joined.contains("kind: Pod"));
        assert!(joined.contains("name: web-1"));
        assert!(joined.contains("namespace: default"));
        assert!(joined.contains("status: Running"));
        assert!(joined.contains("ready: 1/1"));
        assert!(joined.contains("restarts: 0"));
        assert!(joined.contains("age: 5m"));
        assert!(joined.contains("uid: uid-1"));
        assert!(joined.contains("  node: worker-1"));
        assert!(joined.contains("  app=web"));

        let empty = RowData {
            summary: ResourceSummary {
                api_version: String::new(),
                kind: String::new(),
                name: String::new(),
                namespace: None,
                uid: None,
                status: String::new(),
                ready: None,
                restarts: None,
                created_at: None,
                age: String::new(),
                columns: Default::default(),
            },
            labels: Vec::new(),
        };
        let lines = detail_lines(&empty);
        assert!(lines.contains(&"kind: -".to_string()));
        assert!(lines.contains(&"name: -".to_string()));
        assert!(lines.contains(&"status: -".to_string()));
        assert!(lines.iter().all(|line| !line.starts_with("namespace:")));
    }

    #[test]
    fn extract_labels_is_sorted_and_tolerates_missing_fields() {
        let value = serde_json::json!({
            "metadata": { "labels": { "z": "last", "a": "first" } }
        });
        assert_eq!(
            extract_labels(&value),
            vec![
                ("a".to_string(), "first".to_string()),
                ("z".to_string(), "last".to_string())
            ]
        );
        assert!(extract_labels(&serde_json::json!({})).is_empty());
        assert!(extract_labels(&serde_json::json!({"metadata": {"labels": null}})).is_empty());
    }

    #[test]
    fn with_type_meta_fills_missing_kind_and_api_version() {
        let filled = with_type_meta(serde_json::json!({"metadata": {"name": "x"}}), "Pod", "v1");
        assert_eq!(filled.get("kind").and_then(Value::as_str), Some("Pod"));
        assert_eq!(filled.get("apiVersion").and_then(Value::as_str), Some("v1"));
        let kept = with_type_meta(
            serde_json::json!({"kind": "Event", "apiVersion": "v1"}),
            "Pod",
            "v1",
        );
        assert_eq!(kept.get("kind").and_then(Value::as_str), Some("Event"));
    }

    #[test]
    fn popup_fits_tiny_and_normal_areas() {
        for width in 0..=4u16 {
            for height in 0..=4u16 {
                let area = Rect::new(0, 0, width, height);
                let popup = popup_rect(area, 68, 20);
                assert!(popup.width <= width);
                assert!(popup.height <= height);
                assert_eq!(popup.x, 0);
                assert_eq!(popup.y, 0);
            }
        }
        let popup = popup_rect(Rect::new(0, 0, 100, 40), 68, 20);
        assert_eq!(popup, Rect::new(16, 10, 68, 20));
        let popup = popup_rect(Rect::new(3, 4, 10, 5), 68, 20);
        assert_eq!(popup, Rect::new(3, 4, 10, 5));
    }

    fn assert_inside(outer: Rect, inner: Rect) {
        assert!(inner.x >= outer.x);
        assert!(inner.y >= outer.y);
        assert!(
            u32::from(inner.x) + u32::from(inner.width)
                <= u32::from(outer.x) + u32::from(outer.width)
        );
        assert!(
            u32::from(inner.y) + u32::from(inner.height)
                <= u32::from(outer.y) + u32::from(outer.height)
        );
    }

    #[test]
    fn body_rects_stay_inside_tiny_to_wide_terminals() {
        let sizes = [
            (0u16, 0u16),
            (1, 1),
            (5, 3),
            (20, 5),
            (40, 10),
            (80, 24),
            (120, 40),
            (200, 60),
        ];
        for (width, height) in sizes {
            let area = Rect::new(0, 0, width, height);
            let (views, table, details) = body_rects(area);
            assert_inside(area, views);
            assert_inside(area, table);
            assert_inside(area, details);
        }
        let wide = body_rects(Rect::new(0, 0, 140, 30));
        assert!(wide.1.width > 0);
        assert!(wide.2.width > 0);
        let narrow = body_rects(Rect::new(0, 0, 80, 24));
        assert!(narrow.1.height > 0);
        assert!(narrow.2.height > 0);
        let short = body_rects(Rect::new(0, 0, 80, 5));
        assert!(short.1.height > 0);
        assert_eq!(short.2.height, 0);
    }

    #[test]
    fn draw_ui_renders_without_panicking_across_sizes_and_views() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let rows = vec![
            RowData {
                summary: summary(
                    "Pod",
                    "web-1",
                    Some("default"),
                    "Running",
                    Some("1/1"),
                    Some(2),
                    "5m",
                    &[("node", "worker-1"), ("pod_ip", "10.0.0.5")],
                ),
                labels: vec![("app".to_string(), "web".to_string())],
            },
            RowData {
                summary: summary(
                    "Pod",
                    "web-2",
                    Some("team-a"),
                    "Pending",
                    Some("0/1"),
                    Some(0),
                    "10s",
                    &[("message", "still scheduling\nwaiting for node")],
                ),
                labels: Vec::new(),
            },
        ];
        let sizes = [(1u16, 1u16), (10, 5), (40, 12), (80, 24), (140, 40)];
        for (width, height) in sizes {
            let mut terminal = match Terminal::new(TestBackend::new(width, height)) {
                Ok(terminal) => terminal,
                Err(infallible) => match infallible {},
            };
            let mut app = App::new(test_identity(), "default".to_string(), true);
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());

            app.rows = rows.clone();
            app.loading = false;
            app.selected_row = 1;
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());

            app.help_visible = true;
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());
            app.help_visible = false;

            for index in 0..VIEW_COUNT {
                app.selected_view = index;
                assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());
            }
        }
    }

    #[test]
    fn key_mapping_respects_read_only_and_write_modes() {
        for code in [
            KeyCode::Char('d'),
            KeyCode::Delete,
            KeyCode::Char('s'),
            KeyCode::Char('c'),
            KeyCode::Char('x'),
            KeyCode::Char('E'),
        ] {
            assert_eq!(
                map_key_mode(&key(code), false, VIEW_COUNT, true),
                Action::WriteBlocked
            );
        }
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('r')), false, VIEW_COUNT, true),
            Action::Refresh
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('R')), false, VIEW_COUNT, true),
            Action::None
        );

        assert_eq!(
            map_key_mode(&key(KeyCode::Char('d')), false, VIEW_COUNT, false),
            Action::DeleteSelected
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Delete), false, VIEW_COUNT, false),
            Action::DeleteSelected
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('s')), false, VIEW_COUNT, false),
            Action::ScaleSelected
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('r')), false, VIEW_COUNT, false),
            Action::RestartSelected
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('c')), false, VIEW_COUNT, false),
            Action::CordonSelected
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('x')), false, VIEW_COUNT, false),
            Action::DrainSelected
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('E')), false, VIEW_COUNT, false),
            Action::DebugSelected
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('R')), false, VIEW_COUNT, false),
            Action::Refresh
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('q')), false, VIEW_COUNT, false),
            Action::Quit
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Tab), false, VIEW_COUNT, false),
            Action::NextView
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Char('d')), true, VIEW_COUNT, false),
            Action::None
        );
        assert_eq!(
            map_key_mode(&key(KeyCode::Esc), true, VIEW_COUNT, false),
            Action::CloseHelp
        );

        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(map_key_mode(&ctrl_c, false, VIEW_COUNT, true), Action::Quit);
        assert_eq!(
            map_key_mode(&ctrl_c, false, VIEW_COUNT, false),
            Action::Quit
        );
        assert_eq!(
            map_key(&key(KeyCode::Char('r')), false, VIEW_COUNT),
            Action::Refresh
        );
    }

    #[test]
    fn read_only_write_keys_show_status_message_without_plan() {
        let mut app = write_app_for(
            ResourceView::Deployments,
            vec![row(summary(
                "Deployment",
                "web",
                Some("default"),
                "Available",
                Some("1/1"),
                None,
                "1m",
                &[],
            ))],
        );
        app.read_only = true;
        for code in [
            KeyCode::Char('d'),
            KeyCode::Delete,
            KeyCode::Char('s'),
            KeyCode::Char('c'),
            KeyCode::Char('x'),
            KeyCode::Char('E'),
        ] {
            app.status.clear();
            assert_eq!(handle_key(&mut app, &key(code)), KeyResult::Redraw);
            assert_eq!(app.status, "TUI is in read-only mode");
            assert_eq!(app.status_kind, StatusKind::Error);
            assert!(matches!(app.modal, Modal::None));
        }
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('r'))),
            KeyResult::Reload {
                reset_selection: false
            }
        );
    }

    #[test]
    fn write_requests_are_built_for_selected_resources() {
        let deployment = row(summary(
            "Deployment",
            "web",
            Some("default"),
            "Available",
            Some("1/1"),
            None,
            "1m",
            &[],
        ));
        let app = write_app_for(ResourceView::Deployments, vec![deployment]);

        match request_for_action(&app, Action::DeleteSelected).expect("delete request") {
            ChangeRequest::Delete {
                kind,
                name,
                namespace,
                force,
                grace_period_seconds,
                propagation_policy,
            } => {
                assert_eq!(kind, "Deployment");
                assert_eq!(name, "web");
                assert_eq!(namespace.as_deref(), Some("default"));
                assert!(!force);
                assert_eq!(grace_period_seconds, None);
                assert_eq!(propagation_policy, None);
            }
            other => panic!("unexpected delete request: {other:?}"),
        }
        match request_for_action(&app, Action::RestartSelected).expect("restart request") {
            ChangeRequest::Restart {
                kind,
                name,
                namespace,
            } => {
                assert_eq!(kind, "Deployment");
                assert_eq!(name, "web");
                assert_eq!(namespace.as_deref(), Some("default"));
            }
            other => panic!("unexpected restart request: {other:?}"),
        }

        let target = selected_target(&app).expect("target");
        match scale_request(&target, 3).expect("scale request") {
            ChangeRequest::Scale {
                kind,
                name,
                namespace,
                replicas,
            } => {
                assert_eq!(kind, "Deployment");
                assert_eq!(name, "web");
                assert_eq!(namespace.as_deref(), Some("default"));
                assert_eq!(replicas, 3);
            }
            other => panic!("unexpected scale request: {other:?}"),
        }
        assert!(scale_request(&target, -1).is_err());
        assert_eq!(
            request_for_action(&app, Action::DebugSelected).expect_err("debug unsupported"),
            "debug is not supported for Deployment"
        );
        assert_eq!(
            request_for_action(&app, Action::CordonSelected).expect_err("cordon unsupported"),
            "cordon/uncordon is not supported for Deployment"
        );
        assert_eq!(
            request_for_action(&app, Action::DrainSelected).expect_err("drain unsupported"),
            "drain is not supported for Deployment"
        );

        let pod = row(summary(
            "Pod",
            "web-1",
            Some("default"),
            "Running",
            Some("1/1"),
            Some(0),
            "5m",
            &[],
        ));
        let pod_app = write_app_for(ResourceView::Pods, vec![pod]);
        match request_for_action(&pod_app, Action::DebugSelected).expect("debug request") {
            ChangeRequest::Debug {
                pod,
                namespace,
                container_name,
                image,
                container,
                target,
                command,
            } => {
                assert_eq!(pod, "web-1");
                assert_eq!(namespace.as_deref(), Some("default"));
                assert_eq!(container_name, None);
                assert_eq!(image.as_deref(), Some("busybox:1.36"));
                assert_eq!(container, None);
                assert_eq!(target, None);
                assert_eq!(command, None);
            }
            other => panic!("unexpected debug request: {other:?}"),
        }
        assert!(request_for_action(&pod_app, Action::RestartSelected).is_err());
        assert!(request_for_action(&pod_app, Action::ScaleSelected).is_err());
        assert!(request_for_action(&pod_app, Action::CordonSelected).is_err());
        assert!(request_for_action(&pod_app, Action::DrainSelected).is_err());

        let cordoned_node = row(summary(
            "Node",
            "worker-1",
            None,
            "Ready",
            None,
            None,
            "10d",
            &[("unschedulable", "true")],
        ));
        let cordoned_app = write_app_for(ResourceView::Nodes, vec![cordoned_node]);
        match request_for_action(&cordoned_app, Action::CordonSelected).expect("uncordon request") {
            ChangeRequest::Cordon {
                node,
                unschedulable,
            } => {
                assert_eq!(node, "worker-1");
                assert!(!unschedulable);
            }
            other => panic!("unexpected cordon request: {other:?}"),
        }

        let uncordoned_app = write_app_for(
            ResourceView::Nodes,
            vec![row(summary(
                "Node",
                "worker-2",
                None,
                "Ready",
                None,
                None,
                "10d",
                &[("unschedulable", "false")],
            ))],
        );
        match request_for_action(&uncordoned_app, Action::CordonSelected).expect("cordon request") {
            ChangeRequest::Cordon {
                node,
                unschedulable,
            } => {
                assert_eq!(node, "worker-2");
                assert!(unschedulable);
            }
            other => panic!("unexpected cordon request: {other:?}"),
        }

        let status_cordoned_app = write_app_for(
            ResourceView::Nodes,
            vec![row(summary(
                "Node",
                "worker-3",
                None,
                "Ready,SchedulingDisabled",
                None,
                None,
                "10d",
                &[],
            ))],
        );
        match request_for_action(&status_cordoned_app, Action::CordonSelected)
            .expect("uncordon request")
        {
            ChangeRequest::Cordon { unschedulable, .. } => assert!(!unschedulable),
            other => panic!("unexpected cordon request: {other:?}"),
        }
        match request_for_action(&cordoned_app, Action::DrainSelected).expect("drain request") {
            ChangeRequest::Drain {
                node,
                ignore_daemonsets,
                delete_emptydir_data,
                force,
                timeout_seconds,
            } => {
                assert_eq!(node, "worker-1");
                assert!(ignore_daemonsets);
                assert!(delete_emptydir_data);
                assert!(!force);
                assert_eq!(timeout_seconds, Some(120));
            }
            other => panic!("unexpected drain request: {other:?}"),
        }

        let event_app = write_app_for(
            ResourceView::Events,
            vec![row(summary(
                "Event",
                "web-1.abc",
                Some("default"),
                "Warning",
                None,
                None,
                "1m",
                &[],
            ))],
        );
        assert_eq!(
            request_for_action(&event_app, Action::DeleteSelected).expect_err("delete unsupported"),
            "delete is not supported for Event"
        );
    }

    #[test]
    fn handle_key_dispatches_write_actions_and_blocks_unsupported_kinds() {
        let deployment = row(summary(
            "Deployment",
            "web",
            Some("default"),
            "Available",
            Some("1/1"),
            None,
            "1m",
            &[],
        ));
        let mut app = write_app_for(ResourceView::Deployments, vec![deployment]);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('r'))),
            KeyResult::PlanRequest(Box::new(ChangeRequest::Restart {
                kind: "Deployment".to_string(),
                name: "web".to_string(),
                namespace: Some("default".to_string()),
            }))
        );
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('R'))),
            KeyResult::Reload {
                reset_selection: false
            }
        );
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('d'))),
            KeyResult::PlanRequest(Box::new(ChangeRequest::Delete {
                kind: "Deployment".to_string(),
                name: "web".to_string(),
                namespace: Some("default".to_string()),
                force: false,
                grace_period_seconds: None,
                propagation_policy: None,
            }))
        );

        let pod = row(summary(
            "Pod",
            "web-1",
            Some("default"),
            "Running",
            Some("1/1"),
            Some(0),
            "5m",
            &[],
        ));
        let mut pod_app = write_app_for(ResourceView::Pods, vec![pod]);
        assert_eq!(
            handle_key(&mut pod_app, &key(KeyCode::Char('r'))),
            KeyResult::Redraw
        );
        assert_eq!(pod_app.status, "rollout restart is not supported for Pod");
        assert_eq!(pod_app.status_kind, StatusKind::Error);
        assert!(matches!(pod_app.modal, Modal::None));
        assert_eq!(
            handle_key(&mut pod_app, &key(KeyCode::Char('s'))),
            KeyResult::Redraw
        );
        assert_eq!(pod_app.status, "scale is not supported for Pod");
        assert_eq!(pod_app.status_kind, StatusKind::Error);
        assert!(matches!(pod_app.modal, Modal::None));
        assert_eq!(
            handle_key(&mut pod_app, &key(KeyCode::Char('c'))),
            KeyResult::Redraw
        );
        assert_eq!(pod_app.status, "cordon/uncordon is not supported for Pod");
        assert_eq!(
            handle_key(&mut pod_app, &key(KeyCode::Char('x'))),
            KeyResult::Redraw
        );
        assert_eq!(pod_app.status, "drain is not supported for Pod");
        assert_eq!(
            handle_key(&mut pod_app, &key(KeyCode::Char('E'))),
            KeyResult::PlanRequest(Box::new(ChangeRequest::Debug {
                pod: "web-1".to_string(),
                namespace: Some("default".to_string()),
                container_name: None,
                image: Some("busybox:1.36".to_string()),
                container: None,
                target: None,
                command: None,
            }))
        );

        let mut empty_app = write_app_for(ResourceView::Deployments, Vec::new());
        assert_eq!(
            handle_key(&mut empty_app, &key(KeyCode::Char('d'))),
            KeyResult::Redraw
        );
        assert_eq!(empty_app.status, "no resource selected");
        assert_eq!(empty_app.status_kind, StatusKind::Error);
        assert!(matches!(empty_app.modal, Modal::None));
        assert_eq!(
            handle_key(&mut empty_app, &key(KeyCode::Char('s'))),
            KeyResult::Redraw
        );
        assert_eq!(empty_app.status, "no resource selected");
        assert!(matches!(empty_app.modal, Modal::None));
    }

    #[test]
    fn scale_input_validation_rejects_invalid_values() {
        assert!(validate_scale_input("").is_err());
        assert!(validate_scale_input("-1").is_err());
        assert!(validate_scale_input("1.5").is_err());
        assert!(validate_scale_input("abc").is_err());
        assert!(validate_scale_input("+2").is_err());
        assert!(validate_scale_input("2147483648").is_err());
        assert_eq!(validate_scale_input("0"), Ok(0));
        assert_eq!(validate_scale_input("42"), Ok(42));
        assert_eq!(validate_scale_input(" 7 "), Ok(7));
    }

    #[test]
    fn scale_modal_editing_submits_plan_request_and_cancels() {
        let deployment = row(summary(
            "Deployment",
            "web",
            Some("default"),
            "Available",
            Some("1/1"),
            None,
            "1m",
            &[],
        ));
        let mut app = write_app_for(ResourceView::Deployments, vec![deployment]);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('s'))),
            KeyResult::Redraw
        );
        match &app.modal {
            Modal::ScaleInput {
                target,
                input,
                error,
            } => {
                assert_eq!(target.kind, "Deployment");
                assert_eq!(target.name, "web");
                assert_eq!(target.namespace.as_deref(), Some("default"));
                assert!(input.is_empty());
                assert_eq!(error, &None);
            }
            _ => panic!("scale modal should be open"),
        }
        assert_eq!(handle_key(&mut app, &key(KeyCode::Tab)), KeyResult::Noop);
        assert_eq!(app.selected_view, 1);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Enter)),
            KeyResult::Redraw
        );
        match &app.modal {
            Modal::ScaleInput {
                input,
                error: Some(message),
                ..
            } => {
                assert!(input.is_empty());
                assert!(message.contains("non-negative"));
            }
            _ => panic!("scale modal should show validation error"),
        }
        for ch in ['a', '1', '2'] {
            let expected = if ch == 'a' {
                KeyResult::Noop
            } else {
                KeyResult::Redraw
            };
            assert_eq!(handle_key(&mut app, &key(KeyCode::Char(ch))), expected);
        }
        match &app.modal {
            Modal::ScaleInput { input, error, .. } => {
                assert_eq!(input, "12");
                assert_eq!(error, &None);
            }
            _ => panic!("scale modal should remain open"),
        }
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Backspace)),
            KeyResult::Redraw
        );
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('0'))),
            KeyResult::Redraw
        );
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Enter)),
            KeyResult::PlanRequest(Box::new(ChangeRequest::Scale {
                kind: "Deployment".to_string(),
                name: "web".to_string(),
                namespace: Some("default".to_string()),
                replicas: 10,
            }))
        );
        assert!(matches!(app.modal, Modal::None));

        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('s'))),
            KeyResult::Redraw
        );
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('5'))),
            KeyResult::Redraw
        );
        assert_eq!(handle_key(&mut app, &key(KeyCode::Esc)), KeyResult::Redraw);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.status, "Scale canceled");
        assert_eq!(app.status_kind, StatusKind::Info);
    }

    #[test]
    fn scale_input_limits_digit_count() {
        let deployment = row(summary(
            "Deployment",
            "web",
            Some("default"),
            "Available",
            Some("1/1"),
            None,
            "1m",
            &[],
        ));
        let mut app = write_app_for(ResourceView::Deployments, vec![deployment]);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('s'))),
            KeyResult::Redraw
        );
        for _ in 0..MAX_SCALE_INPUT_DIGITS {
            assert_eq!(
                handle_key(&mut app, &key(KeyCode::Char('9'))),
                KeyResult::Redraw
            );
        }
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('9'))),
            KeyResult::Noop
        );
        match &app.modal {
            Modal::ScaleInput { input, .. } => {
                assert_eq!(input.len(), MAX_SCALE_INPUT_DIGITS);
            }
            _ => panic!("scale modal should remain open"),
        }
    }

    #[test]
    fn confirmation_modal_scrolls_cancels_and_approves() {
        let deployment = row(summary(
            "Deployment",
            "web",
            Some("default"),
            "Available",
            Some("1/1"),
            None,
            "1m",
            &[],
        ));
        let mut app = write_app_for(ResourceView::Deployments, vec![deployment]);
        let plan = test_plan();
        let total_lines = confirmation_display_lines(&plan).len();
        assert!(total_lines > MODAL_SCROLL_PAGE);
        app.modal = Modal::ConfirmPlan {
            plan: Box::new(plan),
            scroll: 0,
        };

        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('2'))),
            KeyResult::Noop
        );
        assert_eq!(app.selected_view, 1);
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('q'))),
            KeyResult::Noop
        );
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('d'))),
            KeyResult::Noop
        );
        assert!(matches!(app.modal, Modal::ConfirmPlan { .. }));

        assert_eq!(handle_key(&mut app, &key(KeyCode::Down)), KeyResult::Redraw);
        match &app.modal {
            Modal::ConfirmPlan { scroll, .. } => assert_eq!(*scroll, 1),
            _ => panic!("confirm modal should stay open"),
        }
        assert_eq!(handle_key(&mut app, &key(KeyCode::Up)), KeyResult::Redraw);
        match &app.modal {
            Modal::ConfirmPlan { scroll, .. } => assert_eq!(*scroll, 0),
            _ => panic!("confirm modal should stay open"),
        }
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::PageDown)),
            KeyResult::Redraw
        );
        match &app.modal {
            Modal::ConfirmPlan { scroll, .. } => {
                assert_eq!(*scroll, MODAL_SCROLL_PAGE.min(total_lines - 1));
            }
            _ => panic!("confirm modal should stay open"),
        }
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::PageUp)),
            KeyResult::Redraw
        );
        assert_eq!(handle_key(&mut app, &key(KeyCode::End)), KeyResult::Redraw);
        match &app.modal {
            Modal::ConfirmPlan { scroll, .. } => assert_eq!(*scroll, total_lines - 1),
            _ => panic!("confirm modal should stay open"),
        }
        assert_eq!(handle_key(&mut app, &key(KeyCode::Home)), KeyResult::Redraw);

        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(handle_key(&mut app, &ctrl_c), KeyResult::Quit);

        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Esc)),
            KeyResult::DenyPlan {
                plan_id: "plan_test".to_string()
            }
        );
        assert!(matches!(app.modal, Modal::None));

        app.modal = Modal::ConfirmPlan {
            plan: Box::new(test_plan()),
            scroll: 0,
        };
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('n'))),
            KeyResult::DenyPlan {
                plan_id: "plan_test".to_string()
            }
        );
        assert!(matches!(app.modal, Modal::None));

        app.modal = Modal::ConfirmPlan {
            plan: Box::new(test_plan()),
            scroll: 0,
        };
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('y'))),
            KeyResult::ApprovePlan {
                plan_id: "plan_test".to_string()
            }
        );
        assert!(matches!(app.modal, Modal::None));

        app.modal = Modal::ConfirmPlan {
            plan: Box::new(test_plan()),
            scroll: 0,
        };
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Enter)),
            KeyResult::ApprovePlan {
                plan_id: "plan_test".to_string()
            }
        );
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn result_modal_blocks_navigation_and_dismisses() {
        let deployment = row(summary(
            "Deployment",
            "web",
            Some("default"),
            "Available",
            Some("1/1"),
            None,
            "1m",
            &[],
        ));
        let mut app = write_app_for(ResourceView::Deployments, vec![deployment]);
        app.modal = Modal::Result {
            title: "Plan executed".to_string(),
            lines: (0..25).map(|index| format!("line {index}")).collect(),
            scroll: 0,
            is_error: false,
        };
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('2'))),
            KeyResult::Noop
        );
        assert_eq!(app.selected_view, 1);
        assert_eq!(handle_key(&mut app, &key(KeyCode::Down)), KeyResult::Redraw);
        match &app.modal {
            Modal::Result { scroll, .. } => assert_eq!(*scroll, 1),
            _ => panic!("result modal should stay open"),
        }
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Enter)),
            KeyResult::Redraw
        );
        assert!(matches!(app.modal, Modal::None));

        app.modal = Modal::Result {
            title: "Action failed".to_string(),
            lines: vec!["conflict: precondition failed".to_string()],
            scroll: 0,
            is_error: true,
        };
        assert_eq!(handle_key(&mut app, &key(KeyCode::Esc)), KeyResult::Redraw);
        assert!(matches!(app.modal, Modal::None));

        app.modal = Modal::Result {
            title: "Plan executed".to_string(),
            lines: vec!["done".to_string()],
            scroll: 0,
            is_error: false,
        };
        assert_eq!(
            handle_key(&mut app, &key(KeyCode::Char('q'))),
            KeyResult::Redraw
        );
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn diff_truncation_wrapping_and_scroll_helpers() {
        let (lines, omitted) = truncate_diff_lines("a\nb\nc", 2);
        assert_eq!(lines, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(omitted, 1);
        let (lines, omitted) = truncate_diff_lines("a\nb", 5);
        assert_eq!(lines, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(omitted, 0);
        let (lines, omitted) = truncate_diff_lines("a\nb", 0);
        assert!(lines.is_empty());
        assert_eq!(omitted, 2);
        let (lines, omitted) = truncate_diff_lines("", 10);
        assert!(lines.is_empty());
        assert_eq!(omitted, 0);

        assert_eq!(
            wrap_modal_line("abcdef", 4),
            vec!["abcd".to_string(), "ef".to_string()]
        );
        assert_eq!(wrap_modal_line("", 4), vec![String::new()]);
        assert!(wrap_modal_line("abc", 0).is_empty());
        assert_eq!(
            wrap_modal_lines(&["ab".to_string(), "cdef".to_string()], 3),
            vec!["ab".to_string(), "cde".to_string(), "f".to_string()]
        );
        assert_eq!(truncate_to_width("abcdef", 3), "abc");
        assert_eq!(truncate_to_width("abc", 0), "");

        assert_eq!(clamp_scroll(0, 20, 5), 0);
        assert_eq!(clamp_scroll(10, 20, 5), 10);
        assert_eq!(clamp_scroll(99, 20, 5), 15);
        assert_eq!(clamp_scroll(5, 3, 5), 0);
        assert_eq!(clamp_scroll(5, 3, 0), 0);

        assert_eq!(scroll_modal(0, KeyCode::Down, 20), 1);
        assert_eq!(scroll_modal(0, KeyCode::Up, 20), 0);
        assert_eq!(scroll_modal(0, KeyCode::PageDown, 20), MODAL_SCROLL_PAGE);
        assert_eq!(scroll_modal(15, KeyCode::PageDown, 20), 19);
        assert_eq!(scroll_modal(15, KeyCode::PageUp, 20), 5);
        assert_eq!(scroll_modal(0, KeyCode::End, 20), 19);
        assert_eq!(scroll_modal(19, KeyCode::Home, 20), 0);
        assert_eq!(scroll_modal(4, KeyCode::Char('x'), 20), 4);
        assert_eq!(scroll_modal(4, KeyCode::Down, 0), 0);

        let source = vec![
            "zero".to_string(),
            "one".to_string(),
            "two".to_string(),
            "three".to_string(),
        ];
        assert_eq!(
            modal_window(&source, 1, 2, 10),
            vec!["one".to_string(), "two".to_string()]
        );
        assert_eq!(
            modal_window(&source, 99, 2, 3),
            vec!["two".to_string(), "thr".to_string()]
        );
        assert!(modal_window(&source, 0, 2, 0).is_empty());
        assert!(modal_window(&source, 0, 0, 10).is_empty());
    }

    #[test]
    fn confirmation_lines_include_plan_metadata_and_truncated_diff() {
        let plan = test_plan();
        let joined = confirmation_lines(&plan).join("\n");
        assert!(joined.contains("Summary: scale Deployment/default/web replicas 1 -> 3"));
        assert!(joined.contains("Risk: medium"));
        assert!(joined.contains("Expires: 2026-12-20T00:05:00.000Z"));
        assert!(joined.contains("Deployment/default/web"));
        assert!(joined.contains("+line 0"));
        assert!(joined.contains("+line 29"));

        let mut huge = test_plan();
        huge.diff = (0..(MAX_DIFF_LINES + 5))
            .map(|index| format!("+line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let lines = confirmation_lines(&huge);
        assert!(
            lines
                .iter()
                .any(|line| line == "... (5 more diff lines truncated)")
        );
        assert!(!lines.iter().any(|line| line == "+line 400"));

        let mut empty = test_plan();
        empty.targets.clear();
        empty.diff.clear();
        let joined = confirmation_lines(&empty).join("\n");
        assert!(joined.contains("(none)"));
        assert!(joined.contains("(no diff)"));
    }

    #[test]
    fn row_data_captures_node_unschedulable_state() {
        let cordoned = serde_json::json!({
            "kind": "Node",
            "apiVersion": "v1",
            "metadata": { "name": "worker-1" },
            "spec": { "unschedulable": true }
        });
        let data = row_data_from_value(&cordoned, Utc::now());
        assert_eq!(data.summary.kind, "Node");
        assert_eq!(
            data.summary
                .columns
                .get("unschedulable")
                .map(String::as_str),
            Some("true")
        );
        assert!(node_is_cordoned(&data.summary));

        let uncordoned = serde_json::json!({
            "kind": "Node",
            "apiVersion": "v1",
            "metadata": { "name": "worker-2" }
        });
        let data = row_data_from_value(&uncordoned, Utc::now());
        assert!(!node_is_cordoned(&data.summary));
    }

    #[test]
    fn header_text_marks_write_mode() {
        let write = header_text_with_badge(
            &test_identity(),
            ResourceView::Pods,
            NamespaceScope::All,
            "default",
            false,
        );
        assert!(write.contains("[READ-WRITE]"));
        assert!(!write.contains("[READ-ONLY]"));
        let read_only = header_text(
            &test_identity(),
            ResourceView::Pods,
            NamespaceScope::All,
            "default",
        );
        assert!(read_only.contains("[READ-ONLY]"));
    }

    #[test]
    fn core_error_messages_distinguish_expired_and_conflict() {
        let expired = core_error_message(
            "Approve failed",
            &CoreError::Timeout("plan plan_test expired".to_string()),
        );
        assert!(expired.contains("Approve failed"));
        assert!(expired.contains("expired"));
        let conflict = core_error_message(
            "Execute failed",
            &CoreError::Conflict("resourceVersion changed".to_string()),
        );
        assert!(conflict.contains("Execute failed"));
        assert!(conflict.contains("conflict"));
        let approval = core_error_message(
            "Execute failed",
            &CoreError::Approval("plan is not approved".to_string()),
        );
        assert!(approval.contains("approval"));
        let line = core_error_message(
            "Plan failed",
            &CoreError::InvalidArgument("bad\ninput".to_string()),
        );
        assert!(!line.contains('\n'));
    }

    #[test]
    fn draw_ui_renders_write_modals_without_panicking_across_sizes() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let deployment = row(summary(
            "Deployment",
            "web",
            Some("default"),
            "Available",
            Some("1/1"),
            None,
            "1m",
            &[],
        ));
        let sizes = [(1u16, 1u16), (10, 5), (40, 12), (80, 24), (140, 40)];
        for (width, height) in sizes {
            let mut terminal = match Terminal::new(TestBackend::new(width, height)) {
                Ok(terminal) => terminal,
                Err(infallible) => match infallible {},
            };
            let mut app = write_app_for(ResourceView::Deployments, vec![deployment.clone()]);
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());

            app.modal = Modal::ConfirmPlan {
                plan: Box::new(test_plan()),
                scroll: 5,
            };
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());

            app.modal = Modal::ScaleInput {
                target: ResourceTarget {
                    kind: "Deployment".to_string(),
                    name: "a-very-long-deployment-name-that-might-overflow".to_string(),
                    namespace: Some("default".to_string()),
                },
                input: "12".to_string(),
                error: Some("replicas is too large".to_string()),
            };
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());

            app.modal = Modal::Result {
                title: "Plan executed".to_string(),
                lines: (0..30)
                    .map(|index| format!("+result line {index}"))
                    .collect(),
                scroll: 3,
                is_error: false,
            };
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());

            app.modal = Modal::Result {
                title: "Action failed".to_string(),
                lines: vec!["conflict: precondition failed".to_string()],
                scroll: 0,
                is_error: true,
            };
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());

            app.modal = Modal::None;
            app.help_visible = true;
            assert!(terminal.draw(|frame| draw_ui(frame, &app)).is_ok());
        }
    }
}
