//! resource templates: built-in YAML templates plus user templates.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use freelens_core::{CoreError, StatePaths, write_private_file};
use serde_json::{Value, json};

use crate::commands::{ApiError, ApiResult, util};

const MAX_TEMPLATE_BYTES: usize = 256 * 1024;
const MAX_SCAN_DEPTH: usize = 8;

fn builtin_templates() -> Vec<Value> {
    let entries: [(&str, &str, &str, &str, &str); 16] = [
        (
            "pod",
            "Pod",
            "Workloads",
            "A single container pod with labels.",
            r#"apiVersion: v1
kind: Pod
metadata:
  name: example-pod
  labels:
    app: example
spec:
  containers:
    - name: app
      image: nginx:1.27
      ports:
        - containerPort: 80
"#,
        ),
        (
            "deployment",
            "Deployment",
            "Workloads",
            "A stateless Deployment with one replica.",
            r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: example-deployment
  labels:
    app: example
spec:
  replicas: 1
  selector:
    matchLabels:
      app: example
  template:
    metadata:
      labels:
        app: example
    spec:
      containers:
        - name: app
          image: nginx:1.27
          ports:
            - containerPort: 80
"#,
        ),
        (
            "service",
            "Service",
            "Networking",
            "A ClusterIP Service targeting the example app.",
            r#"apiVersion: v1
kind: Service
metadata:
  name: example-service
spec:
  type: ClusterIP
  selector:
    app: example
  ports:
    - name: http
      port: 80
      targetPort: 80
      protocol: TCP
"#,
        ),
        (
            "configmap",
            "ConfigMap",
            "Config",
            "A ConfigMap with key/value data.",
            r#"apiVersion: v1
kind: ConfigMap
metadata:
  name: example-config
data:
  APP_ENV: production
  LOG_LEVEL: info
"#,
        ),
        (
            "secret",
            "Secret",
            "Config",
            "An Opaque Secret using stringData.",
            r#"apiVersion: v1
kind: Secret
metadata:
  name: example-secret
type: Opaque
stringData:
  username: replace-me
  password: replace-me
"#,
        ),
        (
            "ingress",
            "Ingress",
            "Networking",
            "An Ingress routing a host to the example Service.",
            r#"apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: example-ingress
spec:
  rules:
    - host: example.example.com
      http:
        paths:
          - path: /
            pathType: Prefix
            backend:
              service:
                name: example-service
                port:
                  number: 80
"#,
        ),
        (
            "job",
            "Job",
            "Workloads",
            "A one-shot Job that runs a command once.",
            r#"apiVersion: batch/v1
kind: Job
metadata:
  name: example-job
spec:
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: job
          image: busybox:1.36
          command: ["sh", "-c", "echo hello"]
"#,
        ),
        (
            "cronjob",
            "CronJob",
            "Workloads",
            "A CronJob running every five minutes.",
            r#"apiVersion: batch/v1
kind: CronJob
metadata:
  name: example-cronjob
spec:
  schedule: "*/5 * * * *"
  jobTemplate:
    spec:
      template:
        spec:
          restartPolicy: OnFailure
          containers:
            - name: job
              image: busybox:1.36
              command: ["sh", "-c", "echo tick"]
"#,
        ),
        (
            "namespace",
            "Namespace",
            "Cluster",
            "A Namespace resource.",
            r#"apiVersion: v1
kind: Namespace
metadata:
  name: example-namespace
"#,
        ),
        (
            "role",
            "Role",
            "Access",
            "A namespaced Role with read access to pods.",
            r#"apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: example-role
rules:
  - apiGroups: [""]
    resources: ["pods"]
    verbs: ["get", "list", "watch"]
"#,
        ),
        (
            "rolebinding",
            "RoleBinding",
            "Access",
            "Bind the example Role to a ServiceAccount.",
            r#"apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: example-rolebinding
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: Role
  name: example-role
subjects:
  - kind: ServiceAccount
    name: example-sa
    namespace: default
"#,
        ),
        (
            "serviceaccount",
            "ServiceAccount",
            "Access",
            "A ServiceAccount for workloads.",
            r#"apiVersion: v1
kind: ServiceAccount
metadata:
  name: example-sa
"#,
        ),
        (
            "pvc",
            "PVC",
            "Storage",
            "A PersistentVolumeClaim requesting 1Gi.",
            r#"apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: example-pvc
spec:
  accessModes:
    - ReadWriteOnce
  resources:
    requests:
      storage: 1Gi
"#,
        ),
        (
            "storageclass",
            "StorageClass",
            "Storage",
            "A StorageClass template with delayed binding.",
            r#"apiVersion: storage.k8s.io/v1
kind: StorageClass
metadata:
  name: example-storageclass
provisioner: kubernetes.io/no-provisioner
volumeBindingMode: WaitForFirstConsumer
reclaimPolicy: Delete
"#,
        ),
        (
            "hpa",
            "HPA",
            "Autoscaling",
            "A HorizontalPodAutoscaler scaling on CPU.",
            r#"apiVersion: autoscaling/v2
kind: HorizontalPodAutoscaler
metadata:
  name: example-hpa
spec:
  scaleTargetRef:
    apiVersion: apps/v1
    kind: Deployment
    name: example-deployment
  minReplicas: 1
  maxReplicas: 3
  metrics:
    - type: Resource
      resource:
        name: cpu
        target:
          type: Utilization
          averageUtilization: 80
"#,
        ),
        (
            "networkpolicy",
            "NetworkPolicy",
            "Networking",
            "A default-deny ingress NetworkPolicy for example pods.",
            r#"apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: example-networkpolicy
spec:
  podSelector:
    matchLabels:
      app: example
  policyTypes:
    - Ingress
  ingress: []
"#,
        ),
    ];
    entries
        .into_iter()
        .map(|(id, name, category, description, yaml)| {
            json!({
                "id": id,
                "name": name,
                "category": category,
                "description": description,
                "yaml": yaml,
            })
        })
        .collect()
}

