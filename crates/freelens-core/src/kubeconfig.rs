//! Kubeconfig loading and context/catalog inspection.

use std::path::Path;

use kube::config::Kubeconfig;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Public description of a kubeconfig context and its cluster/user endpoints.
/// Never includes credentials, tokens or certificate/key material.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct ContextInfo {
    pub name: String,
    pub cluster: String,
    pub user: Option<String>,
    pub namespace: Option<String>,
    pub server: Option<String>,
    pub current: bool,
    /// Human-friendly context label for managed/imported kubeconfigs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Source file label for managed/imported kubeconfigs (never a full path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// True for private attached kubeconfigs managed by the desktop app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<bool>,
}

/// Load a kubeconfig from an explicit path or from `$KUBECONFIG` / `~/.kube/config`.
pub fn load_kubeconfig(explicit: Option<&Path>) -> Result<Kubeconfig> {
    match explicit {
        Some(path) => Kubeconfig::read_from(path).map_err(CoreError::from),
        None => Kubeconfig::read().map_err(CoreError::from),
    }
}

/// List every context in a kubeconfig with its cluster server (no secrets).
pub fn list_contexts(kubeconfig: &Kubeconfig) -> Vec<ContextInfo> {
    let current = kubeconfig.current_context.as_deref();
    kubeconfig
        .contexts
        .iter()
        .filter_map(|named| {
            let ctx = named.context.as_ref()?;
            let server = kubeconfig
                .clusters
                .iter()
                .find(|c| c.name == ctx.cluster)
                .and_then(|c| c.cluster.as_ref())
                .and_then(|c| c.server.clone());
            Some(ContextInfo {
                name: named.name.clone(),
                cluster: ctx.cluster.clone(),
                user: ctx.user.clone(),
                namespace: ctx.namespace.clone(),
                server,
                current: current == Some(named.name.as_str()),
                display_name: None,
                source: None,
                managed: None,
            })
        })
        .collect()
}

/// Find one context by name.
pub fn find_context(kubeconfig: &Kubeconfig, name: &str) -> Result<ContextInfo> {
    list_contexts(kubeconfig)
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| CoreError::NotFound(format!("context {name:?}")))
}

/// Current context name from the kubeconfig, if set.
pub fn current_context_name(kubeconfig: &Kubeconfig) -> Option<String> {
    kubeconfig.current_context.clone()
}

/// Resolve the context name to use: explicit flag wins, then current-context.
pub fn resolve_context_name<'a>(
    kubeconfig: &'a Kubeconfig,
    explicit: Option<&'a str>,
) -> Result<String> {
    if let Some(name) = explicit {
        if kubeconfig.contexts.iter().any(|c| c.name == name) {
            return Ok(name.to_string());
        }
        return Err(CoreError::NotFound(format!("context {name:?}")));
    }
    kubeconfig.current_context.clone().ok_or_else(|| {
        CoreError::InvalidArgument("no current-context set in kubeconfig".to_string())
    })
}

/// Return the default namespace for a context.
pub fn context_namespace(kubeconfig: &Kubeconfig, context: &str) -> Option<String> {
    kubeconfig
        .contexts
        .iter()
        .find(|c| c.name == context)
        .and_then(|c| c.context.as_ref())
        .and_then(|c| c.namespace.clone())
        .filter(|ns| !ns.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
apiVersion: v1
kind: Config
current-context: dev
clusters:
- name: dev-cluster
  cluster:
    server: https://dev.example.invalid:6443
- name: prod-cluster
  cluster:
    server: https://prod.example.invalid:6443
users:
- name: dev-user
  user:
    token: not-a-real-token
- name: prod-user
  user:
    token: not-a-real-token
contexts:
- name: dev
  context:
    cluster: dev-cluster
    user: dev-user
    namespace: development
- name: prod
  context:
    cluster: prod-cluster
    user: prod-user
"#;

    fn sample_file() -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(file.path(), SAMPLE).expect("write kubeconfig");
        file
    }

    #[test]
    fn lists_contexts_without_secrets() {
        let file = sample_file();
        let kubeconfig = load_kubeconfig(Some(file.path())).expect("load kubeconfig");
        let contexts = list_contexts(&kubeconfig);
        assert_eq!(contexts.len(), 2);
        let dev = contexts
            .iter()
            .find(|c| c.name == "dev")
            .expect("dev context");
        assert!(dev.current);
        assert_eq!(dev.namespace.as_deref(), Some("development"));
        assert_eq!(
            dev.server.as_deref(),
            Some("https://dev.example.invalid:6443")
        );
        let json = serde_json::to_string(&contexts).expect("serialize");
        assert!(!json.contains("not-a-real-token"));
    }

    #[test]
    fn resolves_context_names() {
        let file = sample_file();
        let kubeconfig = load_kubeconfig(Some(file.path())).expect("load kubeconfig");
        assert_eq!(
            resolve_context_name(&kubeconfig, None).expect("current"),
            "dev"
        );
        assert_eq!(
            resolve_context_name(&kubeconfig, Some("prod")).expect("explicit"),
            "prod"
        );
        assert!(matches!(
            resolve_context_name(&kubeconfig, Some("missing")),
            Err(CoreError::NotFound(_))
        ));
        assert_eq!(
            context_namespace(&kubeconfig, "dev").as_deref(),
            Some("development")
        );
        assert_eq!(context_namespace(&kubeconfig, "prod"), None);
        assert_eq!(
            find_context(&kubeconfig, "prod").expect("prod").cluster,
            "prod-cluster"
        );
    }
}
