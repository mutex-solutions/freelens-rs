//! RBAC preflight checks using SelfSubjectAccessReview.

use k8s_openapi::api::authorization::v1::{
    ResourceAttributes, SelfSubjectAccessReview, SelfSubjectAccessReviewSpec,
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, PostParams};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::catalog::ResourceCatalog;
use crate::error::{CoreError, Result};
use crate::session::Session;

/// Access-review query.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CanIRequest {
    pub verb: String,
    pub resource: String,
    pub subresource: Option<String>,
    pub group: Option<String>,
    pub version: Option<String>,
    pub namespace: Option<String>,
    pub name: Option<String>,
    pub all_namespaces: bool,
}

/// Access-review answer.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CanIResult {
    pub allowed: bool,
    pub denied: bool,
    pub reason: Option<String>,
    pub evaluation_error: Option<String>,
    pub verb: String,
    pub resource: String,
    pub subresource: Option<String>,
    pub group: Option<String>,
    pub namespace: Option<String>,
    pub name: Option<String>,
}

/// Ask the API server whether the current user can perform an action.
pub async fn can_i(
    session: &Session,
    catalog: Option<&ResourceCatalog>,
    request: &CanIRequest,
) -> Result<CanIResult> {
    let (base, sub_from_uri) = match request.resource.split_once('/') {
        Some((base, sub)) => (base.to_string(), Some(sub.to_string())),
        None => (request.resource.clone(), None),
    };
    let resource = base;
    let mut subresource = request.subresource.clone();
    if subresource.is_none() {
        subresource = sub_from_uri;
    }

    let mut group = request.group.clone();
    let mut version = request.version.clone();
    let mut namespaced = true;
    let mut canonical_resource = resource.clone();

    if let Some(catalog) = catalog
        && let Ok(descriptor) = catalog.resolve(&resource)
    {
        canonical_resource = descriptor.plural.clone();
        if group.is_none() {
            group = Some(descriptor.group.clone());
        }
        if version.is_none() {
            version = Some(descriptor.version.clone());
        }
        namespaced = descriptor.namespaced;
    }

    let namespace = if namespaced {
        if request.all_namespaces {
            None
        } else {
            session.namespace_for(request.namespace.as_deref(), false)
        }
    } else {
        None
    };

    let review = SelfSubjectAccessReview {
        metadata: ObjectMeta::default(),
        spec: SelfSubjectAccessReviewSpec {
            resource_attributes: Some(ResourceAttributes {
                verb: Some(request.verb.clone()),
                resource: Some(canonical_resource.clone()),
                subresource: subresource.clone(),
                group,
                version,
                namespace: namespace.clone(),
                name: request.name.clone(),
                ..ResourceAttributes::default()
            }),
            non_resource_attributes: None,
        },
        status: None,
    };

    let api: Api<SelfSubjectAccessReview> = Api::all(session.client().clone());
    let created = api
        .create(&PostParams::default(), &review)
        .await
        .map_err(|err| match err {
            kube::Error::Api(status) if status.is_not_found() || status.code == 404 => {
                CoreError::Unsupported(
                    "SelfSubjectAccessReview API (authorization.k8s.io/v1) is not available"
                        .to_string(),
                )
            }
            other => CoreError::from(other),
        })?;

    let status = created.status.ok_or_else(|| {
        CoreError::Other("SelfSubjectAccessReview returned no status".to_string())
    })?;
    Ok(CanIResult {
        allowed: status.allowed,
        denied: status.denied.unwrap_or(!status.allowed),
        reason: status.reason,
        evaluation_error: status.evaluation_error,
        verb: request.verb.clone(),
        resource: canonical_resource,
        subresource,
        group: request.group.clone(),
        namespace,
        name: request.name.clone(),
    })
}