pub(crate) fn template_dirs() -> (PathBuf, PathBuf) {
    let state_dir = StatePaths::from_env().root.join("templates");
    let config_dir = util::config_root().join("templates");
    (state_dir, config_dir)
}

fn validate_template_yaml(yaml: &str) -> Result<(), ApiError> {
    if yaml.trim().is_empty() {
        return Err(util::invalid_argument("template YAML must not be empty"));
    }
    if yaml.len() > MAX_TEMPLATE_BYTES {
        return Err(util::invalid_argument(format!(
            "template YAML must be at most {MAX_TEMPLATE_BYTES} bytes"
        )));
    }
    let value: Value = serde_yaml_ng::from_str(yaml).map_err(CoreError::from)?;
    if !value.is_object() {
        return Err(util::invalid_argument(
            "template YAML must be a mapping/object",
        ));
    }
    Ok(())
}

fn scan_templates_dir(
    base_root: &Path,
    dir: &Path,
    depth: usize,
    canonical_root: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<Value>,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "freelens-desktop: could not read templates directory {}: {err}",
                    dir.display()
                );
            }
            return;
        }
    };
    let mut children: Vec<fs::DirEntry> = entries.flatten().collect();
    children.sort_by_key(|entry| entry.file_name());
    for entry in children {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            scan_templates_dir(base_root, &path, depth + 1, canonical_root, seen, out);
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(extension.as_str(), "yaml" | "yml" | "json") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() > MAX_TEMPLATE_BYTES as u64 {
            eprintln!(
                "freelens-desktop: skipping template {}: exceeds {MAX_TEMPLATE_BYTES} bytes",
                path.display()
            );
            continue;
        }
        let canonical = match fs::canonicalize(&path) {
            Ok(canonical) => canonical,
            Err(_) => continue,
        };
        if !canonical.starts_with(canonical_root) {
            eprintln!(
                "freelens-desktop: skipping template {}: escapes templates directory",
                path.display()
            );
            continue;
        }
        let content = match fs::read_to_string(&canonical) {
            Ok(content) => content,
            Err(err) => {
                eprintln!(
                    "freelens-desktop: skipping template {}: {err}",
                    path.display()
                );
                continue;
            }
        };
        match serde_yaml_ng::from_str::<Value>(&content) {
            Ok(Value::Object(_)) => {}
            Ok(_) => {
                eprintln!(
                    "freelens-desktop: skipping template {}: not a YAML mapping",
                    path.display()
                );
                continue;
            }
            Err(err) => {
                eprintln!(
                    "freelens-desktop: skipping invalid template {}: {err}",
                    path.display()
                );
                continue;
            }
        }
        let rel = path.strip_prefix(base_root).unwrap_or(&path);
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("template")
            .to_string();
        let mut rel_no_ext = rel.to_path_buf();
        rel_no_ext.set_extension("");
        let rel_id = rel_no_ext.to_string_lossy().replace('\\', "/");
        let id = format!("user:{rel_id}");
        if !seen.insert(id.clone()) {
            continue;
        }
        let category = rel
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| "Custom".to_string());
        out.push(json!({
            "id": id,
            "name": stem,
            "category": category,
            "description": format!("User template ({stem})"),
            "yaml": content,
        }));
    }
}

