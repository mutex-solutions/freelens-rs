//! Safe change planning, approval storage, precondition checks and execution.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use either::Either;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{
    Api, DeleteParams, EvictParams, Patch, PatchParams, PostParams, Preconditions,
    PropagationPolicy,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::audit::{AuditEvent, append_audit};
use crate::catalog::{ResourceCatalog, ResourceDescriptor};
use crate::diff::{unified_diff, yaml_for_approval};
use crate::error::{CoreError, Result};
use crate::helm;
use crate::redact::redact_text;
use crate::resources::{ResourceQuery, api_for, get_resource, get_resource_opt, list_resources};
use crate::session::{ClusterIdentity, Session};
use crate::state::{StatePaths, write_private_file};

pub const DEFAULT_PLAN_TTL_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RiskClass {
    Low,
    Medium,
    High,
    Destructive,
}

impl RiskClass {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Destructive => "destructive",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    Approved,
    Denied,
    Executed,
    Failed,
    Expired,
    Conflict,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct TargetRef {
    pub api_version: String,
    pub kind: String,
    pub plural: String,
    pub namespace: Option<String>,
    pub name: String,
    pub uid: Option<String>,
    pub resource_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct Precondition {
    pub kind: String,
    pub plural: String,
    pub name: String,
    pub namespace: Option<String>,
    pub must_exist: bool,
    pub uid: Option<String>,
    pub resource_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PatchType {
    Merge,
    Strategic,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HelmOperation {
    Install,
    Upgrade,
    Rollback,
    Uninstall,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ChangeRequest {
    Apply {
        manifest: Value,
    },
    Delete {
        kind: String,
        name: String,
        namespace: Option<String>,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        grace_period_seconds: Option<u32>,
        #[serde(default)]
        propagation_policy: Option<String>,
    },
    Scale {
        kind: String,
        name: String,
        namespace: Option<String>,
        replicas: i32,
    },
    Restart {
        kind: String,
        name: String,
        namespace: Option<String>,
    },
    Patch {
        kind: String,
        name: String,
        namespace: Option<String>,
        patch: Value,
        patch_type: PatchType,
    },
    Cordon {
        node: String,
        unschedulable: bool,
    },
    Taint {
        node: String,
        key: String,
        value: Option<String>,
        effect: String,
    },
    Drain {
        node: String,
        #[serde(default)]
        ignore_daemonsets: bool,
        #[serde(default)]
        delete_emptydir_data: bool,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        timeout_seconds: Option<u64>,
    },
    Debug {
        pod: String,
        namespace: Option<String>,
        #[serde(default)]
        container_name: Option<String>,
        #[serde(default)]
        image: Option<String>,
        #[serde(default)]
        container: Option<String>,
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        command: Option<Vec<String>>,
    },
    Exec {
        pod: String,
        namespace: Option<String>,
        #[serde(default)]
        container: Option<String>,
        argv: Vec<String>,
        #[serde(default)]
        timeout_seconds: Option<u64>,
        #[serde(default)]
        max_output_bytes: Option<usize>,
    },
    Helm {
        operation: HelmOperation,
        release: String,
        namespace: Option<String>,
        #[serde(default)]
        chart: Option<String>,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        repo: Option<String>,
        #[serde(default)]
        values_yaml: Option<String>,
        #[serde(default)]
        values_files: Vec<String>,
        #[serde(default)]
        set_values: Vec<String>,
        #[serde(default)]
        revision: Option<i32>,
        #[serde(default)]
        wait: bool,
        #[serde(default)]
        create_namespace: bool,
        #[serde(default)]
        extra_args: Vec<String>,
    },
}

impl ChangeRequest {
    pub fn action_name(&self) -> &'static str {
        match self {
            Self::Apply { .. } => "apply",
            Self::Delete { .. } => "delete",
            Self::Scale { .. } => "scale",
            Self::Restart { .. } => "restart",
            Self::Patch { .. } => "patch",
            Self::Cordon { .. } => "cordon",
            Self::Taint { .. } => "taint",
            Self::Drain { .. } => "drain",
            Self::Debug { .. } => "debug",
            Self::Exec { .. } => "exec",
            Self::Helm { .. } => "helm",
        }
    }

    pub fn needs_approval(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActionPlan {
    pub plan_id: String,
    pub plan_hash: String,
    pub created_at: String,
    pub expires_at: String,
    pub requester: Option<String>,
    pub client: Option<String>,
    pub context: ClusterIdentity,
    pub request: ChangeRequest,
    pub targets: Vec<TargetRef>,
    pub preconditions: Vec<Precondition>,
    pub diff: String,
    pub risk: RiskClass,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<Value>,
    pub status: PlanStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PlanApproval {
    pub plan_id: String,
    pub approval_id: String,
    pub plan_hash: String,
    pub approved_at: String,
    pub approved_by: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActionExecution {
    pub plan_id: String,
    pub approval_id: String,
    pub outcome: String,
    pub result: Value,
    pub audit_event: AuditEvent,
}

#[derive(Serialize)]
struct PlanFingerprint<'a> {
    context: &'a ClusterIdentity,
    request: &'a ChangeRequest,
    targets: &'a [TargetRef],
    preconditions: &'a [Precondition],
    diff: &'a str,
    risk: &'a RiskClass,
    summary: &'a str,
    expires_at: &'a str,
}

fn compute_plan_hash(plan: &ActionPlan) -> Result<String> {
    let fingerprint = PlanFingerprint {
        context: &plan.context,
        request: &plan.request,
        targets: &plan.targets,
        preconditions: &plan.preconditions,
        diff: &plan.diff,
        risk: &plan.risk,
        summary: &plan.summary,
        expires_at: &plan.expires_at,
    };
    let bytes = serde_json::to_vec(&fingerprint)?;
    let digest = Sha256::digest(&bytes);
    Ok(hex::encode(digest))
}

fn validate_plan_id(plan_id: &str) -> Result<()> {
    if plan_id.is_empty()
        || plan_id.len() > 96
        || !plan_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(CoreError::InvalidArgument(format!(
            "invalid plan id {plan_id:?}"
        )));
    }
    Ok(())
}

pub fn load_plan(paths: &StatePaths, plan_id: &str) -> Result<ActionPlan> {
    validate_plan_id(plan_id)?;
    let path = paths.plan_file(plan_id);
    let text = std::fs::read_to_string(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CoreError::NotFound(format!("plan {plan_id}"))
        } else {
            CoreError::Io(err)
        }
    })?;
    let plan: ActionPlan = serde_json::from_str(&text)?;
    let expected = compute_plan_hash(&plan)?;
    if plan.plan_hash != expected {
        return Err(CoreError::Conflict(format!(
            "plan {plan_id} hash mismatch; plan file was modified"
        )));
    }
    Ok(plan)
}

pub fn save_plan(paths: &StatePaths, plan: &ActionPlan) -> Result<()> {
    paths.ensure()?;
    let bytes = serde_json::to_vec_pretty(plan)?;
    write_private_file(&paths.plan_file(&plan.plan_id), &bytes)
}

pub fn list_plans(paths: &StatePaths, limit: Option<usize>) -> Result<Vec<ActionPlan>> {
    let dir = paths.plans_dir();
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut plans = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(plan) = serde_json::from_str::<ActionPlan>(&text)
        {
            plans.push(plan);
        }
    }
    plans.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    if let Some(limit) = limit {
        plans.truncate(limit);
    }
    Ok(plans)
}

fn parse_rfc3339(value: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| CoreError::Other(format!("invalid timestamp {value:?}: {err}")))
}

pub fn plan_is_expired(plan: &ActionPlan) -> bool {
    parse_rfc3339(&plan.expires_at)
        .map(|expires| Utc::now() > expires)
        .unwrap_or(true)
}

fn now_string() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn descriptor_from_catalog(
    catalog: &ResourceCatalog,
    kind: &str,
    api_version: Option<&str>,
) -> Result<ResourceDescriptor> {
    if let Some(api_version) = api_version.filter(|v| !v.is_empty())
        && let Some(found) = catalog.resources.iter().find(|r| {
            r.kind.eq_ignore_ascii_case(kind) && r.api_version.eq_ignore_ascii_case(api_version)
        })
    {
        return Ok(found.clone());
    }
    let mut descriptor = catalog.resolve(kind)?;
    if let Some(api_version) = api_version.filter(|v| !v.is_empty())
        && !descriptor.api_version.eq_ignore_ascii_case(api_version)
    {
        let (group, version) = match api_version.split_once('/') {
            Some((group, version)) => (group.to_string(), version.to_string()),
            None => (String::new(), api_version.to_string()),
        };
        descriptor.group = group;
        descriptor.version = version;
        descriptor.api_version = api_version.to_string();
    }
    Ok(descriptor)
}

fn target_ref(
    descriptor: &ResourceDescriptor,
    namespace: Option<&str>,
    name: &str,
    value: Option<&Value>,
) -> TargetRef {
    TargetRef {
        api_version: descriptor.api_version.clone(),
        kind: descriptor.kind.clone(),
        plural: descriptor.plural.clone(),
        namespace: namespace.map(str::to_string),
        name: name.to_string(),
        uid: value
            .and_then(|v| v.get("metadata"))
            .and_then(|m| m.get("uid"))
            .and_then(Value::as_str)
            .map(str::to_string),
        resource_version: value
            .and_then(|v| v.get("metadata"))
            .and_then(|m| m.get("resourceVersion"))
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

fn precondition_for(
    descriptor: &ResourceDescriptor,
    namespace: Option<&str>,
    name: &str,
    value: Option<&Value>,
    must_exist: bool,
) -> Precondition {
    Precondition {
        kind: descriptor.kind.clone(),
        plural: descriptor.plural.clone(),
        name: name.to_string(),
        namespace: namespace.map(str::to_string),
        must_exist,
        uid: value
            .and_then(|v| v.get("metadata"))
            .and_then(|m| m.get("uid"))
            .and_then(Value::as_str)
            .map(str::to_string),
        resource_version: value
            .and_then(|v| v.get("metadata"))
            .and_then(|m| m.get("resourceVersion"))
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

fn manifest_str<'a>(manifest: &'a Value, field: &str) -> Option<&'a str> {
    manifest
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn metadata_name(manifest: &Value) -> Option<&str> {
    manifest
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn metadata_namespace(manifest: &Value) -> Option<&str> {
    manifest
        .get("metadata")
        .and_then(|m| m.get("namespace"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn merge_patch(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                if value.is_null() {
                    target_map.remove(key);
                } else {
                    let entry = target_map.entry(key.clone()).or_insert(Value::Null);
                    merge_patch(entry, value);
                }
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

fn parse_apply_manifest(
    catalog: &ResourceCatalog,
    session: &Session,
    manifest: &Value,
) -> Result<(Value, ResourceDescriptor, Option<String>, String)> {
    if !manifest.is_object() {
        return Err(CoreError::InvalidArgument(
            "manifest must be a YAML/JSON object".to_string(),
        ));
    }
    let kind = manifest_str(manifest, "kind")
        .ok_or_else(|| CoreError::InvalidArgument("manifest is missing kind".to_string()))?
        .to_string();
    let api_version = manifest_str(manifest, "apiVersion").map(str::to_string);
    let name = metadata_name(manifest)
        .ok_or_else(|| {
            CoreError::InvalidArgument("manifest metadata.name is required".to_string())
        })?
        .to_string();
    let descriptor = descriptor_from_catalog(catalog, &kind, api_version.as_deref())?;
    let namespace = if descriptor.namespaced {
        let ns = metadata_namespace(manifest)
            .map(str::to_string)
            .or_else(|| session.namespace_for(None, false))
            .unwrap_or_else(|| session.default_namespace().to_string());
        Some(ns)
    } else {
        None
    };
    let mut normalized = manifest.clone();
    if let Some(obj) = normalized.as_object_mut() {
        let metadata = obj
            .entry("metadata".to_string())
            .or_insert_with(|| Value::Object(Default::default()));
        if let Some(meta) = metadata.as_object_mut() {
            meta.insert("name".to_string(), Value::String(name.clone()));
            if let Some(namespace) = &namespace {
                meta.insert("namespace".to_string(), Value::String(namespace.clone()));
            }
        }
        obj.entry("apiVersion".to_string())
            .or_insert_with(|| Value::String(descriptor.api_version.clone()));
        obj.entry("kind".to_string())
            .or_insert_with(|| Value::String(descriptor.kind.clone()));
    }
    Ok((normalized, descriptor, namespace, name))
}

/// Parse a YAML/JSON stream that may contain multiple documents.
pub fn parse_manifests(text: &str) -> Result<Vec<Value>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed)?;
        return Ok(match value {
            Value::Array(items) => items,
            other => vec![other],
        });
    }
    let mut docs = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if line.trim() == "---" {
            if !current.trim().is_empty() {
                let value: Value = serde_yaml_ng::from_str(&current)?;
                docs.push(value);
            }
            current.clear();
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.trim().is_empty() {
        let value: Value = serde_yaml_ng::from_str(&current)?;
        docs.push(value);
    }
    Ok(docs)
}

fn qname(namespace: Option<&str>, name: &str) -> String {
    match namespace.filter(|ns| !ns.is_empty()) {
        Some(ns) => format!("{ns}/{name}"),
        None => name.to_string(),
    }
}

struct PlanAccumulator {
    targets: Vec<TargetRef>,
    preconditions: Vec<Precondition>,
    diff: String,
    risk: RiskClass,
    summary: String,
    dry_run: Option<Value>,
}

async fn acc_for_apply(
    session: &Session,
    catalog: &ResourceCatalog,
    manifest: Value,
    server_dry_run: bool,
) -> Result<(Value, PlanAccumulator)> {
    let (normalized, descriptor, namespace, name) =
        parse_apply_manifest(catalog, session, &manifest)?;
    let existing =
        get_resource_opt(session, &descriptor, &name, namespace.as_deref(), false).await?;
    let existing_value = match &existing {
        Some(object) => Some(serde_json::to_value(object)?),
        None => None,
    };
    let pre = precondition_for(
        &descriptor,
        namespace.as_deref(),
        &name,
        existing_value.as_ref(),
        existing_value.is_some(),
    );
    let target = target_ref(
        &descriptor,
        namespace.as_deref(),
        &name,
        existing_value.as_ref(),
    );
    let old_yaml = match &existing_value {
        Some(value) => yaml_for_approval(value)?,
        None => String::new(),
    };
    let new_yaml = yaml_for_approval(&normalized)?;
    let diff = unified_diff(Some(&old_yaml), &new_yaml);
    let mut dry_run = None;
    if server_dry_run {
        let api = api_for(session, &descriptor, namespace.as_deref());
        let result = api
            .patch(
                &name,
                &PatchParams::apply("freelens").dry_run(),
                &Patch::Apply(&normalized),
            )
            .await?;
        dry_run = Some(serde_json::to_value(result)?);
    }
    let is_node_debug = normalized
        .get("metadata")
        .and_then(|metadata| metadata.get("labels"))
        .and_then(|labels| labels.get("freelens.dev/node-debug"))
        .and_then(Value::as_str)
        == Some("true");
    let (risk, summary) = if is_node_debug {
        let node = normalized
            .pointer("/spec/nodeName")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        (
            RiskClass::High,
            format!(
                "create privileged node debug pod {} on node {node}",
                qname(namespace.as_deref(), &name)
            ),
        )
    } else {
        (
            RiskClass::Medium,
            format!(
                "apply {} {}",
                descriptor.kind,
                qname(namespace.as_deref(), &name)
            ),
        )
    };
    let acc = PlanAccumulator {
        targets: vec![target],
        preconditions: vec![pre],
        diff,
        risk,
        summary,
        dry_run,
    };
    Ok((normalized, acc))
}

async fn acc_for_target_change(
    session: &Session,
    catalog: &ResourceCatalog,
    kind: &str,
    name: &str,
    namespace: Option<&str>,
) -> Result<(
    ResourceDescriptor,
    Option<String>,
    Value,
    Value,
    Precondition,
    TargetRef,
)> {
    let descriptor = catalog.resolve(kind)?;
    let namespace = if descriptor.namespaced {
        session.namespace_for(namespace, false)
    } else {
        None
    };
    let object = get_resource(session, &descriptor, name, namespace.as_deref(), false).await?;
    let value = serde_json::to_value(&object)?;
    let pre = precondition_for(&descriptor, namespace.as_deref(), name, Some(&value), true);
    let target = target_ref(&descriptor, namespace.as_deref(), name, Some(&value));
    Ok((descriptor, namespace, value.clone(), value, pre, target))
}

fn apply_taint(node: &Value, key: &str, value: Option<&str>, effect: &str) -> Result<Value> {
    validate_taint(key, effect)?;
    let mut planned = node.clone();
    let mut taints: Vec<Value> = node
        .get("spec")
        .and_then(|s| s.get("taints"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let new_taint = {
        let mut object = serde_json::Map::new();
        object.insert("key".to_string(), Value::String(key.to_string()));
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            object.insert("value".to_string(), Value::String(value.to_string()));
        }
        object.insert("effect".to_string(), Value::String(effect.to_string()));
        Value::Object(object)
    };
    let mut found = false;
    for taint in &mut taints {
        if taint.get("key").and_then(Value::as_str) == Some(key) {
            *taint = new_taint.clone();
            found = true;
            break;
        }
    }
    if !found {
        taints.push(new_taint);
    }
    let object = planned
        .as_object_mut()
        .ok_or_else(|| CoreError::Other("node is not an object".to_string()))?;
    let spec = object
        .entry("spec".to_string())
        .or_insert_with(|| Value::Object(Default::default()));
    if let Some(spec) = spec.as_object_mut() {
        spec.insert("taints".to_string(), Value::Array(taints));
    }
    Ok(planned)
}

fn validate_taint(key: &str, effect: &str) -> Result<()> {
    if key.trim().is_empty() {
        return Err(CoreError::InvalidArgument(
            "taint key is required".to_string(),
        ));
    }
    if !matches!(effect, "NoSchedule" | "PreferNoSchedule" | "NoExecute") {
        return Err(CoreError::InvalidArgument(format!(
            "invalid taint effect {effect:?}; expected NoSchedule, PreferNoSchedule or NoExecute"
        )));
    }
    Ok(())
}

struct DrainSelection {
    to_evict: Vec<(String, String)>,
    skipped: Vec<String>,
    blockers: Vec<String>,
}

async fn select_drain_pods(
    session: &Session,
    catalog: &ResourceCatalog,
    node: &str,
    ignore_daemonsets: bool,
    delete_emptydir_data: bool,
    force: bool,
) -> Result<DrainSelection> {
    let pods_desc = catalog.resolve("pods")?;
    let query = ResourceQuery {
        field_selector: Some(format!("spec.nodeName={node}")),
        ..ResourceQuery::default()
    };
    let listed = list_resources(session, &pods_desc, None, &query).await?;
    let mut to_evict = Vec::new();
    let mut skipped = Vec::new();
    let mut blockers = Vec::new();
    for pod in listed.items() {
        let value = serde_json::to_value(pod)?;
        let ns = pod
            .metadata
            .namespace
            .clone()
            .unwrap_or_else(|| "default".to_string());
        let name = pod.metadata.name.clone().unwrap_or_default();
        let phase = value
            .get("status")
            .and_then(|s| s.get("phase"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if phase == "Succeeded" || phase == "Failed" {
            skipped.push(format!("{ns}/{name} ({phase})"));
            continue;
        }
        if value
            .get("metadata")
            .and_then(|m| m.get("annotations"))
            .and_then(|a| a.get("kubernetes.io/config.mirror"))
            .is_some()
        {
            skipped.push(format!("{ns}/{name} (mirror pod)"));
            continue;
        }
        let owners = value
            .get("metadata")
            .and_then(|m| m.get("ownerReferences"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let is_daemonset = owners
            .iter()
            .any(|o| o.get("kind").and_then(Value::as_str) == Some("DaemonSet"));
        if is_daemonset {
            if ignore_daemonsets {
                skipped.push(format!("{ns}/{name} (DaemonSet)"));
                continue;
            }
            blockers.push(format!(
                "{ns}/{name} is managed by a DaemonSet (use --ignore-daemonsets)"
            ));
            continue;
        }
        let has_empty_dir = value
            .get("spec")
            .and_then(|s| s.get("volumes"))
            .and_then(Value::as_array)
            .is_some_and(|volumes| volumes.iter().any(|v| v.get("emptyDir").is_some()));
        if has_empty_dir && !delete_emptydir_data && !force {
            blockers.push(format!(
                "{ns}/{name} uses emptyDir volumes (use --delete-emptydir-data or --force)"
            ));
            continue;
        }
        to_evict.push((ns, name));
    }
    Ok(DrainSelection {
        to_evict,
        skipped,
        blockers,
    })
}

/// Build, persist and audit a change plan. No cluster mutation is performed here.
pub async fn plan_change(
    session: &Session,
    catalog: &ResourceCatalog,
    paths: &StatePaths,
    request: ChangeRequest,
    client: Option<String>,
    expires_in: Option<Duration>,
    server_dry_run: bool,
) -> Result<ActionPlan> {
    let mut identity = session.identity().clone();
    if identity.cluster_uid.is_none()
        && let Ok(uid) = session.cluster_uid().await
    {
        identity.cluster_uid = uid;
    }
    if identity.server_version.is_none()
        && let Ok(version) = session.server_version().await
    {
        identity.server_version = Some(version);
    }

    let request = match request {
        ChangeRequest::Debug {
            pod,
            namespace,
            container_name,
            image,
            container,
            target,
            command,
        } => ChangeRequest::Debug {
            pod,
            namespace,
            container_name: Some(container_name.unwrap_or_else(|| {
                format!(
                    "debugger-{}",
                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                )
            })),
            image,
            container,
            target,
            command,
        },
        other => other,
    };

    let acc = match &request {
        ChangeRequest::Apply { manifest } => {
            let (normalized, acc) =
                acc_for_apply(session, catalog, manifest.clone(), server_dry_run).await?;
            // Store the normalized manifest so execution and hash match what was approved.
            return save_and_audit_plan(
                paths,
                identity,
                ChangeRequest::Apply {
                    manifest: normalized,
                },
                acc,
                client,
                expires_in,
            );
        }
        ChangeRequest::Delete {
            kind,
            name,
            namespace,
            force,
            grace_period_seconds: _,
            propagation_policy: _,
        } => {
            let (descriptor, ns, _original, value, pre, target) =
                acc_for_target_change(session, catalog, kind, name, namespace.as_deref()).await?;
            let old_yaml = yaml_for_approval(&value)?;
            let diff = unified_diff(Some(&old_yaml), "");
            let summary = format!(
                "delete {} {}{}",
                descriptor.kind,
                qname(ns.as_deref(), name),
                if *force { " (force)" } else { "" }
            );
            PlanAccumulator {
                targets: vec![target],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::Destructive,
                summary,
                dry_run: None,
            }
        }
        ChangeRequest::Scale {
            kind,
            name,
            namespace,
            replicas,
        } => {
            if *replicas < 0 {
                return Err(CoreError::InvalidArgument(
                    "replicas must be >= 0".to_string(),
                ));
            }
            let (descriptor, ns, _original, value, pre, target) =
                acc_for_target_change(session, catalog, kind, name, namespace.as_deref()).await?;
            if !matches!(
                descriptor.kind.as_str(),
                "Deployment" | "StatefulSet" | "ReplicaSet" | "ReplicationController"
            ) {
                return Err(CoreError::Unsupported(format!(
                    "scale is not supported for {}",
                    descriptor.kind
                )));
            }
            let current = value
                .get("spec")
                .and_then(|s| s.get("replicas"))
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let mut planned = value.clone();
            if let Some(spec) = planned.get_mut("spec").and_then(Value::as_object_mut) {
                spec.insert("replicas".to_string(), json!(*replicas));
            } else {
                return Err(CoreError::Other("resource has no spec object".to_string()));
            }
            let diff = unified_diff(
                Some(&yaml_for_approval(&value)?),
                &yaml_for_approval(&planned)?,
            );
            PlanAccumulator {
                targets: vec![target],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::Medium,
                summary: format!(
                    "scale {} {} replicas {} -> {}",
                    descriptor.kind,
                    qname(ns.as_deref(), name),
                    current,
                    replicas
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Restart {
            kind,
            name,
            namespace,
        } => {
            let (descriptor, ns, _original, value, pre, target) =
                acc_for_target_change(session, catalog, kind, name, namespace.as_deref()).await?;
            if !matches!(
                descriptor.kind.as_str(),
                "Deployment" | "StatefulSet" | "DaemonSet"
            ) {
                return Err(CoreError::Unsupported(format!(
                    "rollout restart is not supported for {}",
                    descriptor.kind
                )));
            }
            let mut planned = value.clone();
            let restarted_at = now_string();
            let spec = planned
                .get_mut("spec")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| CoreError::Other("resource has no spec object".to_string()))?;
            let template = spec
                .entry("template".to_string())
                .or_insert_with(|| json!({}));
            let template = template
                .as_object_mut()
                .ok_or_else(|| CoreError::Other("spec.template is not an object".to_string()))?;
            let metadata = template
                .entry("metadata".to_string())
                .or_insert_with(|| json!({}));
            let metadata = metadata.as_object_mut().ok_or_else(|| {
                CoreError::Other("spec.template.metadata is not an object".to_string())
            })?;
            let annotations = metadata
                .entry("annotations".to_string())
                .or_insert_with(|| json!({}));
            if let Some(annotations) = annotations.as_object_mut() {
                annotations.insert(
                    "kubectl.kubernetes.io/restartedAt".to_string(),
                    Value::String(restarted_at),
                );
            }
            let diff = unified_diff(
                Some(&yaml_for_approval(&value)?),
                &yaml_for_approval(&planned)?,
            );
            PlanAccumulator {
                targets: vec![target],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::Medium,
                summary: format!(
                    "rollout restart {} {}",
                    descriptor.kind,
                    qname(ns.as_deref(), name)
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Patch {
            kind,
            name,
            namespace,
            patch,
            patch_type,
        } => {
            let (descriptor, ns, _original, value, pre, target) =
                acc_for_target_change(session, catalog, kind, name, namespace.as_deref()).await?;
            let mut planned = value.clone();
            if matches!(patch_type, PatchType::Merge | PatchType::Strategic) {
                merge_patch(&mut planned, patch);
            }
            let old_yaml = yaml_for_approval(&value)?;
            let new_yaml = if matches!(patch_type, PatchType::Json) {
                format!(
                    "{}\n\nJSON patch:\n{}",
                    old_yaml,
                    serde_json::to_string_pretty(patch)?
                )
            } else {
                yaml_for_approval(&planned)?
            };
            let diff = if matches!(patch_type, PatchType::Json) {
                format!(
                    "JSON patch to {}/{} {}{}:\n{}",
                    descriptor.kind,
                    ns.as_deref().map(|n| format!("{n}/")).unwrap_or_default(),
                    name,
                    "",
                    serde_json::to_string_pretty(patch)?
                )
            } else {
                unified_diff(Some(&old_yaml), &new_yaml)
            };
            PlanAccumulator {
                targets: vec![target],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::High,
                summary: format!(
                    "patch {} {} ({})",
                    descriptor.kind,
                    qname(ns.as_deref(), name),
                    match patch_type {
                        PatchType::Merge => "merge",
                        PatchType::Strategic => "strategic",
                        PatchType::Json => "json",
                    }
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Cordon {
            node,
            unschedulable,
        } => {
            let (_descriptor, ns, _original, value, pre, target) =
                acc_for_target_change(session, catalog, "nodes", node, namespace_none()).await?;
            let mut planned = value.clone();
            let spec = planned
                .get_mut("spec")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| CoreError::Other("node has no spec object".to_string()))?;
            let current = spec
                .get("unschedulable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if current == *unschedulable {
                return Err(CoreError::InvalidArgument(format!(
                    "node {node} is already {}",
                    if *unschedulable {
                        "cordoned"
                    } else {
                        "uncordoned"
                    }
                )));
            }
            spec.insert("unschedulable".to_string(), json!(*unschedulable));
            let diff = unified_diff(
                Some(&yaml_for_approval(&value)?),
                &yaml_for_approval(&planned)?,
            );
            PlanAccumulator {
                targets: vec![target],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::Medium,
                summary: format!(
                    "{} node {}",
                    if *unschedulable { "cordon" } else { "uncordon" },
                    qname(ns.as_deref(), node)
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Taint {
            node,
            key,
            value,
            effect,
        } => {
            validate_taint(key, effect)?;
            let (_descriptor, ns, _original, value_node, pre, target) =
                acc_for_target_change(session, catalog, "nodes", node, namespace_none()).await?;
            let planned = apply_taint(&value_node, key, value.as_deref(), effect)?;
            let diff = unified_diff(
                Some(&yaml_for_approval(&value_node)?),
                &yaml_for_approval(&planned)?,
            );
            PlanAccumulator {
                targets: vec![target],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::Medium,
                summary: format!(
                    "taint node {} {key}{}:{effect}",
                    qname(ns.as_deref(), node),
                    value
                        .as_deref()
                        .map(|v| format!("={v}"))
                        .unwrap_or_default(),
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Drain {
            node,
            ignore_daemonsets,
            delete_emptydir_data,
            force,
            timeout_seconds,
        } => {
            let (_descriptor, ns, _original, value_node, pre, target) =
                acc_for_target_change(session, catalog, "nodes", node, namespace_none()).await?;
            let selection = select_drain_pods(
                session,
                catalog,
                node,
                *ignore_daemonsets,
                *delete_emptydir_data,
                *force,
            )
            .await?;
            if !selection.blockers.is_empty() {
                return Err(CoreError::InvalidArgument(format!(
                    "drain blocked: {}",
                    selection.blockers.join("; ")
                )));
            }
            let mut diff = format!(
                "cordon node {node} (spec.unschedulable: {} -> true)\n",
                value_node
                    .get("spec")
                    .and_then(|s| s.get("unschedulable"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            );
            for (pod_ns, pod_name) in &selection.to_evict {
                diff.push_str(&format!("evict pod {pod_ns}/{pod_name}\n"));
            }
            for skipped in &selection.skipped {
                diff.push_str(&format!("skip {skipped}\n"));
            }
            let mut targets = vec![target];
            for (pod_ns, pod_name) in &selection.to_evict {
                targets.push(TargetRef {
                    api_version: "v1".to_string(),
                    kind: "Pod".to_string(),
                    plural: "pods".to_string(),
                    namespace: Some(pod_ns.clone()),
                    name: pod_name.clone(),
                    uid: None,
                    resource_version: None,
                });
            }
            PlanAccumulator {
                targets,
                preconditions: vec![pre],
                diff,
                risk: RiskClass::Destructive,
                summary: format!(
                    "drain node {} ({} pods to evict{}, timeout={}s)",
                    qname(ns.as_deref(), node),
                    selection.to_evict.len(),
                    if timeout_seconds.is_some() {
                        ", bounded"
                    } else {
                        ""
                    },
                    timeout_seconds.unwrap_or(0)
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Debug {
            pod,
            namespace,
            container_name,
            image,
            container: _,
            target,
            command,
        } => {
            let (descriptor, ns, _original, value, pre, target_ref_value) =
                acc_for_target_change(session, catalog, "pods", pod, namespace.as_deref()).await?;
            let name = container_name
                .clone()
                .ok_or_else(|| CoreError::Other("debug container name missing".to_string()))?;
            let image = image.clone().unwrap_or_else(|| "busybox:1.36".to_string());
            let mut ephemeral = serde_json::Map::new();
            ephemeral.insert("name".to_string(), Value::String(name.clone()));
            ephemeral.insert("image".to_string(), Value::String(image.clone()));
            if let Some(target_name) = target {
                ephemeral.insert(
                    "targetContainerName".to_string(),
                    Value::String(target_name.clone()),
                );
            }
            if let Some(command) = command {
                ephemeral.insert("command".to_string(), json!(command));
            }
            ephemeral.insert("stdin".to_string(), json!(true));
            ephemeral.insert("tty".to_string(), json!(true));
            let patch = json!({"spec": {"ephemeralContainers": [Value::Object(ephemeral)]}});
            let planned = {
                let mut p = value.clone();
                merge_patch(&mut p, &patch);
                p
            };
            let diff = unified_diff(
                Some(&yaml_for_approval(&value)?),
                &yaml_for_approval(&planned)?,
            );
            PlanAccumulator {
                targets: vec![target_ref_value],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::Medium,
                summary: format!(
                    "debug {} {} with ephemeral container {name} ({image})",
                    descriptor.kind,
                    qname(ns.as_deref(), pod),
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Exec {
            pod,
            namespace,
            container,
            argv,
            timeout_seconds,
            max_output_bytes,
        } => {
            if argv.is_empty() {
                return Err(CoreError::InvalidArgument("exec requires argv".to_string()));
            }
            let (descriptor, ns, _original, _value, pre, target_ref_value) =
                acc_for_target_change(session, catalog, "pods", pod, namespace.as_deref()).await?;
            let container_label = container.as_deref().unwrap_or("<default>");
            let diff = format!(
                "exec into pod {}/{}{}\ncontainer: {container_label}\nargv: {}\ntimeout: {}s\n",
                ns.as_deref().map(|n| format!("{n}/")).unwrap_or_default(),
                pod,
                "",
                serde_json::to_string(argv)?,
                timeout_seconds.unwrap_or(45)
            );
            let _ = max_output_bytes;
            PlanAccumulator {
                targets: vec![target_ref_value],
                preconditions: vec![pre],
                diff,
                risk: RiskClass::High,
                summary: format!(
                    "exec {} {} container={container_label} ({} args)",
                    descriptor.kind,
                    qname(ns.as_deref(), pod),
                    argv.len()
                ),
                dry_run: None,
            }
        }
        ChangeRequest::Helm {
            operation,
            release,
            namespace,
            chart,
            version,
            repo,
            values_yaml,
            values_files,
            set_values,
            revision,
            wait,
            create_namespace,
            extra_args,
        } => {
            let ns = namespace
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| session.default_namespace().to_string());
            let existing = helm::list_releases(session, Some(&ns), false)
                .await
                .unwrap_or_default();
            let exists = existing.iter().any(|release_obj| {
                release_obj.get("name").and_then(Value::as_str) == Some(release.as_str())
            });
            let old_manifest = if exists {
                helm::get_manifest(session, release, &ns)
                    .await
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let (diff, risk, summary) = match operation {
                HelmOperation::Install => {
                    if exists {
                        return Err(CoreError::Conflict(format!(
                            "helm release {release:?} already exists in namespace {ns}"
                        )));
                    }
                    let chart_name = chart.as_deref().ok_or_else(|| {
                        CoreError::InvalidArgument("helm install requires chart".to_string())
                    })?;
                    let rendered = helm::render_template(
                        session,
                        release,
                        &ns,
                        chart_name,
                        version.as_deref(),
                        repo.as_deref(),
                        values_yaml.as_deref(),
                        values_files,
                        set_values,
                        extra_args,
                        false,
                    )
                    .await?;
                    (
                        unified_diff(None, &rendered),
                        RiskClass::High,
                        format!("helm install {release} {chart_name} -n {ns}"),
                    )
                }
                HelmOperation::Upgrade => {
                    if !exists {
                        return Err(CoreError::NotFound(format!(
                            "helm release {release:?} in namespace {ns}"
                        )));
                    }
                    let chart_name = chart.as_deref().ok_or_else(|| {
                        CoreError::InvalidArgument("helm upgrade requires chart".to_string())
                    })?;
                    let rendered = helm::render_template(
                        session,
                        release,
                        &ns,
                        chart_name,
                        version.as_deref(),
                        repo.as_deref(),
                        values_yaml.as_deref(),
                        values_files,
                        set_values,
                        extra_args,
                        true,
                    )
                    .await?;
                    (
                        unified_diff(Some(&old_manifest), &rendered),
                        RiskClass::High,
                        format!("helm upgrade {release} {chart_name} -n {ns}"),
                    )
                }
                HelmOperation::Rollback => {
                    if !exists {
                        return Err(CoreError::NotFound(format!(
                            "helm release {release:?} in namespace {ns}"
                        )));
                    }
                    let revision = revision.ok_or_else(|| {
                        CoreError::InvalidArgument("helm rollback requires revision".to_string())
                    })?;
                    let target_manifest =
                        helm::get_manifest_revision(session, release, &ns, revision)
                            .await
                            .unwrap_or_default();
                    let diff = if target_manifest.trim().is_empty() {
                        format!(
                            "rollback helm release {release} in namespace {ns} to revision {revision}"
                        )
                    } else {
                        unified_diff(Some(&old_manifest), &target_manifest)
                    };
                    (
                        diff,
                        RiskClass::High,
                        format!("helm rollback {release} {revision} -n {ns}"),
                    )
                }
                HelmOperation::Uninstall => {
                    if !exists {
                        return Err(CoreError::NotFound(format!(
                            "helm release {release:?} in namespace {ns}"
                        )));
                    }
                    (
                        unified_diff(Some(&old_manifest), ""),
                        RiskClass::Destructive,
                        format!("helm uninstall {release} -n {ns}"),
                    )
                }
            };
            let _ = (wait, create_namespace);
            PlanAccumulator {
                targets: vec![TargetRef {
                    api_version: "helm.sh/v3".to_string(),
                    kind: "HelmRelease".to_string(),
                    plural: "releases".to_string(),
                    namespace: Some(ns),
                    name: release.clone(),
                    uid: None,
                    resource_version: None,
                }],
                preconditions: Vec::new(),
                diff,
                risk,
                summary,
                dry_run: None,
            }
        }
    };

    save_and_audit_plan(paths, identity, request, acc, client, expires_in)
}

fn namespace_none() -> Option<&'static str> {
    None
}

fn save_and_audit_plan(
    paths: &StatePaths,
    identity: ClusterIdentity,
    request: ChangeRequest,
    acc: PlanAccumulator,
    client: Option<String>,
    expires_in: Option<Duration>,
) -> Result<ActionPlan> {
    let now = Utc::now();
    let ttl = expires_in
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_PLAN_TTL_SECS))
        .as_secs()
        .max(1);
    let created_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let expires_at =
        (now + chrono::Duration::seconds(ttl as i64)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let plan_id = format!("plan_{}", uuid::Uuid::new_v4().simple());
    let mut plan = ActionPlan {
        plan_id,
        plan_hash: String::new(),
        created_at,
        expires_at,
        requester: None,
        client,
        context: identity,
        request,
        targets: acc.targets,
        preconditions: acc.preconditions,
        diff: acc.diff,
        risk: acc.risk,
        summary: acc.summary,
        dry_run: acc.dry_run,
        status: PlanStatus::Pending,
        approval_id: None,
        decided_at: None,
        decided_by: None,
        executed_at: None,
        result: None,
        error: None,
    };
    plan.plan_hash = compute_plan_hash(&plan)?;
    save_plan(paths, &plan)?;

    let mut audit = AuditEvent::new("action_planned");
    audit.plan_id = Some(plan.plan_id.clone());
    audit.plan_hash = Some(plan.plan_hash.clone());
    audit.client = plan.client.clone();
    audit.context = Some(plan.context.context.clone());
    audit.cluster_uid = plan.context.cluster_uid.clone();
    audit.principal = plan.context.principal.clone();
    audit.action = Some(plan.request.action_name().to_string());
    audit.targets = plan
        .targets
        .iter()
        .map(|t| {
            format!(
                "{}/{}",
                t.kind.to_ascii_lowercase(),
                t.namespace
                    .as_deref()
                    .map(|ns| format!("{ns}/{}", t.name))
                    .unwrap_or_else(|| t.name.clone())
            )
        })
        .collect();
    audit.risk_class = Some(plan.risk.as_str().to_string());
    audit.detail = Some(redact_text(&plan.summary));
    append_audit(paths, &audit)?;
    Ok(plan)
}

fn audit_for_plan(event: &str, plan: &ActionPlan, client: Option<&str>) -> AuditEvent {
    let mut audit = AuditEvent::new(event);
    audit.plan_id = Some(plan.plan_id.clone());
    audit.plan_hash = Some(plan.plan_hash.clone());
    audit.client = client.map(str::to_string).or_else(|| plan.client.clone());
    audit.context = Some(plan.context.context.clone());
    audit.cluster_uid = plan.context.cluster_uid.clone();
    audit.principal = plan.context.principal.clone();
    audit.action = Some(plan.request.action_name().to_string());
    audit.targets = plan
        .targets
        .iter()
        .map(|t| format!("{}/{}", t.kind.to_ascii_lowercase(), t.name))
        .collect();
    audit.risk_class = Some(plan.risk.as_str().to_string());
    audit.detail = Some(redact_text(&plan.summary));
    audit
}

/// Approve a pending plan, returning the plan with its one-shot approval id.
pub fn approve_plan(paths: &StatePaths, plan_id: &str, decided_by: &str) -> Result<PlanApproval> {
    let mut plan = load_plan(paths, plan_id)?;
    if plan_is_expired(&plan) && plan.status == PlanStatus::Pending {
        plan.status = PlanStatus::Expired;
        save_plan(paths, &plan)?;
        let mut audit = audit_for_plan("approval_decided", &plan, None);
        audit.decision = Some("expired".to_string());
        audit.decided_by = Some(decided_by.to_string());
        audit.outcome = Some("expired".to_string());
        append_audit(paths, &audit)?;
        return Err(CoreError::Timeout(format!("plan {plan_id} expired")));
    }
    match plan.status {
        PlanStatus::Pending => {}
        PlanStatus::Approved => {
            return Err(CoreError::Conflict(format!(
                "plan {plan_id} is already approved"
            )));
        }
        other => {
            return Err(CoreError::Conflict(format!(
                "plan {plan_id} is not pending (status {:?})",
                other
            )));
        }
    }
    let approval_id = format!("appr_{}", uuid::Uuid::new_v4().simple());
    let approved_at = now_string();
    plan.status = PlanStatus::Approved;
    plan.approval_id = Some(approval_id.clone());
    plan.decided_at = Some(approved_at.clone());
    plan.decided_by = Some(decided_by.to_string());
    save_plan(paths, &plan)?;
    let approval = PlanApproval {
        plan_id: plan.plan_id.clone(),
        approval_id,
        plan_hash: plan.plan_hash.clone(),
        approved_at,
        approved_by: decided_by.to_string(),
        expires_at: plan.expires_at.clone(),
    };
    let mut audit = audit_for_plan("approval_decided", &plan, None);
    audit.approval_id = plan.approval_id.clone();
    audit.decision = Some("approved".to_string());
    audit.decided_by = Some(decided_by.to_string());
    append_audit(paths, &audit)?;
    Ok(approval)
}

/// Deny a pending plan.
pub fn deny_plan(
    paths: &StatePaths,
    plan_id: &str,
    decided_by: &str,
    reason: Option<&str>,
) -> Result<ActionPlan> {
    let mut plan = load_plan(paths, plan_id)?;
    if plan.status != PlanStatus::Pending {
        return Err(CoreError::Conflict(format!(
            "plan {plan_id} is not pending"
        )));
    }
    plan.status = PlanStatus::Denied;
    plan.decided_at = Some(now_string());
    plan.decided_by = Some(decided_by.to_string());
    plan.error = reason.map(str::to_string);
    save_plan(paths, &plan)?;
    let mut audit = audit_for_plan("approval_decided", &plan, None);
    audit.decision = Some("denied".to_string());
    audit.decided_by = Some(decided_by.to_string());
    audit.detail = reason.map(redact_text);
    append_audit(paths, &audit)?;
    Ok(plan)
}

fn check_plan_context(plan: &ActionPlan, context: &str, server: &str) -> Result<()> {
    if context != plan.context.context || server != plan.context.server {
        return Err(CoreError::Conflict(format!(
            "context/server changed: plan was for {} @ {}, current is {context} @ {server}",
            plan.context.context, plan.context.server
        )));
    }
    Ok(())
}

async fn verify_preconditions(
    session: &Session,
    catalog: &ResourceCatalog,
    plan: &ActionPlan,
) -> Result<()> {
    check_plan_context(
        plan,
        &session.identity().context,
        &session.identity().server,
    )?;
    if let Some(expected_uid) = plan.context.cluster_uid.as_deref()
        && let Ok(Some(actual_uid)) = session.cluster_uid().await
        && actual_uid != expected_uid
    {
        return Err(CoreError::Conflict(format!(
            "cluster UID changed (plan {} vs current {actual_uid})",
            expected_uid
        )));
    }
    for pre in &plan.preconditions {
        let descriptor = descriptor_from_catalog(catalog, &pre.kind, None)?;
        let current = get_resource_opt(
            session,
            &descriptor,
            &pre.name,
            pre.namespace.as_deref(),
            false,
        )
        .await?;
        if pre.must_exist {
            let Some(object) = current else {
                return Err(CoreError::Conflict(format!(
                    "{} {}/{} no longer exists",
                    descriptor.kind,
                    pre.namespace.as_deref().unwrap_or(""),
                    pre.name
                )));
            };
            let value = serde_json::to_value(&object)?;
            let current_uid = value
                .get("metadata")
                .and_then(|m| m.get("uid"))
                .and_then(Value::as_str);
            let current_rv = value
                .get("metadata")
                .and_then(|m| m.get("resourceVersion"))
                .and_then(Value::as_str);
            if let Some(uid) = pre.uid.as_deref()
                && current_uid != Some(uid)
            {
                return Err(CoreError::Conflict(format!(
                    "{} {}/{} was replaced (UID changed); plan again",
                    descriptor.kind,
                    pre.namespace.as_deref().unwrap_or(""),
                    pre.name
                )));
            }
            if let Some(resource_version) = pre.resource_version.as_deref()
                && current_rv != Some(resource_version)
            {
                return Err(CoreError::Conflict(format!(
                    "{} {}/{} changed (resourceVersion {resource_version} -> {}); plan again",
                    descriptor.kind,
                    pre.namespace.as_deref().unwrap_or(""),
                    pre.name,
                    current_rv.unwrap_or("<none>")
                )));
            }
        } else if current.is_some() {
            return Err(CoreError::Conflict(format!(
                "{} {}/{} already exists; plan again",
                descriptor.kind,
                pre.namespace.as_deref().unwrap_or(""),
                pre.name
            )));
        }
    }
    Ok(())
}

async fn execute_change(
    session: &Session,
    catalog: &ResourceCatalog,
    request: &ChangeRequest,
    plan: &ActionPlan,
) -> Result<Value> {
    match request {
        ChangeRequest::Apply { manifest } => {
            let (normalized, descriptor, namespace, name) =
                parse_apply_manifest(catalog, session, manifest)?;
            let api = api_for(session, &descriptor, namespace.as_deref());
            let result = api
                .patch(
                    &name,
                    &PatchParams::apply("freelens"),
                    &Patch::Apply(&normalized),
                )
                .await?;
            let value = serde_json::to_value(&result)?;
            Ok(
                json!({"kind": descriptor.kind, "name": name, "namespace": namespace, "updated": crate::redact::redact_for_agent(&value, true)}),
            )
        }
        ChangeRequest::Delete {
            kind,
            name,
            namespace,
            force,
            grace_period_seconds,
            propagation_policy,
        } => {
            let descriptor = catalog.resolve(kind)?;
            let namespace = if descriptor.namespaced {
                session.namespace_for(namespace.as_deref(), false)
            } else {
                None
            };
            let api = api_for(session, &descriptor, namespace.as_deref());
            let mut dp = DeleteParams::default();
            if *force {
                dp.grace_period_seconds = Some(0);
            } else if let Some(grace) = grace_period_seconds {
                dp.grace_period_seconds = Some(*grace);
            }
            if let Some(policy) = propagation_policy.as_deref() {
                dp.propagation_policy = Some(match policy.to_ascii_lowercase().as_str() {
                    "orphan" => PropagationPolicy::Orphan,
                    "foreground" => PropagationPolicy::Foreground,
                    "background" | "" => PropagationPolicy::Background,
                    other => {
                        return Err(CoreError::InvalidArgument(format!(
                            "invalid propagation policy {other:?}"
                        )));
                    }
                });
            }
            if let Some(pre) = plan.preconditions.first() {
                dp.preconditions = Some(Preconditions {
                    resource_version: pre.resource_version.clone(),
                    uid: pre.uid.clone(),
                });
            }
            let result = api.delete(name, &dp).await?;
            let value = match result {
                Either::Left(object) => serde_json::to_value(object)?,
                Either::Right(status) => serde_json::to_value(status)?,
            };
            Ok(
                json!({"kind": descriptor.kind, "name": name, "namespace": namespace, "deleted": value}),
            )
        }
        ChangeRequest::Scale {
            kind,
            name,
            namespace,
            replicas,
        } => {
            let descriptor = catalog.resolve(kind)?;
            let namespace = if descriptor.namespaced {
                session.namespace_for(namespace.as_deref(), false)
            } else {
                None
            };
            let api = api_for(session, &descriptor, namespace.as_deref());
            let body = json!({"spec": {"replicas": replicas}});
            let result = api
                .patch(name, &PatchParams::default(), &Patch::Merge(&body))
                .await?;
            Ok(
                json!({"kind": descriptor.kind, "name": name, "namespace": namespace, "replicas": replicas, "object": crate::redact::redact_for_agent(&serde_json::to_value(&result)?, true)}),
            )
        }
        ChangeRequest::Restart {
            kind,
            name,
            namespace,
        } => {
            let descriptor = catalog.resolve(kind)?;
            let namespace = if descriptor.namespaced {
                session.namespace_for(namespace.as_deref(), false)
            } else {
                None
            };
            let api = api_for(session, &descriptor, namespace.as_deref());
            let restarted_at = now_string();
            let body = json!({
                "spec": {"template": {"metadata": {"annotations": {"kubectl.kubernetes.io/restartedAt": restarted_at}}}}
            });
            let result = api
                .patch(name, &PatchParams::default(), &Patch::Merge(&body))
                .await?;
            Ok(
                json!({"kind": descriptor.kind, "name": name, "namespace": namespace, "restartedAt": restarted_at, "object": crate::redact::redact_for_agent(&serde_json::to_value(&result)?, true)}),
            )
        }
        ChangeRequest::Patch {
            kind,
            name,
            namespace,
            patch,
            patch_type,
        } => {
            let descriptor = catalog.resolve(kind)?;
            let namespace = if descriptor.namespaced {
                session.namespace_for(namespace.as_deref(), false)
            } else {
                None
            };
            let api = api_for(session, &descriptor, namespace.as_deref());
            let result = match patch_type {
                PatchType::Merge => {
                    api.patch(name, &PatchParams::default(), &Patch::Merge(patch))
                        .await?
                }
                PatchType::Strategic => {
                    api.patch(name, &PatchParams::default(), &Patch::Strategic(patch))
                        .await?
                }
                PatchType::Json => {
                    let json_patch: json_patch::Patch = serde_json::from_value(patch.clone())?;
                    api.patch(
                        name,
                        &PatchParams::default(),
                        &Patch::Json::<()>(json_patch),
                    )
                    .await?
                }
            };
            Ok(
                json!({"kind": descriptor.kind, "name": name, "namespace": namespace, "object": crate::redact::redact_for_agent(&serde_json::to_value(&result)?, true)}),
            )
        }
        ChangeRequest::Cordon {
            node,
            unschedulable,
        } => {
            let descriptor = catalog.resolve("nodes")?;
            let api = api_for(session, &descriptor, None);
            let body = json!({"spec": {"unschedulable": unschedulable}});
            let result = api
                .patch(node, &PatchParams::default(), &Patch::Merge(&body))
                .await?;
            Ok(
                json!({"kind": "Node", "name": node, "unschedulable": unschedulable, "object": crate::redact::redact_for_agent(&serde_json::to_value(&result)?, true)}),
            )
        }
        ChangeRequest::Taint {
            node,
            key,
            value,
            effect,
        } => {
            let descriptor = catalog.resolve("nodes")?;
            let object = get_resource(session, &descriptor, node, None, false).await?;
            let current = serde_json::to_value(&object)?;
            let planned = apply_taint(&current, key, value.as_deref(), effect)?;
            let taints = planned
                .get("spec")
                .and_then(|s| s.get("taints"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let api = api_for(session, &descriptor, None);
            let body = json!({"spec": {"taints": taints}});
            let result = api
                .patch(node, &PatchParams::default(), &Patch::Merge(&body))
                .await?;
            Ok(
                json!({"kind": "Node", "name": node, "taints": taints, "object": crate::redact::redact_for_agent(&serde_json::to_value(&result)?, true)}),
            )
        }
        ChangeRequest::Drain {
            node,
            ignore_daemonsets,
            delete_emptydir_data,
            force,
            timeout_seconds,
        } => {
            let nodes_desc = catalog.resolve("nodes")?;
            let nodes_api = api_for(session, &nodes_desc, None);
            let cordon_body = json!({"spec": {"unschedulable": true}});
            let _ = nodes_api
                .patch(node, &PatchParams::default(), &Patch::Merge(&cordon_body))
                .await?;
            let selection = select_drain_pods(
                session,
                catalog,
                node,
                *ignore_daemonsets,
                *delete_emptydir_data,
                *force,
            )
            .await?;
            let deadline =
                timeout_seconds.map(|secs| tokio::time::Instant::now() + Duration::from_secs(secs));
            let mut evicted = Vec::new();
            let mut failed = Vec::new();
            for (pod_ns, pod_name) in selection.to_evict {
                if let Some(deadline) = deadline
                    && tokio::time::Instant::now() >= deadline
                {
                    failed.push(json!({"namespace": pod_ns, "name": pod_name, "error": "drain timeout exceeded"}));
                    continue;
                }
                let pods_api: Api<Pod> = Api::namespaced(session.client().clone(), &pod_ns);
                let evict = EvictParams {
                    delete_options: Some(DeleteParams::default()),
                    post_options: PostParams::default(),
                };
                match pods_api.evict(&pod_name, &evict).await {
                    Ok(_) => evicted.push(format!("{pod_ns}/{pod_name}")),
                    Err(err) => failed.push(
                        json!({"namespace": pod_ns, "name": pod_name, "error": err.to_string()}),
                    ),
                }
            }
            Ok(
                json!({"node": node, "cordoned": true, "evicted": evicted, "failed": failed, "skipped": selection.skipped}),
            )
        }
        ChangeRequest::Debug {
            pod,
            namespace,
            container_name,
            image,
            container: _container,
            target,
            command,
        } => {
            let namespace = session.namespace_for(namespace.as_deref(), false);
            let ns = namespace.unwrap_or_else(|| session.default_namespace().to_string());
            let name = container_name
                .clone()
                .ok_or_else(|| CoreError::Other("debug container name missing".to_string()))?;
            let image = image.clone().unwrap_or_else(|| "busybox:1.36".to_string());
            let mut ephemeral = serde_json::Map::new();
            ephemeral.insert("name".to_string(), Value::String(name.clone()));
            ephemeral.insert("image".to_string(), Value::String(image.clone()));
            if let Some(target_name) = target {
                ephemeral.insert(
                    "targetContainerName".to_string(),
                    Value::String(target_name.clone()),
                );
            }
            if let Some(command) = command {
                ephemeral.insert("command".to_string(), json!(command));
            }
            ephemeral.insert("stdin".to_string(), json!(true));
            ephemeral.insert("tty".to_string(), json!(true));
            let patch = json!({"spec": {"ephemeralContainers": [Value::Object(ephemeral)]}});
            let pods_api: Api<Pod> = Api::namespaced(session.client().clone(), &ns);
            let updated = pods_api
                .patch_ephemeral_containers(pod, &PatchParams::default(), &Patch::Strategic(&patch))
                .await?;
            let value = serde_json::to_value(&updated)?;
            Ok(
                json!({"kind": "Pod", "name": pod, "namespace": ns, "container": name, "image": image, "object": crate::redact::redact_for_agent(&value, true)}),
            )
        }
        ChangeRequest::Exec {
            pod,
            namespace,
            container,
            argv,
            timeout_seconds,
            max_output_bytes,
        } => {
            let namespace = session.namespace_for(namespace.as_deref(), false);
            let ns = namespace.unwrap_or_else(|| session.default_namespace().to_string());
            let options = crate::remote::ExecOptions {
                container: container.clone(),
                timeout: Some(Duration::from_secs(timeout_seconds.unwrap_or(45))),
                max_output_bytes: max_output_bytes.unwrap_or(64 * 1024),
            };
            let result =
                crate::remote::exec_non_interactive(session, &ns, pod, argv.clone(), &options)
                    .await?;
            Ok(serde_json::to_value(result)?)
        }
        ChangeRequest::Helm {
            operation,
            release,
            namespace,
            chart,
            version,
            repo,
            values_yaml,
            values_files,
            set_values,
            revision,
            wait,
            create_namespace,
            extra_args,
        } => {
            let ns = namespace
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| session.default_namespace().to_string());
            let existing = helm::list_releases(session, Some(&ns), false).await?;
            let exists = existing.iter().any(|release_obj| {
                release_obj.get("name").and_then(Value::as_str) == Some(release.as_str())
            });
            let mut args: Vec<String> = Vec::new();
            match operation {
                HelmOperation::Install => {
                    if exists {
                        return Err(CoreError::Conflict(format!(
                            "helm release {release:?} already exists in namespace {ns}"
                        )));
                    }
                    let chart_name = chart.as_deref().ok_or_else(|| {
                        CoreError::InvalidArgument("helm install requires chart".to_string())
                    })?;
                    args.extend([
                        "install".to_string(),
                        release.clone(),
                        chart_name.to_string(),
                        "-n".to_string(),
                        ns.clone(),
                    ]);
                    if *create_namespace {
                        args.push("--create-namespace".to_string());
                    }
                }
                HelmOperation::Upgrade => {
                    if !exists {
                        return Err(CoreError::NotFound(format!(
                            "helm release {release:?} in namespace {ns}"
                        )));
                    }
                    let chart_name = chart.as_deref().ok_or_else(|| {
                        CoreError::InvalidArgument("helm upgrade requires chart".to_string())
                    })?;
                    args.extend([
                        "upgrade".to_string(),
                        release.clone(),
                        chart_name.to_string(),
                        "-n".to_string(),
                        ns.clone(),
                    ]);
                    if *create_namespace {
                        args.push("--create-namespace".to_string());
                    }
                }
                HelmOperation::Rollback => {
                    if !exists {
                        return Err(CoreError::NotFound(format!(
                            "helm release {release:?} in namespace {ns}"
                        )));
                    }
                    let revision = revision.ok_or_else(|| {
                        CoreError::InvalidArgument("helm rollback requires revision".to_string())
                    })?;
                    args.extend([
                        "rollback".to_string(),
                        release.clone(),
                        revision.to_string(),
                        "-n".to_string(),
                        ns.clone(),
                    ]);
                }
                HelmOperation::Uninstall => {
                    if !exists {
                        return Err(CoreError::NotFound(format!(
                            "helm release {release:?} in namespace {ns}"
                        )));
                    }
                    args.extend([
                        "uninstall".to_string(),
                        release.clone(),
                        "-n".to_string(),
                        ns.clone(),
                    ]);
                }
            }
            if let Some(version) = version.as_deref().filter(|v| !v.is_empty())
                && matches!(operation, HelmOperation::Install | HelmOperation::Upgrade)
            {
                args.push("--version".to_string());
                args.push(version.to_string());
            }
            if let Some(repo) = repo.as_deref().filter(|r| !r.is_empty())
                && matches!(operation, HelmOperation::Install | HelmOperation::Upgrade)
            {
                args.push("--repo".to_string());
                args.push(repo.to_string());
            }
            if *wait
                && matches!(
                    operation,
                    HelmOperation::Install | HelmOperation::Upgrade | HelmOperation::Rollback
                )
            {
                args.push("--wait".to_string());
            }
            for file in values_files {
                args.push("-f".to_string());
                args.push(file.clone());
            }
            for set in set_values {
                args.push("--set".to_string());
                args.push(set.clone());
            }
            args.extend(extra_args.iter().cloned());
            let mut temp_values: Option<tempfile::NamedTempFile> = None;
            if let Some(values) = values_yaml.as_deref().filter(|v| !v.trim().is_empty()) {
                let file = tempfile::Builder::new()
                    .prefix("freelens-helm-values-")
                    .suffix(".yaml")
                    .tempfile()
                    .map_err(CoreError::from)?;
                write_private_file(file.path(), values.as_bytes())?;
                args.push("-f".to_string());
                args.push(file.path().to_string_lossy().to_string());
                temp_values = Some(file);
            }
            let result =
                helm::run_helm_checked(session, &args, Some(Duration::from_secs(300))).await;
            drop(temp_values);
            let result = result?;
            Ok(json!({
                "action": format!("helm_{:?}", operation).to_ascii_lowercase(),
                "release": release,
                "namespace": ns,
                "stdout": result.stdout,
                "stderr": result.stderr,
                "exit_code": result.exit_code,
            }))
        }
    }
}

/// Execute an approved plan after verifying approval binding and preconditions.
pub async fn execute_plan(
    session: &Session,
    catalog: &ResourceCatalog,
    paths: &StatePaths,
    plan_id: &str,
    approval_id: &str,
    client: Option<&str>,
) -> Result<ActionExecution> {
    let started = std::time::Instant::now();
    let mut plan = load_plan(paths, plan_id)?;
    if plan.status != PlanStatus::Approved {
        let error = CoreError::Approval(format!(
            "plan {plan_id} is not approved (status {:?})",
            plan.status
        ));
        let mut audit = audit_for_plan("action_denied", &plan, client);
        audit.approval_id = plan.approval_id.clone();
        audit.outcome = Some("approval_required".to_string());
        audit.error_code = Some("ApprovalRequired".to_string());
        append_audit(paths, &audit)?;
        return Err(error);
    }
    if plan.approval_id.as_deref() != Some(approval_id) {
        let error = CoreError::Approval(format!("approval id does not match plan {plan_id}"));
        let mut audit = audit_for_plan("action_denied", &plan, client);
        audit.outcome = Some("approval_mismatch".to_string());
        audit.error_code = Some("ApprovalMismatch".to_string());
        append_audit(paths, &audit)?;
        return Err(error);
    }
    if plan_is_expired(&plan) {
        plan.status = PlanStatus::Expired;
        plan.error = Some("approval expired".to_string());
        save_plan(paths, &plan)?;
        let audit = audit_for_plan("action_denied", &plan, client);
        let mut audit = audit;
        audit.approval_id = plan.approval_id.clone();
        audit.outcome = Some("expired".to_string());
        audit.error_code = Some("Timeout".to_string());
        append_audit(paths, &audit)?;
        return Err(CoreError::Timeout(format!(
            "approval for plan {plan_id} expired"
        )));
    }

    if let Err(err) = verify_preconditions(session, catalog, &plan).await {
        plan.status = PlanStatus::Conflict;
        plan.error = Some(err.to_string());
        save_plan(paths, &plan)?;
        let mut audit = audit_for_plan("action_denied", &plan, client);
        audit.approval_id = plan.approval_id.clone();
        audit.outcome = Some("conflict".to_string());
        audit.error_code = Some("Conflict".to_string());
        audit.detail = Some(redact_text(&err.to_string()));
        append_audit(paths, &audit)?;
        return Err(CoreError::Conflict(err.to_string()));
    }

    let execution = execute_change(session, catalog, &plan.request, &plan).await;
    match execution {
        Ok(result) => {
            plan.status = PlanStatus::Executed;
            plan.executed_at = Some(now_string());
            plan.result = Some(result.clone());
            save_plan(paths, &plan)?;
            let mut audit = audit_for_plan("action_executed", &plan, client);
            audit.approval_id = plan.approval_id.clone();
            audit.outcome = Some("executed".to_string());
            audit.duration_ms = Some(started.elapsed().as_millis() as u64);
            append_audit(paths, &audit)?;
            Ok(ActionExecution {
                plan_id: plan.plan_id.clone(),
                approval_id: approval_id.to_string(),
                outcome: "executed".to_string(),
                result,
                audit_event: audit,
            })
        }
        Err(err) => {
            plan.status = PlanStatus::Failed;
            plan.executed_at = Some(now_string());
            plan.error = Some(err.to_string());
            save_plan(paths, &plan)?;
            let mut audit = audit_for_plan("action_failed", &plan, client);
            audit.approval_id = plan.approval_id.clone();
            audit.outcome = Some("failed".to_string());
            audit.error_code = Some(err.reason());
            audit.duration_ms = Some(started.elapsed().as_millis() as u64);
            audit.detail = Some(redact_text(&err.to_string()));
            append_audit(paths, &audit)?;
            Err(err)
        }
    }
}

/// Simple formatting helper for plan summaries used by CLI/TUI/desktop.
pub fn plan_display_map(plan: &ActionPlan) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("plan_id".to_string(), plan.plan_id.clone());
    map.insert("summary".to_string(), plan.summary.clone());
    map.insert("risk".to_string(), plan.risk.as_str().to_string());
    map.insert(
        "status".to_string(),
        format!("{:?}", plan.status).to_lowercase(),
    );
    map.insert("expires_at".to_string(), plan.expires_at.clone());
    map.insert("diff".to_string(), plan.diff.clone());
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_plan() -> ActionPlan {
        let identity = ClusterIdentity {
            context: "kind-test".to_string(),
            cluster: "kind-test".to_string(),
            server: "https://127.0.0.1:1".to_string(),
            user: Some("user".to_string()),
            namespace: "default".to_string(),
            cluster_uid: Some("uid-1".to_string()),
            server_version: Some("v1.37.0".to_string()),
            principal: Some("user".to_string()),
        };
        let request = ChangeRequest::Scale {
            kind: "deployment".to_string(),
            name: "web".to_string(),
            namespace: Some("shop".to_string()),
            replicas: 3,
        };
        let mut plan = ActionPlan {
            plan_id: "plan_test".to_string(),
            plan_hash: String::new(),
            created_at: now_string(),
            expires_at: (Utc::now() + chrono::Duration::seconds(300))
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            requester: None,
            client: None,
            context: identity,
            request,
            targets: Vec::new(),
            preconditions: Vec::new(),
            diff: String::new(),
            risk: RiskClass::Medium,
            summary: "scale".to_string(),
            dry_run: None,
            status: PlanStatus::Pending,
            approval_id: None,
            decided_at: None,
            decided_by: None,
            executed_at: None,
            result: None,
            error: None,
        };
        plan.plan_hash = compute_plan_hash(&plan).expect("hash");
        plan
    }

    #[test]
    fn same_context_name_with_different_server_conflicts() {
        let plan = test_plan();
        check_plan_context(&plan, "kind-test", "https://127.0.0.1:1").expect("same target");
        let err = check_plan_context(&plan, "kind-test", "https://10.0.0.2:6443")
            .expect_err("server drift must conflict");
        assert!(matches!(err, CoreError::Conflict(_)));
        assert!(err.to_string().contains("context/server changed"));
    }

    #[test]
    fn hash_detects_tampering() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = StatePaths::new(dir.path());
        let plan = test_plan();
        save_plan(&paths, &plan).expect("save");
        let loaded = load_plan(&paths, "plan_test").expect("load");
        assert_eq!(loaded.plan_hash, plan.plan_hash);
        let mut tampered = loaded.clone();
        tampered.summary = "evil".to_string();
        save_plan(&paths, &tampered).expect("save tampered");
        assert!(matches!(
            load_plan(&paths, "plan_test"),
            Err(CoreError::Conflict(_))
        ));
    }

    #[test]
    fn approval_lifecycle_and_deny() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = StatePaths::new(dir.path());
        let plan = test_plan();
        save_plan(&paths, &plan).expect("save");
        let approval = approve_plan(&paths, "plan_test", "cli-tty").expect("approve");
        assert!(approval.approval_id.starts_with("appr_"));
        let loaded = load_plan(&paths, "plan_test").expect("load");
        assert_eq!(loaded.status, PlanStatus::Approved);
        assert_eq!(
            loaded.approval_id.as_deref(),
            Some(approval.approval_id.as_str())
        );
        assert!(matches!(
            approve_plan(&paths, "plan_test", "cli-tty"),
            Err(CoreError::Conflict(_))
        ));

        let mut second = test_plan();
        second.plan_id = "plan_second".to_string();
        second.plan_hash = compute_plan_hash(&second).expect("hash");
        save_plan(&paths, &second).expect("save second");
        let denied = deny_plan(&paths, "plan_second", "cli-tty", Some("no")).expect("deny");
        assert_eq!(denied.status, PlanStatus::Denied);
        let events = crate::audit::read_audit(&paths, None).expect("audit");
        assert!(events.iter().any(|e| e.event == "approval_decided" && e.decision.as_deref() == Some("approved")));
        assert!(
            events
                .iter()
                .any(|e| e.event == "approval_decided" && e.decision.as_deref() == Some("denied"))
        );
    }

    #[test]
    fn parses_multi_document_manifests() {
        let docs = parse_manifests("apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n---\napiVersion: v1\nkind: Secret\nmetadata:\n  name: b\n").expect("parse");
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0]["kind"], "ConfigMap");
        assert_eq!(docs[1]["kind"], "Secret");
    }

    #[test]
    fn merge_patch_merges_objects_and_deletes_null() {
        let mut target = json!({"a": {"b": 1, "c": 2}, "keep": true});
        merge_patch(&mut target, &json!({"a": {"c": null, "d": 3}}));
        assert_eq!(target["a"]["b"], 1);
        assert!(target["a"].get("c").is_none());
        assert_eq!(target["a"]["d"], 3);
        assert_eq!(target["keep"], true);
    }

    #[test]
    fn taint_validation_and_application() {
        assert!(validate_taint("k", "NoSchedule").is_ok());
        assert!(validate_taint("k", "BadEffect").is_err());
        let node =
            json!({"apiVersion": "v1", "kind": "Node", "metadata": {"name": "n"}, "spec": {}});
        let planned = apply_taint(&node, "dedicated", Some("gpu"), "NoSchedule").expect("taint");
        assert_eq!(planned["spec"]["taints"][0]["key"], "dedicated");
        let planned2 =
            apply_taint(&planned, "dedicated", Some("cpu"), "NoSchedule").expect("taint");
        assert_eq!(planned2["spec"]["taints"].as_array().map(Vec::len), Some(1));
        assert_eq!(planned2["spec"]["taints"][0]["value"], "cpu");
    }
}
