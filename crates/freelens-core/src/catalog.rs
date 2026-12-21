//! API discovery and resource-name resolution (built-ins, CRDs, short names).

use kube::discovery::{Discovery, Scope, verbs};
use kube::{Client, api::ApiResource};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Common kubectl short names mapped to plural resource names.
const SHORT_NAMES: &[(&str, &str)] = &[
    ("po", "pods"),
    ("pod", "pods"),
    ("deploy", "deployments"),
    ("rs", "replicasets"),
    ("sts", "statefulsets"),
    ("ds", "daemonsets"),
    ("rc", "replicationcontrollers"),
    ("cj", "cronjobs"),
    ("job", "jobs"),
    ("svc", "services"),
    ("ep", "endpoints"),
    ("eps", "endpointslices"),
    ("ing", "ingresses"),
    ("ingclass", "ingressclasses"),
    ("netpol", "networkpolicies"),
    ("np", "networkpolicies"),
    ("cm", "configmaps"),
    ("secret", "secrets"),
    ("sec", "secrets"),
    ("ns", "namespaces"),
    ("no", "nodes"),
    ("node", "nodes"),
    ("ev", "events"),
    ("pvc", "persistentvolumeclaims"),
    ("pv", "persistentvolumes"),
    ("sc", "storageclasses"),
    ("sa", "serviceaccounts"),
    ("role", "roles"),
    ("rb", "rolebindings"),
    ("cr", "clusterroles"),
    ("crb", "clusterrolebindings"),
    ("crd", "customresourcedefinitions"),
    ("hpa", "horizontalpodautoscalers"),
    ("vpa", "verticalpodautoscalers"),
    ("pdb", "poddisruptionbudgets"),
    ("quota", "resourcequotas"),
    ("limitrange", "limitranges"),
    ("pc", "priorityclasses"),
    ("csr", "certificatesigningrequests"),
    ("va", "volumeattachments"),
    ("vol", "persistentvolumes"),
];

/// Descriptor for one discovered API resource at its preferred version.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct ResourceDescriptor {
    pub api_version: String,
    pub group: String,
    pub version: String,
    pub kind: String,
    pub plural: String,
    pub namespaced: bool,
    pub verbs: Vec<String>,
    pub short_names: Vec<String>,
}

impl ResourceDescriptor {
    pub fn api_resource(&self) -> ApiResource {
        ApiResource {
            group: self.group.clone(),
            version: self.version.clone(),
            api_version: self.api_version.clone(),
            kind: self.kind.clone(),
            plural: self.plural.clone(),
        }
    }

    pub fn supports(&self, verb: &str) -> bool {
        self.verbs.iter().any(|v| v == verb)
    }

    pub fn supports_list(&self) -> bool {
        self.supports(verbs::LIST)
    }

    pub fn supports_get(&self) -> bool {
        self.supports(verbs::GET)
    }
}

/// All resources discovered from a cluster (one entry per preferred kind).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResourceCatalog {
    pub resources: Vec<ResourceDescriptor>,
}