pub(crate) fn list_templates_from(state_dir: &Path, config_dir: &Path) -> Vec<Value> {
    let mut templates = builtin_templates();
    let mut seen: HashSet<String> = templates
        .iter()
        .filter_map(|template| template["id"].as_str().map(str::to_string))
        .collect();
    let mut user_templates = Vec::new();
    let mut scanned_roots: HashSet<PathBuf> = HashSet::new();
    for dir in [state_dir, config_dir] {
        let canonical = fs::canonicalize(dir).ok();
        if let Some(canonical) = canonical.as_ref()
            && !scanned_roots.insert(canonical.clone())
        {
            continue;
        }
        if canonical.is_none() && !scanned_roots.insert(dir.to_path_buf()) {
            continue;
        }
        if let Some(canonical_root) = canonical.as_ref() {
            scan_templates_dir(dir, dir, 0, canonical_root, &mut seen, &mut user_templates);
        }
    }
    user_templates.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or("")
            .cmp(b["id"].as_str().unwrap_or(""))
    });
    templates.extend(user_templates);
    templates
}

pub(crate) fn save_template_in(state_dir: &Path, name: &str, yaml: &str) -> ApiResult<Value> {
    let name = name.trim();
    util::validate_safe_name(name, "template name", 64)?;
    validate_template_yaml(yaml)?;
    let path = state_dir.join(format!("{name}.yaml"));
    write_private_file(&path, yaml.as_bytes())?;
    Ok(json!({
        "id": format!("user:{name}"),
        "name": name,
        "category": "Custom",
        "description": format!("User template ({name})"),
        "yaml": yaml,
    }))
}

fn validate_template_delete_path(name: &str) -> Result<Vec<String>, ApiError> {
    let trimmed = name.trim();
    let trimmed = trimmed.strip_prefix("user:").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return Err(util::invalid_argument("template name must not be empty"));
    }
    if trimmed.starts_with('/') || trimmed.contains('\\') {
        return Err(util::invalid_argument(format!(
            "invalid template name {trimmed:?}"
        )));
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(util::invalid_argument(format!(
                "invalid template name {trimmed:?}"
            )));
        }
        util::validate_safe_name(segment, "template name", 64)?;
        segments.push(segment.to_string());
    }
    Ok(segments)
}

pub(crate) fn delete_template_in(
    state_dir: &Path,
    config_dir: &Path,
    name: &str,
) -> ApiResult<Value> {
    let segments = validate_template_delete_path(name)?;
    let relative = segments.join("/");
    let mut checked_roots: HashSet<PathBuf> = HashSet::new();
    for dir in [state_dir, config_dir] {
        let canonical_root = fs::canonicalize(dir).ok();
        let root_key = canonical_root.clone().unwrap_or_else(|| dir.to_path_buf());
        if !checked_roots.insert(root_key) {
            continue;
        }
        for ext in ["yaml", "yml", "json"] {
            let path = dir.join(format!("{relative}.{ext}"));
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                continue;
            }
            if let Some(root) = canonical_root.as_ref() {
                let Ok(canonical) = fs::canonicalize(&path) else {
                    continue;
                };
                if !canonical.starts_with(root) {
                    continue;
                }
            }
            fs::remove_file(&path)?;
            return Ok(json!({
                "name": segments.join("/"),
                "deleted": true,
            }));
        }
    }
    Err(util::not_found(format!("template {name:?}")))
}

/// List built-in and user resource templates.
#[tauri::command]
pub fn templates_list() -> ApiResult<Vec<Value>> {
    let (state_dir, config_dir) = template_dirs();
    Ok(list_templates_from(&state_dir, &config_dir))
}

/// Validate and store a user template as private 0600 YAML.
#[tauri::command]
pub fn template_save(name: String, yaml: String) -> ApiResult<Value> {
    let (state_dir, _) = template_dirs();
    save_template_in(&state_dir, &name, &yaml)
}

