//! Dynamic Kubernetes resource access (list/get) shared by CLI, TUI and MCP.

use k8s_openapi::apimachinery::pkg::apis::meta::v1::ListMeta;
use kube::api::{Api, DynamicObject, ListParams};
use kube::core::{ObjectList, TypeMeta};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::{ResourceCatalog, ResourceDescriptor};
use crate::error::{CoreError, Result};
use crate::session::Session;

/// Query parameters for listing resources.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ResourceQuery {
    pub label_selector: Option<String>,
    pub field_selector: Option<String>,
    pub limit: Option<u32>,
    pub continue_token: Option<String>,
}

/// Raw list result plus pagination metadata.
#[derive(Debug, Clone)]
pub struct ResourceList {
    pub descriptor: ResourceDescriptor,
    pub list: ObjectList<DynamicObject>,
    pub truncated: bool,
    pub continue_token: Option<String>,
}

impl ResourceList {
    pub fn items(&self) -> &[DynamicObject] {
        &self.list.items
    }

    pub fn list_meta(&self) -> &ListMeta {
        &self.list.metadata
    }

    /// Faithful Kubernetes `List` JSON shape (matching `kubectl get -o json`).
    pub fn to_value(&self) -> Result<Value> {
        let items: Vec<Value> = self
            .list
            .items
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<_, _>>()?;
        Ok(serde_json::json!({
            "apiVersion": "v1",
            "kind": "List",
            "metadata": self.list.metadata,
            "items": items,
        }))
    }
}

/// Build an `Api<DynamicObject>` for a resource descriptor and namespace selection.
/// Passing `namespace = None` means all namespaces.
pub fn api_for(
    session: &Session,
    resource: &ResourceDescriptor,
    namespace: Option<&str>,
) -> Api<DynamicObject> {
    let api_resource = resource.api_resource();
    if resource.namespaced {
        match namespace {
            Some(ns) if !ns.is_empty() => {
                Api::namespaced_with(session.client().clone(), ns, &api_resource)
            }
            _ => Api::all_with(session.client().clone(), &api_resource),
        }
    } else {
        Api::all_with(session.client().clone(), &api_resource)
    }
}

/// List resources of a kind, in one namespace (resolved) or all namespaces.
pub async fn list_resources(
    session: &Session,
    resource: &ResourceDescriptor,
    namespace: Option<&str>,
    query: &ResourceQuery,
) -> Result<ResourceList> {
    if !resource.supports_list() {
        return Err(CoreError::Unsupported(format!(
            "resource {} does not support list",
            resource.plural
        )));
    }

    let api = api_for(session, resource, namespace);
    let mut lp = ListParams::default();
    if let Some(selector) = &query.label_selector
        && !selector.is_empty()
    {
        lp.label_selector = Some(selector.clone());
    }
    if let Some(selector) = &query.field_selector
        && !selector.is_empty()
    {
        lp.field_selector = Some(selector.clone());
    }
    if let Some(limit) = query.limit {
        lp.limit = Some(limit);
    }
    if let Some(token) = &query.continue_token
        && !token.is_empty()
    {
        lp.continue_token = Some(token.clone());
    }

    let mut list = api.list(&lp).await?;
    // Kubernetes list responses omit apiVersion/kind on each item; restore them
    // from discovery so summaries, events and raw JSON output carry the type.
    for item in &mut list.items {
        if item.types.is_none() {
            item.types = Some(TypeMeta {
                api_version: resource.api_version.clone(),
                kind: resource.kind.clone(),
            });
        }
    }
    let continue_token = list.metadata.continue_.clone().filter(|t| !t.is_empty());
    let truncated = continue_token.is_some();
    Ok(ResourceList {
        descriptor: resource.clone(),
        list,
        truncated,
        continue_token,
    })
}

/// Fetch a single resource by name.
pub async fn get_resource(
    session: &Session,
    resource: &ResourceDescriptor,
    name: &str,
    namespace: Option<&str>,
    all_namespaces: bool,
) -> Result<DynamicObject> {
    if name.is_empty() {
        return Err(CoreError::InvalidArgument(
            "resource name is required".to_string(),
        ));
    }
    if !resource.supports_get() {
        return Err(CoreError::Unsupported(format!(
            "resource {} does not support get",
            resource.plural
        )));
    }

    let api: Api<DynamicObject> = if resource.namespaced {
        if all_namespaces {
            return Err(CoreError::InvalidArgument(format!(
                "{} is namespace-scoped; specify a namespace instead of --all-namespaces",
                resource.plural
            )));
        }
        let ns = session
            .namespace_for(namespace, false)
            .ok_or_else(|| CoreError::InvalidArgument("namespace required".to_string()))?;
        let ar = resource.api_resource();
        Api::namespaced_with(session.client().clone(), &ns, &ar)
    } else {
        Api::all_with(session.client().clone(), &resource.api_resource())
    };

    match api.get(name).await {
        Ok(mut object) => {
            if object.types.is_none() {
                object.types = Some(TypeMeta {
                    api_version: resource.api_version.clone(),
                    kind: resource.kind.clone(),
                });
            }
            Ok(object)
        }
        Err(kube::Error::Api(status)) if status.is_not_found() || status.code == 404 => {
            Err(CoreError::NotFound(format!("{} {name:?}", resource.kind)))
        }
        Err(err) => Err(CoreError::from(err)),
    }
}

/// Fetch a single resource if it exists; returns `Ok(None)` on 404.
pub async fn get_resource_opt(
    session: &Session,
    resource: &ResourceDescriptor,
    name: &str,
    namespace: Option<&str>,
    all_namespaces: bool,
) -> Result<Option<DynamicObject>> {
    match get_resource(session, resource, name, namespace, all_namespaces).await {
        Ok(object) => Ok(Some(object)),
        Err(CoreError::NotFound(_)) => Ok(None),
        Err(CoreError::Kube(kube::Error::Api(status)))
            if status.is_not_found() || status.code == 404 =>
        {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// Serialize a resource to a JSON value (faithful API shape).
pub fn resource_value(object: &DynamicObject) -> Result<Value> {
    Ok(serde_json::to_value(object)?)
}

/// Resolve a resource descriptor and return it with the effective namespace.
pub fn resolve_with_namespace(
    session: &Session,
    catalog: &ResourceCatalog,
    kind_query: &str,
    namespace: Option<&str>,
    all_namespaces: bool,
) -> Result<(ResourceDescriptor, Option<String>)> {
    let descriptor = catalog.resolve(kind_query)?;
    if !descriptor.namespaced {
        return Ok((descriptor, None));
    }
    Ok((descriptor, session.namespace_for(namespace, all_namespaces)))
}
