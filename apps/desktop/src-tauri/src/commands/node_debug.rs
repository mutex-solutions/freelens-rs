//! High-risk node debug shell support.
//!
//! The debug Pod is always created through the normal change-plan approval
//! flow (`ChangeRequest::Apply`), never directly from a button. The plan's
//! manifest carries an explicit privileged/hostPID/hostNetwork configuration,
//! a dedicated ownership label, an active deadline, and no service account
//! token. Cleanup refuses to delete Pods that do not carry those labels.

use freelens_core::{
    ActionPlan, AuditEvent, ChangeRequest, ResourceCatalog, Session, append_audit, get_resource,
    plan_change,
};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, DeleteParams, Preconditions};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::commands::{ApiError, ApiResult, CLIENT, PLAN_TTL, connect_uncached, state_paths, util};

const DEFAULT_IMAGE: &str = "busybox:1.36";
const DEFAULT_TTL_SECONDS: u64 = 1800;
const MIN_TTL_SECONDS: u64 = 300;
const MAX_TTL_SECONDS: u64 = 14_400;
const MANAGED_BY_LABEL: &str = "app.kubernetes.io/managed-by";
const MANAGED_BY_VALUE: &str = "freelens-rust";
const NODE_DEBUG_LABEL: &str = "freelens.dev/node-debug";
const NODE_DEBUG_POD_PREFIX: &str = "freelens-node-debug-";

pub(crate) fn validate_image(image: &str) -> Result<String, ApiError> {
    let image = image.trim();
    if image.is_empty() {
        return Err(util::invalid_argument("debug image is required"));
    }
    if image.len() > 300
        || !image.chars().all(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '/' | '@' | ':' | '+' | '-')
        })
    {
        return Err(util::invalid_argument(
            "debug image must contain only registry/image characters (no spaces or shell syntax)",
        ));
    }
    Ok(image.to_string())
}

pub(crate) fn normalize_ttl(ttl_seconds: Option<u64>) -> u64 {
    ttl_seconds
        .unwrap_or(DEFAULT_TTL_SECONDS)
        .clamp(MIN_TTL_SECONDS, MAX_TTL_SECONDS)
}

/// Build the privileged node-debug Pod manifest. Pure function so the shape
/// (host namespaces, TTL, labels, no SA token) can be unit-tested.
pub(crate) fn build_node_debug_manifest(
    node: &str,
    namespace: &str,
    pod_name: &str,
    image: &str,
    ttl_seconds: u64,
) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": pod_name,
            "namespace": namespace,
            "labels": {
                MANAGED_BY_LABEL: MANAGED_BY_VALUE,
                NODE_DEBUG_LABEL: "true",
            },
            "annotations": {
                "freelens.dev/node": node,
                "freelens.dev/created-by": CLIENT,
                "freelens.dev/ttl-seconds": ttl_seconds.to_string(),
            }
        },
        "spec": {
            "nodeName": node,
            "hostPID": true,
            "hostNetwork": true,
            "hostIPC": true,
            "restartPolicy": "Never",
            "activeDeadlineSeconds": ttl_seconds,
            "automountServiceAccountToken": false,
            "tolerations": [{ "operator": "Exists" }],
            "containers": [{
                "name": "debug",
                "image": image,
                "imagePullPolicy": "IfNotPresent",
                "command": ["sleep", "86400"],
                "stdin": true,
                "tty": true,
                "securityContext": {
                    "privileged": true,
                    "runAsUser": 0
                }
            }]
        }
    })
}

fn generated_pod_name() -> String {
    let id = Uuid::new_v4().simple().to_string();
    format!("{NODE_DEBUG_POD_PREFIX}{}", &id[..8])
}

pub(crate) fn validate_pod_uid(uid: &str) -> Result<String, ApiError> {
    let uid = uid.trim();
    if uid.is_empty()
        || uid.len() > 128
        || !uid
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(util::invalid_argument("node debug pod uid is invalid"));
    }
    Ok(uid.to_string())
}

/// Strong identity check for an approved node-debug Pod: ownership labels,
/// exact UID, scheduled node, host namespaces, no SA token mount, and a
/// privileged `debug` container.
pub(crate) fn pod_matches_node_debug_identity(
    pod: &Pod,
    uid: &str,
    node: &str,
    container: &str,
) -> bool {
    if !is_owned_node_debug_pod(pod) {
        return false;
    }
    if pod.metadata.uid.as_deref() != Some(uid) {
        return false;
    }
    let Some(spec) = pod.spec.as_ref() else {
        return false;
    };
    if spec.node_name.as_deref() != Some(node)
        || spec.host_pid != Some(true)
        || spec.host_network != Some(true)
        || spec.host_ipc != Some(true)
        || spec.automount_service_account_token == Some(true)
    {
        return false;
    }
    spec.containers.iter().any(|candidate| {
        candidate.name == container
            && candidate
                .security_context
                .as_ref()
                .and_then(|context| context.privileged)
                == Some(true)
    })
}

fn kube_api_error(err: kube::Error) -> ApiError {
    freelens_core::CoreError::from(err).into()
}