impl ResourceCatalog {
    /// Run API discovery against the cluster. Prefers aggregated discovery (2 requests),
    /// falling back to per-group discovery for older servers.
    pub async fn discover(client: &Client) -> Result<Self> {
        let discovery = match Discovery::new(client.clone())
            .exclude(&[])
            .run_aggregated()
            .await
        {
            Ok(discovery) => discovery,
            Err(err) if crate::error::is_auth_kube_error(&err) => return Err(err.into()),
            Err(_) => Discovery::new(client.clone()).run().await?,
        };

        let mut resources = Vec::new();
        for group in discovery.groups_alphabetical() {
            for (ar, caps) in group.recommended_resources() {
                if ar.plural.contains('/') {
                    continue;
                }
                let short_names: Vec<String> = SHORT_NAMES
                    .iter()
                    .filter(|(_, plural)| *plural == ar.plural)
                    .map(|(short, _)| (*short).to_string())
                    .collect();
                resources.push(ResourceDescriptor {
                    api_version: ar.api_version.clone(),
                    group: ar.group.clone(),
                    version: ar.version.clone(),
                    kind: ar.kind.clone(),
                    plural: ar.plural.clone(),
                    namespaced: matches!(caps.scope, Scope::Namespaced),
                    verbs: caps.operations.clone(),
                    short_names,
                });
            }
        }
        resources.sort_by(|a, b| {
            resource_priority(a)
                .cmp(&resource_priority(b))
                .then_with(|| a.group.cmp(&b.group))
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| a.api_version.cmp(&b.api_version))
        });
        Ok(Self { resources })
    }

    /// Resolve a user resource query: plural, kind, short name, with optional
    /// `resource.group` or `group/version/resource` qualification.
    pub fn resolve(&self, query: &str) -> Result<ResourceDescriptor> {
        let query = query.trim();
        if query.is_empty() {
            return Err(CoreError::InvalidArgument(
                "empty resource type".to_string(),
            ));
        }

        let (base, qualifier): (&str, Option<&str>) =
            if let Some((gv, name)) = query.rsplit_once('/') {
                (name, Some(gv))
            } else if let Some((name, group)) = query.split_once('.') {
                if !group.is_empty() && !name.is_empty() {
                    (name, Some(group))
                } else {
                    (query, None)
                }
            } else {
                (query, None)
            };

        let lower = base.to_ascii_lowercase();
        let mut candidates: Vec<&ResourceDescriptor> = self
            .resources
            .iter()
            .filter(|r| {
                let name_match = r.plural.eq_ignore_ascii_case(&lower)
                    || r.kind.eq_ignore_ascii_case(&lower)
                    || r.plural.eq_ignore_ascii_case(base)
                    || r.kind.eq_ignore_ascii_case(base)
                    || r.short_names.iter().any(|s| s.eq_ignore_ascii_case(&lower));
                if !name_match {
                    return false;
                }
                match qualifier {
                    Some(q) => {
                        r.group.eq_ignore_ascii_case(q)
                            || r.api_version.eq_ignore_ascii_case(q)
                            || (q.eq_ignore_ascii_case("v1")
                                && r.group.is_empty()
                                && r.version == "v1")
                    }
                    None => true,
                }
            })
            .collect();

        candidates.sort_by(|a, b| {
            resource_priority(a)
                .cmp(&resource_priority(b))
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| a.group.cmp(&b.group))
        });
        candidates
            .into_iter()
            .next()
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("resource type {query:?}")))
    }

    /// Filter resources by substring across kind/plural/group/short names.
    pub fn search(&self, needle: &str) -> Vec<ResourceDescriptor> {
        let n = needle.trim().to_ascii_lowercase();
        if n.is_empty() {
            return self.resources.clone();
        }
        self.resources
            .iter()
            .filter(|r| {
                r.kind.to_ascii_lowercase().contains(&n)
                    || r.plural.to_ascii_lowercase().contains(&n)
                    || r.group.to_ascii_lowercase().contains(&n)
                    || r.short_names
                        .iter()
                        .any(|s| s.to_ascii_lowercase().contains(&n))
            })
            .cloned()
            .collect()
    }

    /// Resource kinds relevant to top-level cluster health summaries.
    pub fn resolve_known(&self, plural: &str) -> Option<ResourceDescriptor> {
        self.resolve(plural).ok()
    }
}

fn resource_priority(resource: &ResourceDescriptor) -> u8 {
    match resource.group.as_str() {
        "" => 0,
        "apps" => 1,
        "batch" => 2,
        "networking.k8s.io" => 3,
        "rbac.authorization.k8s.io" => 4,
        "apiextensions.k8s.io" => 5,
        "metrics.k8s.io" => 6,
        "events.k8s.io" => 7,
        _ => 10,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(
        group: &str,
        version: &str,
        kind: &str,
        plural: &str,
        namespaced: bool,
    ) -> ResourceDescriptor {
        let api_version = if group.is_empty() {
            version.to_string()
        } else {
            format!("{group}/{version}")
        };
        ResourceDescriptor {
            api_version,
            group: group.to_string(),
            version: version.to_string(),
            kind: kind.to_string(),
            plural: plural.to_string(),
            namespaced,
            verbs: vec!["get".to_string(), "list".to_string()],
            short_names: SHORT_NAMES
                .iter()
                .filter(|(_, p)| *p == plural)
                .map(|(s, _)| (*s).to_string())
                .collect(),
        }
    }

    fn catalog() -> ResourceCatalog {
        ResourceCatalog {
            resources: vec![
                descriptor("", "v1", "Pod", "pods", true),
                descriptor("", "v1", "Event", "events", true),
                descriptor("events.k8s.io", "v1", "Event", "events", true),
                descriptor("apps", "v1", "Deployment", "deployments", true),
                descriptor("", "v1", "Node", "nodes", false),
            ],
        }
    }

    #[test]
    fn resolves_plural_kind_and_short_names() {
        let catalog = catalog();
        assert_eq!(catalog.resolve("pods").unwrap().kind, "Pod");
        assert_eq!(catalog.resolve("Pod").unwrap().plural, "pods");
        assert_eq!(catalog.resolve("po").unwrap().kind, "Pod");
        assert_eq!(catalog.resolve("deploy").unwrap().kind, "Deployment");
        assert_eq!(
            catalog.resolve("deployments.apps").unwrap().kind,
            "Deployment"
        );
        assert_eq!(
            catalog.resolve("apps/v1/deployments").unwrap().kind,
            "Deployment"
        );
        assert_eq!(catalog.resolve("events").unwrap().group, "");
        assert_eq!(
            catalog.resolve("events.events.k8s.io").unwrap().group,
            "events.k8s.io"
        );
        assert!(matches!(
            catalog.resolve("does-not-exist"),
            Err(CoreError::NotFound(_))
        ));
    }

    #[test]
    fn search_matches_kind_plural_and_group() {
        let catalog = catalog();
        let hits = catalog.search("deploy");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, "Deployment");
        assert_eq!(catalog.search("").len(), 5);
    }
}
