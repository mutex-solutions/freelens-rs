//! Connected Kubernetes session: kube client plus pinned context identity.

use std::path::PathBuf;
use std::time::Duration;

use k8s_openapi::api::core::v1::Namespace;
use kube::Client;
use kube::api::Api;
use kube::config::{KubeConfigOptions, Kubeconfig};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::kubeconfig::{context_namespace, find_context, load_kubeconfig, resolve_context_name};

/// Options for opening a cluster session.
#[derive(Debug, Clone, Default)]
pub struct ConnectOptions {
    pub kubeconfig: Option<PathBuf>,
    pub context: Option<String>,
    pub request_timeout: Option<Duration>,
    pub default_namespace: Option<String>,
    pub as_user: Option<String>,
    pub as_group: Vec<String>,
    pub as_uid: Option<String>,
}

/// Stable identity of the current cluster/context, included in results and audit.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct ClusterIdentity {
    pub context: String,
    pub cluster: String,
    pub server: String,
    pub user: Option<String>,
    pub namespace: String,
    pub cluster_uid: Option<String>,
    pub server_version: Option<String>,
    pub principal: Option<String>,
}

/// A live Kubernetes client bound to one kubeconfig context.
#[derive(Clone)]
pub struct Session {
    client: Client,
    identity: ClusterIdentity,
    kubeconfig_path: Option<PathBuf>,
}

impl Session {
    /// Connect to the selected context using the user's kubeconfig chain.
    pub async fn connect(options: &ConnectOptions) -> Result<Self> {
        let kubeconfig = load_kubeconfig(options.kubeconfig.as_deref())?;
        Self::connect_with_kubeconfig(kubeconfig, options).await
    }

    /// Connect using an already-loaded kubeconfig (useful for tests/daemon reuse).
    pub async fn connect_with_kubeconfig(
        kubeconfig: Kubeconfig,
        options: &ConnectOptions,
    ) -> Result<Self> {
        let context_name = resolve_context_name(&kubeconfig, options.context.as_deref())?;
        let ctx = find_context(&kubeconfig, &context_name)?;
        let server = ctx.server.clone().ok_or_else(|| {
            CoreError::InvalidArgument(format!("context {context_name:?} has no cluster server"))
        })?;
        let namespace = options
            .default_namespace
            .clone()
            .or_else(|| context_namespace(&kubeconfig, &context_name))
            .or(ctx.namespace.clone())
            .unwrap_or_else(|| "default".to_string());

        let mut config = kube::Config::from_custom_kubeconfig(
            kubeconfig,
            &KubeConfigOptions {
                context: Some(context_name.clone()),
                ..KubeConfigOptions::default()
            },
        )
        .await?;
        if let Some(timeout) = options.request_timeout {
            config.read_timeout = Some(timeout);
        }
        apply_impersonation_headers(&mut config, options)?;
        let client = Client::try_from(config)?;

        let identity = ClusterIdentity {
            context: context_name,
            cluster: ctx.cluster.clone(),
            server,
            user: ctx.user.clone(),
            namespace,
            cluster_uid: None,
            server_version: None,
            principal: options.as_user.clone().or(ctx.user.clone()),
        };

        Ok(Self {
            client,
            identity,
            kubeconfig_path: options.kubeconfig.clone(),
        })
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn identity(&self) -> &ClusterIdentity {
        &self.identity
    }

    pub fn identity_mut(&mut self) -> &mut ClusterIdentity {
        &mut self.identity
    }

    pub fn default_namespace(&self) -> &str {
        &self.identity.namespace
    }

    pub fn kubeconfig_path(&self) -> Option<&PathBuf> {
        self.kubeconfig_path.as_ref()
    }

    /// Effective namespace for a request: `None` for all namespaces, otherwise explicit or default.
    pub fn namespace_for(&self, namespace: Option<&str>, all_namespaces: bool) -> Option<String> {
        if all_namespaces {
            None
        } else {
            Some(
                namespace
                    .filter(|ns| !ns.is_empty())
                    .unwrap_or(self.default_namespace())
                    .to_string(),
            )
        }
    }

    /// Ask the API server for its version (best-effort reference data).
    pub async fn server_version(&self) -> Result<String> {
        let info = self.client.apiserver_version().await?;
        Ok(if info.git_version.is_empty() {
            format!("{}.{}", info.major, info.minor)
        } else {
            info.git_version
        })
    }

    /// Return the `kube-system` namespace UID as a stable cluster identifier, if readable.
    pub async fn cluster_uid(&self) -> Result<Option<String>> {
        let api: Api<Namespace> = Api::all(self.client.clone());
        match api.get_opt("kube-system").await {
            Ok(Some(ns)) => Ok(ns.metadata.uid.clone()),
            Ok(None) => Ok(None),
            Err(kube::Error::Api(status))
                if status.code == 403
                    || status.code == 404
                    || status.is_forbidden()
                    || status.is_not_found() =>
            {
                Ok(None)
            }
            Err(err) => Err(CoreError::from(err)),
        }
    }

    /// Populate server version and cluster UID into the pinned identity.
    pub async fn enrich_identity(&mut self) {
        if self.identity.server_version.is_none()
            && let Ok(version) = self.server_version().await
        {
            self.identity.server_version = Some(version);
        }
        if self.identity.cluster_uid.is_none()
            && let Ok(uid) = self.cluster_uid().await
        {
            self.identity.cluster_uid = uid;
        }
    }
}

fn apply_impersonation_headers(config: &mut kube::Config, options: &ConnectOptions) -> Result<()> {
    use http::header::{HeaderName, HeaderValue};

    fn push(config: &mut kube::Config, name: HeaderName, value: &str) -> Result<()> {
        let value = HeaderValue::from_str(value).map_err(|err| {
            CoreError::InvalidArgument(format!("invalid impersonation header: {err}"))
        })?;
        config.headers.push((name, value));
        Ok(())
    }

    if let Some(user) = options.as_user.as_deref().filter(|u| !u.is_empty()) {
        push(config, HeaderName::from_static("impersonate-user"), user)?;
    }
    for group in options.as_group.iter().filter(|g| !g.is_empty()) {
        push(config, HeaderName::from_static("impersonate-group"), group)?;
    }
    if let Some(uid) = options.as_uid.as_deref().filter(|u| !u.is_empty()) {
        push(config, HeaderName::from_static("impersonate-uid"), uid)?;
    }
    Ok(())
}
