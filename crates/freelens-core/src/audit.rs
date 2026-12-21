//! Append-only redacted JSONL audit log for plans, approvals and executions.

use std::fs;
use std::io::Write;

use chrono::Utc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::redact::redact_text;
use crate::state::{StatePaths, restrict_file};

/// One audit event. Never stores Secret values, tokens, kubeconfig contents,
/// raw exec argv/output or log lines.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AuditEvent {
    pub ts: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster_uid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_class: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl AuditEvent {
    #[must_use]
    pub fn new(event: &str) -> Self {
        Self {
            ts: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            event: event.to_string(),
            plan_id: None,
            approval_id: None,
            plan_hash: None,
            client: None,
            context: None,
            cluster_uid: None,
            principal: None,
            action: None,
            targets: Vec::new(),
            risk_class: None,
            dry_run: false,
            decision: None,
            decided_by: None,
            outcome: None,
            error_code: None,
            duration_ms: None,
            detail: None,
        }
    }

    pub fn redacted(mut self) -> Self {
        if let Some(detail) = &self.detail {
            self.detail = Some(redact_text(detail));
        }
        for target in &mut self.targets {
            *target = redact_text(target);
        }
        self
    }
}

/// Append an audit event to `$state/audit.jsonl` (0600, append-only).
pub fn append_audit(paths: &StatePaths, event: &AuditEvent) -> Result<()> {
    paths.ensure()?;
    let event = event.clone().redacted();
    let line = serde_json::to_string(&event)?;
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(paths.audit_file()).map_err(CoreError::Io)?;
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    restrict_file(&paths.audit_file());
    Ok(())
}

/// Read audit events, optionally only the last `limit`, preserving order.
pub fn read_audit(paths: &StatePaths, limit: Option<usize>) -> Result<Vec<AuditEvent>> {
    let path = paths.audit_file();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path)?;
    let mut events = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<AuditEvent>(line) {
            Ok(event) => events.push(event),
            Err(err) => {
                tracing::warn!(%err, "skipping malformed audit line");
            }
        }
    }
    if let Some(limit) = limit
        && events.len() > limit
    {
        events.drain(0..events.len() - limit);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_reads_redacted_events() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = StatePaths::new(dir.path());
        let mut event = AuditEvent::new("action_planned");
        event.plan_id = Some("plan_1".to_string());
        event.detail = Some("Authorization: Bearer secret-token-value".to_string());
        append_audit(&paths, &event).expect("append");
        append_audit(&paths, &AuditEvent::new("approval_decided")).expect("append");
        let events = read_audit(&paths, None).expect("read");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event, "action_planned");
        assert!(
            !events[0]
                .detail
                .as_deref()
                .unwrap_or("")
                .contains("secret-token-value")
        );
        let tail = read_audit(&paths, Some(1)).expect("read tail");
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].event, "approval_decided");
        assert!(!event.ts.is_empty());
        let _ = chrono::DateTime::parse_from_rfc3339(&event.ts).expect("rfc3339");
    }
}