/// Delete a user template; built-in templates are never filesystem entries.
#[tauri::command]
pub fn template_delete(name: String) -> ApiResult<Value> {
    let (state_dir, config_dir) = template_dirs();
    delete_template_in(&state_dir, &config_dir, &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_templates_are_valid_yaml_and_unique() {
        let templates = builtin_templates();
        assert_eq!(templates.len(), 16);
        let mut ids = HashSet::new();
        let mut kinds = HashSet::new();
        for template in &templates {
            let id = template["id"].as_str().expect("id");
            assert!(ids.insert(id.to_string()), "duplicate id {id}");
            let yaml = template["yaml"].as_str().expect("yaml");
            let parsed: Value = serde_yaml_ng::from_str(yaml).expect("valid builtin YAML");
            let kind = parsed["kind"].as_str().expect("kind").to_string();
            kinds.insert(kind);
            assert!(parsed["apiVersion"].as_str().is_some());
            assert!(parsed["metadata"]["name"].as_str().is_some());
            assert!(template["name"].as_str().is_some());
            assert!(template["category"].as_str().is_some());
            assert!(template["description"].as_str().is_some());
        }
        for expected in [
            "Pod",
            "Deployment",
            "Service",
            "ConfigMap",
            "Secret",
            "Ingress",
            "Job",
            "CronJob",
            "Namespace",
            "Role",
            "RoleBinding",
            "ServiceAccount",
            "PersistentVolumeClaim",
            "StorageClass",
            "HorizontalPodAutoscaler",
            "NetworkPolicy",
        ] {
            assert!(kinds.contains(expected), "missing builtin kind {expected}");
        }
    }

    #[test]
    fn user_templates_scan_save_and_delete_in_temp_dirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_dir = dir.path().join("state-templates");
        let config_dir = dir.path().join("config-templates");

        let saved = save_template_in(
            &state_dir,
            "my-config",
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: custom\ndata:\n  a: b\n",
        )
        .expect("save template");
        assert_eq!(saved["id"], json!("user:my-config"));
        assert_eq!(saved["name"], json!("my-config"));
        assert_eq!(saved["category"], json!("Custom"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = state_dir.join("my-config.yaml");
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Config-dir template in a category subdirectory.
        let config_ns = config_dir.join("team-a");
        fs::create_dir_all(&config_ns).expect("mk category");
        fs::write(
            config_ns.join("nested.yaml"),
            "apiVersion: v1\nkind: Namespace\nmetadata:\n  name: team-a\n",
        )
        .expect("write nested template");
        // Invalid/oversized/unsupported files are skipped.
        fs::write(config_dir.join("broken.yaml"), "a: [unclosed").expect("write broken");
        fs::write(config_dir.join("scalar.yml"), "just a string").expect("write scalar");
        fs::write(config_dir.join("ignored.txt"), "not yaml").expect("write txt");
        let mut oversized = String::from(
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: big\ndata:\n  x: |\n",
        );
        oversized.push_str(&"a".repeat(MAX_TEMPLATE_BYTES + 10));
        fs::write(config_dir.join("big.yaml"), oversized).expect("write oversized");

        let listed = list_templates_from(&state_dir, &config_dir);
        assert_eq!(listed.len(), 18);
        let custom = listed
            .iter()
            .find(|template| template["id"] == json!("user:my-config"))
            .expect("saved template listed");
        assert_eq!(custom["category"], json!("Custom"));
        let nested = listed
            .iter()
            .find(|template| template["id"] == json!("user:team-a/nested"))
            .expect("nested template listed");
        assert_eq!(nested["category"], json!("team-a"));
        assert_eq!(nested["name"], json!("nested"));

        let deleted = delete_template_in(&state_dir, &config_dir, "my-config").expect("delete");
        assert_eq!(deleted["deleted"], json!(true));
        assert!(!state_dir.join("my-config.yaml").exists());
        let deleted = delete_template_in(&state_dir, &config_dir, "user:team-a/nested")
            .expect("delete nested by id");
        assert_eq!(deleted["name"], json!("team-a/nested"));
        assert!(!config_ns.join("nested.yaml").exists());
        assert_eq!(list_templates_from(&state_dir, &config_dir).len(), 16);

        let err = delete_template_in(&state_dir, &config_dir, "missing").expect_err("missing");
        assert_eq!(err.reason, "NotFound");
        let err = delete_template_in(&state_dir, &config_dir, "../outside").expect_err("traversal");
        assert_eq!(err.reason, "InvalidArgument");
    }

    #[test]
    fn template_save_validates_name_and_yaml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_dir = dir.path().join("templates");
        let err = save_template_in(&state_dir, "../escape", "kind: Pod").expect_err("traversal");
        assert_eq!(err.reason, "InvalidArgument");
        let err = save_template_in(&state_dir, "UpperCase", "kind: Pod").expect_err("uppercase");
        assert_eq!(err.reason, "InvalidArgument");
        let err = save_template_in(&state_dir, "ok-name", "a: [broken").expect_err("invalid yaml");
        assert_eq!(err.reason, "YamlError");
        let err = save_template_in(&state_dir, "ok-name", "just a scalar").expect_err("scalar");
        assert_eq!(err.reason, "InvalidArgument");
        let err = save_template_in(&state_dir, "ok-name", "  ").expect_err("empty");
        assert_eq!(err.reason, "InvalidArgument");
        assert!(
            save_template_in(
                &state_dir,
                "ok-name_2",
                "kind: Pod\napiVersion: v1\nmetadata:\n  name: x\n"
            )
            .is_ok()
        );
    }
}