pub(crate) fn is_owned_node_debug_pod(pod: &Pod) -> bool {
    let Some(labels) = pod.metadata.labels.as_ref() else {
        return false;
    };
    labels.get(MANAGED_BY_LABEL).map(String::as_str) == Some(MANAGED_BY_VALUE)
        && labels.get(NODE_DEBUG_LABEL).map(String::as_str) == Some("true")
}

fn pod_phase(pod: &Pod) -> &str {
    pod.status
        .as_ref()
        .and_then(|status| status.phase.as_deref())
        .unwrap_or("")
}

fn pod_container_ready(pod: &Pod) -> bool {
    pod.status
        .as_ref()
        .and_then(|status| status.container_statuses.as_ref())
        .and_then(|statuses| statuses.first())
        .is_some_and(|status| status.ready)
}

/// Create an approval-gated plan that applies a short-lived privileged debug
/// Pod scheduled on `node`. Nothing is created until the plan is approved and
/// executed through the normal core executor.
#[tauri::command]
pub async fn node_debug_plan(
    context: Option<String>,
    node: String,
    namespace: Option<String>,
    image: Option<String>,
    ttl_seconds: Option<u64>,
) -> ApiResult<ActionPlan> {
    let node = util::validate_token_arg(node.trim(), "node")?;
    let namespace = namespace
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("default")
        .to_string();
    let namespace = util::validate_token_arg(&namespace, "namespace")?;
    let image = validate_image(image.as_deref().unwrap_or(DEFAULT_IMAGE))?;
    let ttl_seconds = normalize_ttl(ttl_seconds);
    let pod_name = generated_pod_name();
    let manifest = build_node_debug_manifest(&node, &namespace, &pod_name, &image, ttl_seconds);

    let session: Session = connect_uncached(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    // Fail early with a clear error if the node does not exist or is not readable.
    let node_descriptor = catalog.resolve("nodes")?;
    let _ = get_resource(&session, &node_descriptor, &node, None, false).await?;
    let plan = plan_change(
        &session,
        &catalog,
        &state_paths(),
        ChangeRequest::Apply { manifest },
        Some(CLIENT.to_string()),
        Some(PLAN_TTL),
        false,
    )
    .await?;
    Ok(plan)
}

/// Wait briefly for an approved debug Pod to become Running and ready so the
/// subsequent `kubectl exec` PTY does not race container startup.
#[tauri::command]
pub async fn node_debug_ready(
    context: Option<String>,
    namespace: String,
    pod: String,
    uid: String,
    node: String,
) -> ApiResult<Value> {
    let namespace = util::validate_token_arg(namespace.trim(), "namespace")?;
    let pod = util::validate_token_arg(pod.trim(), "pod")?;
    let uid = validate_pod_uid(&uid)?;
    let node = util::validate_token_arg(node.trim(), "node")?;
    let session = connect_uncached(context, None).await?;
    let pods: Api<Pod> = Api::namespaced(session.client().clone(), &namespace);
    let mut last_phase = String::new();
    for attempt in 0..40 {
        let Some(current) = pods.get_opt(&pod).await.map_err(kube_api_error)? else {
            return Err(util::not_found(format!("node debug pod {namespace}/{pod}")));
        };
        if !pod_matches_node_debug_identity(&current, &uid, &node, "debug") {
            return Err(util::invalid_argument(
                "refusing to use a Pod whose identity does not match the approved Freelens node-debug Pod",
            ));
        }
        let phase = pod_phase(&current).to_string();
        last_phase = phase.clone();
        match phase.as_str() {
            "Running" if pod_container_ready(&current) => {
                return Ok(json!({"ready": true, "phase": "Running"}));
            }
            "Failed" | "Succeeded" => {
                let reason = current
                    .status
                    .as_ref()
                    .and_then(|status| status.message.clone())
                    .unwrap_or_else(|| format!("pod entered {phase}"));
                return Err(util::other(format!(
                    "node debug pod did not start: {reason}"
                )));
            }
            _ => {}
        }
        if attempt < 39 {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
    Err(util::other(format!(
        "node debug pod did not become ready within 40s (phase: {})",
        if last_phase.is_empty() {
            "unknown"
        } else {
            &last_phase
        }
    )))
}

/// Delete a node-debug Pod created by Freelens, but only if it still carries
/// the ownership labels. Appends a cleanup audit event on success.
#[tauri::command]
pub async fn node_debug_cleanup(
    context: Option<String>,
    namespace: String,
    pod: String,
    uid: String,
    node: String,
) -> ApiResult<Value> {
    let namespace = util::validate_token_arg(namespace.trim(), "namespace")?;
    let pod = util::validate_token_arg(pod.trim(), "pod")?;
    let uid = validate_pod_uid(&uid)?;
    let node = util::validate_token_arg(node.trim(), "node")?;
    let session = connect_uncached(context, None).await?;
    let pods: Api<Pod> = Api::namespaced(session.client().clone(), &namespace);
    let Some(current) = pods.get_opt(&pod).await.map_err(kube_api_error)? else {
        return Ok(json!({"deleted": false, "reason": "not found"}));
    };
    if !pod_matches_node_debug_identity(&current, &uid, &node, "debug") {
        return Err(util::invalid_argument(
            "refusing to delete a Pod whose identity does not match the approved Freelens node-debug Pod",
        ));
    }
    let delete_params = DeleteParams {
        preconditions: Some(Preconditions {
            resource_version: None,
            uid: Some(uid),
        }),
        ..DeleteParams::default()
    };
    pods.delete(&pod, &delete_params)
        .await
        .map_err(kube_api_error)?;
    let mut event = AuditEvent::new("node_debug_cleanup");
    event.client = Some(CLIENT.to_string());
    event.context = Some(session.identity().context.clone());
    event.action = Some("node_debug".to_string());
    event.targets = vec![format!("{namespace}/{pod}")];
    event.outcome = Some("deleted".to_string());
    let _ = append_audit(&state_paths(), &event);
    Ok(json!({"deleted": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_is_privileged_bounded_and_owned() {
        let manifest = build_node_debug_manifest(
            "node-1",
            "default",
            "freelens-node-debug-deadbeef",
            "busybox:1.36",
            1800,
        );
        assert_eq!(
            manifest["metadata"]["labels"][MANAGED_BY_LABEL],
            json!(MANAGED_BY_VALUE)
        );
        assert_eq!(
            manifest["metadata"]["labels"][NODE_DEBUG_LABEL],
            json!("true")
        );
        assert_eq!(manifest["spec"]["nodeName"], json!("node-1"));
        assert_eq!(manifest["spec"]["hostPID"], json!(true));
        assert_eq!(manifest["spec"]["hostNetwork"], json!(true));
        assert_eq!(manifest["spec"]["hostIPC"], json!(true));
        assert_eq!(
            manifest["spec"]["automountServiceAccountToken"],
            json!(false)
        );
        assert_eq!(manifest["spec"]["activeDeadlineSeconds"], json!(1800));
        assert_eq!(manifest["spec"]["restartPolicy"], json!("Never"));
        let container = &manifest["spec"]["containers"][0];
        assert_eq!(container["name"], json!("debug"));
        assert_eq!(container["securityContext"]["privileged"], json!(true));
        assert_eq!(container["securityContext"]["runAsUser"], json!(0));
    }

    #[test]
    fn validates_image_and_ttl() {
        assert!(validate_image("busybox:1.36").is_ok());
        assert!(validate_image("registry.example.com/team/debug:1.2@sha256:abcd").is_ok());
        assert!(validate_image("busybox:1.36; rm -rf /").is_err());
        assert!(validate_image("").is_err());
        assert_eq!(normalize_ttl(None), 1800);
        assert_eq!(normalize_ttl(Some(1)), 300);
        assert_eq!(normalize_ttl(Some(99_999)), 14_400);
    }

    fn sample_pod(uid: &str, node: &str) -> Pod {
        serde_json::from_value(json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": {
                "name": "freelens-node-debug-deadbeef",
                "namespace": "default",
                "uid": uid,
                "labels": {
                    MANAGED_BY_LABEL: MANAGED_BY_VALUE,
                    NODE_DEBUG_LABEL: "true"
                }
            },
            "spec": {
                "nodeName": node,
                "hostPID": true,
                "hostNetwork": true,
                "hostIPC": true,
                "automountServiceAccountToken": false,
                "containers": [{
                    "name": "debug",
                    "image": "busybox:1.36",
                    "securityContext": { "privileged": true, "runAsUser": 0 }
                }]
            }
        }))
        .expect("pod")
    }

    #[test]
    fn identity_requires_uid_node_labels_and_privileged_debug_container() {
        let pod = sample_pod("uid-1", "node-1");
        assert!(pod_matches_node_debug_identity(
            &pod, "uid-1", "node-1", "debug"
        ));
        assert!(!pod_matches_node_debug_identity(
            &pod, "uid-2", "node-1", "debug"
        ));
        assert!(!pod_matches_node_debug_identity(
            &pod, "uid-1", "node-2", "debug"
        ));
        assert!(!pod_matches_node_debug_identity(
            &pod, "uid-1", "node-1", "other"
        ));
        let mut unprivileged = pod.clone();
        let mut pod_spec = unprivileged.spec.take().unwrap();
        pod_spec.containers[0]
            .security_context
            .as_mut()
            .unwrap()
            .privileged = Some(false);
        unprivileged.spec = Some(pod_spec);
        assert!(!pod_matches_node_debug_identity(
            &unprivileged,
            "uid-1",
            "node-1",
            "debug"
        ));
        let mut wrong_label = pod.clone();
        wrong_label
            .metadata
            .labels
            .as_mut()
            .unwrap()
            .remove(NODE_DEBUG_LABEL);
        assert!(!pod_matches_node_debug_identity(
            &wrong_label,
            "uid-1",
            "node-1",
            "debug"
        ));
    }

    #[test]
    fn generated_pod_name_has_expected_prefix() {
        let name = generated_pod_name();
        assert!(name.starts_with(NODE_DEBUG_POD_PREFIX));
        assert_eq!(name.len(), NODE_DEBUG_POD_PREFIX.len() + 8);
    }
}
