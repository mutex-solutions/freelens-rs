use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};
use freelens_core::{AuditEvent, StatePaths, append_audit};
use freelens_extensions::{
    BrokerContext, DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES, EXTENSION_MANIFEST_FILE, ExtensionError,
    ExtensionManifest, ExtensionRegistry, MAX_UI_HTML_BYTES, Permission, PluginManifest,
    PluginPlaceholder, PluginRegistry, PluginRisk, UI_HTML_CSP, canonical_manifest_bytes,
    handle_broker_request, render_plugin_args, run_plugin, sha256_hex, validate_manifest,
    validate_plugin_manifest, verify_manifest_signature,
};
use serde_json::json;

fn base_manifest(name: &str) -> ExtensionManifest {
    ExtensionManifest {
        name: name.to_string(),
        version: "1.0.0".to_string(),
        description: "Test extension".to_string(),
        author: None,
        homepage: None,
        permissions: Vec::new(),
        ui: None,
        wasm: None,
        checksums: BTreeMap::new(),
        signature: None,
    }
}

fn manifest_with_permissions(name: &str, permissions: Vec<Permission>) -> ExtensionManifest {
    let mut manifest = base_manifest(name);
    manifest.permissions = permissions;
    manifest
}

fn write_manifest(dir: &Path, manifest: &ExtensionManifest) {
    fs::create_dir_all(dir).expect("create extension dir");
    let bytes = serde_json::to_vec_pretty(manifest).expect("serialize manifest");
    fs::write(dir.join(EXTENSION_MANIFEST_FILE), bytes).expect("write manifest");
}

fn write_extension_file(dir: &Path, rel: &str, bytes: &[u8]) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, bytes).expect("write extension file");
}

fn ui_fixture(
    dir: &Path,
    name: &str,
    html: &str,
    extra_permissions: Vec<Permission>,
) -> ExtensionManifest {
    let mut manifest = manifest_with_permissions(name, extra_permissions);
    manifest.ui = Some("ui/index.html".to_string());
    manifest
        .checksums
        .insert("ui/index.html".to_string(), sha256_hex(html.as_bytes()));
    write_extension_file(dir, "ui/index.html", html.as_bytes());
    write_manifest(dir, &manifest);
    manifest
}

#[test]
fn permission_helpers_cover_every_variant() {
    let all = Permission::all();
    assert_eq!(all.len(), 7);
    let strings: Vec<&str> = all.iter().map(Permission::as_str).collect();
    assert_eq!(
        strings,
        vec![
            "cluster.read",
            "resources.read",
            "logs.read",
            "events.read",
            "metrics.read",
            "actions.plan",
            "audit.read"
        ]
    );
    for permission in all {
        assert_eq!(permission.to_string(), permission.as_str());
        let serialized = serde_json::to_string(&permission).expect("serialize");
        assert_eq!(serialized, format!("\"{}\"", permission.as_str()));
        let parsed: Permission = serde_json::from_str(&serialized).expect("deserialize");
        assert_eq!(parsed, permission);
    }
    assert!(serde_json::from_str::<Permission>("\"cluster.write\"").is_err());
}

#[test]
fn manifest_parsing_rejects_unknown_fields_and_permissions() {
    let valid = json!({
        "name": "hello-ext",
        "version": "1.2.3",
        "description": "Hello",
        "author": "tester",
        "homepage": "https://example.invalid",
        "permissions": ["cluster.read", "audit.read"],
        "checksums": {},
    });
    let manifest: ExtensionManifest =
        serde_json::from_value(valid.clone()).expect("valid manifest");
    validate_manifest(&manifest).expect("manifest validates");
    assert!(manifest.has_permission(Permission::ClusterRead));
    assert!(!manifest.has_permission(Permission::LogsRead));

    let mut unknown = valid.clone();
    unknown["unexpected"] = json!(true);
    assert!(serde_json::from_value::<ExtensionManifest>(unknown).is_err());

    let mut bad_permission = valid;
    bad_permission["permissions"] = json!(["cluster.write"]);
    assert!(serde_json::from_value::<ExtensionManifest>(bad_permission).is_err());
}

#[test]
fn manifest_validation_rejects_bad_names_paths_and_checksums() {
    let mut bad_name = base_manifest("Hello_Ext");
    assert!(validate_manifest(&bad_name).is_err());
    bad_name.name = "-bad".to_string();
    assert!(validate_manifest(&bad_name).is_err());
    bad_name.name = "a".repeat(65);
    assert!(validate_manifest(&bad_name).is_err());

    for bad_path in [
        "/etc/passwd",
        "../escape.html",
        "ui/../../escape.html",
        "a//b.html",
        "a\\b.html",
    ] {
        let mut manifest = base_manifest("path-ext");
        manifest.ui = Some(bad_path.to_string());
        manifest
            .checksums
            .insert(bad_path.to_string(), "0".repeat(64));
        assert!(
            validate_manifest(&manifest).is_err(),
            "path should be rejected: {bad_path}"
        );
    }

    let mut traversal_checksum = base_manifest("checksum-ext");
    traversal_checksum
        .checksums
        .insert("../file".to_string(), "0".repeat(64));
    assert!(validate_manifest(&traversal_checksum).is_err());

    let mut bad_checksum = base_manifest("bad-checksum");
    bad_checksum
        .checksums
        .insert("data.bin".to_string(), "not-a-sha".to_string());
    assert!(validate_manifest(&bad_checksum).is_err());

    let mut missing_ui_checksum = base_manifest("missing-checksum");
    missing_ui_checksum.ui = Some("index.html".to_string());
    assert!(matches!(
        validate_manifest(&missing_ui_checksum),
        Err(ExtensionError::MissingChecksum(_))
    ));

    let mut missing_version = base_manifest("no-version");
    missing_version.version = "  ".to_string();
    assert!(validate_manifest(&missing_version).is_err());
}

#[test]
fn install_rejects_checksum_mismatch_and_missing_files() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("src");
    let html = "<html><head></head><body>hello</body></html>";
    let mut manifest = base_manifest("mismatch-ext");
    manifest.ui = Some("index.html".to_string());
    manifest
        .checksums
        .insert("index.html".to_string(), "f".repeat(64));
    write_extension_file(&src, "index.html", html.as_bytes());
    write_manifest(&src, &manifest);

    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    let err = registry.install_from_dir(&src).expect_err("must fail");
    assert!(matches!(err, ExtensionError::ChecksumMismatch(..)));
    assert!(!registry.root().join("mismatch-ext").exists());

    let mut missing = base_manifest("missing-ext");
    missing.ui = Some("missing.html".to_string());
    missing
        .checksums
        .insert("missing.html".to_string(), sha256_hex(b"anything"));
    let src2 = temp.path().join("src2");
    write_manifest(&src2, &missing);
    assert!(registry.install_from_dir(&src2).is_err());

    let bad_manifest = src.clone();
    fs::write(
        bad_manifest.join(EXTENSION_MANIFEST_FILE),
        br#"{"name":"x","version":"1","description":"d","permissions":[],"unknown":1}"#,
    )
    .expect("write bad manifest");
    assert!(registry.install_from_dir(&bad_manifest).is_err());
    fs::remove_file(bad_manifest.join(EXTENSION_MANIFEST_FILE)).expect("remove manifest");
    assert!(registry.install_from_dir(&bad_manifest).is_err());
}

#[test]
fn install_rejects_ui_over_size_cap() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("src");
    let big = vec![b'a'; MAX_UI_HTML_BYTES + 1];
    let mut manifest = base_manifest("big-ext");
    manifest.ui = Some("index.html".to_string());
    manifest
        .checksums
        .insert("index.html".to_string(), sha256_hex(&big));
    write_extension_file(&src, "index.html", &big);
    write_manifest(&src, &manifest);
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    assert!(matches!(
        registry.install_from_dir(&src),
        Err(ExtensionError::TooLarge(_))
    ));
}

#[cfg(unix)]
#[test]
fn install_rejects_symlinked_ui_and_manifest() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().expect("tempdir");
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    let outside = temp.path().join("outside.html");
    let content = "<html><head></head><body>outside</body></html>";
    fs::write(&outside, content).expect("write outside");

    let src = temp.path().join("src-symlink-ui");
    fs::create_dir_all(src.join("ui")).expect("create ui dir");
    let mut manifest = base_manifest("symlink-ui");
    manifest.ui = Some("ui/index.html".to_string());
    manifest
        .checksums
        .insert("ui/index.html".to_string(), sha256_hex(content.as_bytes()));
    symlink(&outside, src.join("ui/index.html")).expect("create symlink");
    write_manifest(&src, &manifest);
    assert!(matches!(
        registry.install_from_dir(&src),
        Err(ExtensionError::UnsafePath(_))
    ));

    let src2 = temp.path().join("src-symlink-manifest");
    fs::create_dir_all(&src2).expect("create src2");
    let manifest_path = temp.path().join("manifest-outside.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&base_manifest("symlink-manifest")).expect("serialize"),
    )
    .expect("write manifest outside");
    symlink(&manifest_path, src2.join(EXTENSION_MANIFEST_FILE)).expect("symlink manifest");
    assert!(matches!(
        registry.install_from_dir(&src2),
        Err(ExtensionError::UnsafePath(_))
    ));
}

#[test]
fn registry_install_list_enable_disable_ui_csp_and_remove() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("src");
    let html = "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"script-src *\"><title>Hello</title></head><body>hi</body></html>";
    let manifest = ui_fixture(
        &src,
        "hello-ext",
        html,
        vec![Permission::ClusterRead, Permission::LogsRead],
    );

    let root = temp.path().join("extensions");
    let registry = ExtensionRegistry::new(&root);
    let installed = registry.install_from_dir(&src).expect("install");
    assert_eq!(installed.name, "hello-ext");
    assert_eq!(installed.version, "1.0.0");
    assert_eq!(installed.permissions, manifest.permissions);
    assert!(installed.enabled);
    assert!(installed.has_ui);
    assert!(!installed.has_wasm);
    assert!(!installed.signature_present);
    assert!(installed.checksum_ok);
    assert_eq!(installed.path, root.join("hello-ext"));
    assert!(
        root.join("hello-ext")
            .join(EXTENSION_MANIFEST_FILE)
            .is_file()
    );
    assert!(root.join("registry.json").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(root.join("registry.json"))
            .expect("registry metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let listed = registry.list().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "hello-ext");
    assert!(listed[0].enabled);
    assert!(listed[0].checksum_ok);
    let fetched = registry.get("hello-ext").expect("get");
    assert_eq!(fetched, installed);
    assert!(registry.get("missing").is_err());

    let ui = registry.read_ui_html("hello-ext").expect("read ui");
    assert_eq!(
        UI_HTML_CSP,
        "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
img-src data: blob:; font-src data:; connect-src 'none'; media-src data:"
    );
    assert!(ui.contains(&format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{UI_HTML_CSP}\">"
    )));
    assert!(!ui.contains("script-src *"));
    assert_eq!(
        ui.matches("http-equiv=\"Content-Security-Policy\"").count(),
        1
    );
    assert!(ui.contains("<title>Hello</title>"));

    registry.set_enabled("hello-ext", false).expect("disable");
    assert!(!registry.get("hello-ext").expect("get disabled").enabled);
    assert!(matches!(
        registry.read_ui_html("hello-ext"),
        Err(ExtensionError::Disabled(_))
    ));
    registry.set_enabled("hello-ext", true).expect("enable");
    assert!(registry.read_ui_html("hello-ext").is_ok());
    assert!(registry.set_enabled("absent", true).is_err());

    // Tampering with the installed UI file is detected by checksum verification.
    write_extension_file(
        &root.join("hello-ext"),
        "ui/index.html",
        b"<html>tampered</html>",
    );
    assert!(matches!(
        registry.read_ui_html("hello-ext"),
        Err(ExtensionError::ChecksumMismatch(..))
    ));
    assert!(!registry.get("hello-ext").expect("get tampered").checksum_ok);

    // Reinstall atomically replaces the directory and restores a valid state.
    registry.install_from_dir(&src).expect("reinstall");
    assert!(
        registry
            .get("hello-ext")
            .expect("get reinstalled")
            .checksum_ok
    );
    assert!(registry.read_ui_html("hello-ext").is_ok());

    // No UI configured yields an explicit error.
    let no_ui_src = temp.path().join("no-ui");
    write_manifest(&no_ui_src, &base_manifest("plain-ext"));
    registry
        .install_from_dir(&no_ui_src)
        .expect("install plain");
    assert!(registry.read_ui_html("plain-ext").is_err());
    assert!(registry.wasm_path("plain-ext").is_err());

    registry.remove("hello-ext").expect("remove");
    assert!(!root.join("hello-ext").exists());
    assert!(matches!(
        registry.get("hello-ext"),
        Err(ExtensionError::NotFound(_))
    ));
    assert!(registry.remove("hello-ext").is_err());
    let names: Vec<String> = registry
        .list()
        .expect("list after remove")
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert_eq!(names, vec!["plain-ext"]);
}

#[test]
fn registry_wasm_path_verifies_checksum_and_enabled_state() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("wasm-src");
    let wasm_bytes = b"\0asm\x01\0\0\0";
    let mut manifest = base_manifest("wasm-ext");
    manifest.wasm = Some("bin/plugin.wasm".to_string());
    manifest
        .checksums
        .insert("bin/plugin.wasm".to_string(), sha256_hex(wasm_bytes));
    write_extension_file(&src, "bin/plugin.wasm", wasm_bytes);
    write_manifest(&src, &manifest);

    let root = temp.path().join("extensions");
    let registry = ExtensionRegistry::new(&root);
    let installed = registry.install_from_dir(&src).expect("install wasm");
    assert!(installed.has_wasm);
    assert!(!installed.has_ui);
    let path = registry.wasm_path("wasm-ext").expect("wasm path");
    assert_eq!(path, root.join("wasm-ext").join("bin/plugin.wasm"));
    assert_eq!(fs::read(&path).expect("read wasm"), wasm_bytes);

    registry
        .set_enabled("wasm-ext", false)
        .expect("disable wasm");
    assert!(matches!(
        registry.wasm_path("wasm-ext"),
        Err(ExtensionError::Disabled(_))
    ));
    registry.set_enabled("wasm-ext", true).expect("enable wasm");
    write_extension_file(&root.join("wasm-ext"), "bin/plugin.wasm", b"tampered");
    assert!(matches!(
        registry.wasm_path("wasm-ext"),
        Err(ExtensionError::ChecksumMismatch(..))
    ));
}

#[test]
fn signature_verification_pass_and_fail() {
    let signing = SigningKey::from_bytes(&[7_u8; 32]);
    let public_key = hex::encode(signing.verifying_key().to_bytes());
    let mut manifest = base_manifest("signed-ext");
    manifest.signature = None;
    let bytes = canonical_manifest_bytes(&manifest).expect("canonical bytes");
    let signature = signing.sign(&bytes);
    manifest.signature = Some(hex::encode(signature.to_bytes()));

    let temp = tempfile::tempdir().expect("tempdir");
    verify_manifest_signature(temp.path(), &manifest, &public_key).expect("valid signature");

    // Sorted-key JSON with the signature field omitted is also accepted.
    let value = serde_json::to_value(&manifest).expect("manifest value");
    let sorted: BTreeMap<String, serde_json::Value> = value
        .as_object()
        .expect("object")
        .iter()
        .filter(|(key, _)| key.as_str() != "signature")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let sorted_signature = signing.sign(&serde_json::to_vec(&sorted).expect("sorted bytes"));
    let mut sorted_manifest = manifest.clone();
    sorted_manifest.signature = Some(hex::encode(sorted_signature.to_bytes()));
    verify_manifest_signature(temp.path(), &sorted_manifest, &public_key)
        .expect("valid sorted signature");

    let mut tampered = manifest.clone();
    tampered.version = "1.0.1".to_string();
    assert!(matches!(
        verify_manifest_signature(temp.path(), &tampered, &public_key),
        Err(ExtensionError::InvalidSignature(_))
    ));

    let other_key = SigningKey::from_bytes(&[8_u8; 32]);
    let other_public = hex::encode(other_key.verifying_key().to_bytes());
    assert!(verify_manifest_signature(temp.path(), &manifest, &other_public).is_err());
    assert!(verify_manifest_signature(temp.path(), &manifest, "not-hex").is_err());
    assert!(verify_manifest_signature(temp.path(), &manifest, &"00".repeat(31)).is_err());

    let mut unsigned = manifest.clone();
    unsigned.signature = None;
    assert!(matches!(
        verify_manifest_signature(temp.path(), &unsigned, &public_key),
        Err(ExtensionError::MissingSignature)
    ));

    // Install stores signature presence but does not require a trusted key.
    let src = temp.path().join("signed-src");
    write_manifest(&src, &manifest);
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    let installed = registry.install_from_dir(&src).expect("install signed");
    assert!(installed.signature_present);
}

const KUBECONFIG_SAMPLE: &str = r#"
apiVersion: v1
kind: Config
current-context: dev
clusters:
- name: dev-cluster
  cluster:
    server: https://dev.example.invalid:6443
users:
- name: dev-user
  user:
    token: super-secret-token-value
contexts:
- name: dev
  context:
    cluster: dev-cluster
    user: dev-user
    namespace: development
- name: prod
  context:
    cluster: dev-cluster
    user: dev-user
"#;

#[tokio::test]
async fn broker_audit_tail_succeeds_with_permission() {
    let temp = tempfile::tempdir().expect("tempdir");
    let state = StatePaths::new(temp.path().join("state"));
    let mut event = AuditEvent::new("action_planned");
    event.detail = Some("Authorization: Bearer supersecrettoken123".to_string());
    append_audit(&state, &event).expect("append audit");
    append_audit(&state, &AuditEvent::new("approval_decided")).expect("append audit");

    let manifest = manifest_with_permissions("audit-ext", vec![Permission::AuditRead]);
    let ctx = BrokerContext {
        state,
        kubeconfig: None,
        client_label: "test".to_string(),
    };
    let tail = handle_broker_request(&manifest, "audit.tail", json!({"limit": 1}), &ctx)
        .await
        .expect("audit tail");
    let events = tail.as_array().expect("array");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "approval_decided");

    let all = handle_broker_request(&manifest, "audit.tail", json!({}), &ctx)
        .await
        .expect("audit all");
    assert_eq!(all.as_array().expect("array").len(), 2);
    assert!(!all.to_string().contains("supersecrettoken123"));
    let zero = handle_broker_request(&manifest, "audit.tail", json!({"limit": 0}), &ctx)
        .await
        .expect("audit limit 0");
    assert_eq!(zero.as_array().expect("array").len(), 0);
}

#[tokio::test]
async fn broker_contexts_list_reads_kubeconfig_without_secrets() {
    let temp = tempfile::tempdir().expect("tempdir");
    let kubeconfig_path = temp.path().join("config");
    fs::write(&kubeconfig_path, KUBECONFIG_SAMPLE).expect("write kubeconfig");
    let manifest = manifest_with_permissions("ctx-ext", vec![Permission::ClusterRead]);
    let ctx = BrokerContext {
        state: StatePaths::new(temp.path().join("state")),
        kubeconfig: Some(kubeconfig_path),
        client_label: "test".to_string(),
    };
    let value = handle_broker_request(&manifest, "contexts.list", json!({}), &ctx)
        .await
        .expect("contexts list");
    let contexts = value.as_array().expect("array");
    assert_eq!(contexts.len(), 2);
    assert_eq!(contexts[0]["name"], "dev");
    assert_eq!(contexts[0]["current"], true);
    assert_eq!(contexts[1]["name"], "prod");
    assert_eq!(contexts[1]["current"], false);
    assert!(!value.to_string().contains("super-secret-token-value"));
}

#[tokio::test]
async fn broker_enforces_permissions_before_any_cluster_access() {
    let temp = tempfile::tempdir().expect("tempdir");
    let manifest = base_manifest("no-perms");
    let ctx = BrokerContext {
        state: StatePaths::new(temp.path().join("state")),
        kubeconfig: Some(temp.path().join("does-not-exist-kubeconfig")),
        client_label: "test".to_string(),
    };
    let methods = [
        "contexts.list",
        "cluster.summary",
        "resources.list",
        "resources.get",
        "events.list",
        "logs.get",
        "metrics.top_pods",
        "metrics.top_nodes",
        "diagnose.workload",
        "audit.tail",
        "plan.change",
    ];
    for method in methods {
        let err = handle_broker_request(&manifest, method, json!({}), &ctx)
            .await
            .expect_err("missing permission must fail");
        assert!(
            matches!(err, ExtensionError::PermissionDenied(_)),
            "{method}: {err:?}"
        );
    }
    let unknown = handle_broker_request(&manifest, "shell.exec", json!({}), &ctx)
        .await
        .expect_err("unknown method must fail");
    assert!(matches!(unknown, ExtensionError::UnknownMethod(_)));

    // Even with every other permission, diagnose requires all three read scopes.
    let partial = manifest_with_permissions(
        "partial-ext",
        vec![Permission::ResourcesRead, Permission::LogsRead],
    );
    let err = handle_broker_request(&partial, "diagnose.workload", json!({}), &ctx)
        .await
        .expect_err("events.read missing");
    assert!(matches!(err, ExtensionError::PermissionDenied(_)));

    // plan.change is denied without actions.plan before connecting.
    let planner_without_permission =
        manifest_with_permissions("plan-ext", vec![Permission::ClusterRead]);
    let err = handle_broker_request(
        &planner_without_permission,
        "plan.change",
        json!({"request": {"action": "scale", "kind": "deployments", "name": "web", "replicas": 2}}),
        &ctx,
    )
    .await
    .expect_err("actions.plan missing");
    assert!(matches!(err, ExtensionError::PermissionDenied(_)));
}

fn plugin_manifest(
    name: &str,
    command: &str,
    args: Vec<&str>,
    placeholders: Vec<PluginPlaceholder>,
    risk: PluginRisk,
) -> PluginManifest {
    PluginManifest {
        name: name.to_string(),
        description: "Test plugin".to_string(),
        command: command.to_string(),
        args: args.into_iter().map(str::to_string).collect(),
        placeholders,
        risk,
        timeout_seconds: None,
        output: None,
        env_allowlist: None,
    }
}

fn placeholder(name: &str, required: bool, default: Option<&str>) -> PluginPlaceholder {
    PluginPlaceholder {
        name: name.to_string(),
        required,
        default: default.map(str::to_string),
        description: None,
    }
}

#[test]
fn plugin_manifest_parses_json_yaml_and_rejects_unknown_fields() {
    let json_manifest: PluginManifest = serde_json::from_str(
        r#"{
            "name": "logs-plugin",
            "description": "Show logs",
            "command": "kubectl",
            "args": ["logs", "{pod}", "-n", "{namespace}"],
            "placeholders": [
                {"name": "pod"},
                {"name": "namespace", "required": false, "default": "default"}
            ],
            "risk": "read_only",
            "timeout_seconds": 15,
            "output": "text"
        }"#,
    )
    .expect("parse json manifest");
    assert_eq!(json_manifest.risk, PluginRisk::ReadOnly);
    assert!(!json_manifest.requires_confirmation());
    assert!(json_manifest.placeholders[0].required);
    assert!(!json_manifest.placeholders[1].required);
    validate_plugin_manifest(&json_manifest).expect("valid plugin manifest");
    assert_eq!(json_manifest.timeout(), Duration::from_secs(15));

    let yaml = r#"
name: scale-plugin
description: Scale a workload
command: /bin/echo
args:
  - "{replicas}"
  - "{target}"
placeholders:
  - name: replicas
  - name: target
    required: false
    default: deployment
risk: mutating
"#;
    let parsed = PluginRegistry::new(tempfile::tempdir().expect("tempdir").path())
        .install_manifest_str(yaml)
        .expect("install yaml");
    assert_eq!(parsed.name, "scale-plugin");
    assert_eq!(parsed.risk, PluginRisk::Mutating);
    assert!(parsed.requires_confirmation());
    assert_eq!(parsed.timeout(), Duration::from_secs(30));

    let unknown_field = r#"{
        "name": "bad-plugin",
        "description": "x",
        "command": "echo",
        "risk": "read_only",
        "extra": true
    }"#;
    assert!(serde_json::from_str::<PluginManifest>(unknown_field).is_err());

    let unknown_risk = json!({
        "name": "bad-risk",
        "description": "x",
        "command": "echo",
        "risk": "destructive"
    });
    assert!(serde_json::from_value::<PluginManifest>(unknown_risk).is_err());

    let unknown_placeholder_field = r#"{
        "name": "bad-placeholder",
        "description": "x",
        "command": "echo",
        "risk": "read_only",
        "placeholders": [{"name": "pod", "extra": true}]
    }"#;
    assert!(serde_json::from_str::<PluginManifest>(unknown_placeholder_field).is_err());
}

#[test]
fn plugin_validation_rejects_duplicates_undeclared_and_invalid_placeholders() {
    let duplicate = plugin_manifest(
        "dup-plugin",
        "echo",
        vec!["{pod}"],
        vec![
            placeholder("pod", true, None),
            placeholder("pod", false, None),
        ],
        PluginRisk::ReadOnly,
    );
    assert!(validate_plugin_manifest(&duplicate).is_err());

    let undeclared = plugin_manifest(
        "undeclared-plugin",
        "echo",
        vec!["{pod}", "{namespace}"],
        vec![placeholder("pod", true, None)],
        PluginRisk::ReadOnly,
    );
    assert!(validate_plugin_manifest(&undeclared).is_err());

    let invalid_declared = plugin_manifest(
        "invalid-declared",
        "echo",
        vec!["{bad-name}"],
        vec![placeholder("bad-name", true, None)],
        PluginRisk::ReadOnly,
    );
    assert!(validate_plugin_manifest(&invalid_declared).is_err());

    let invalid_template = plugin_manifest(
        "invalid-template",
        "echo",
        vec!["{1bad}"],
        vec![placeholder("ok", false, None)],
        PluginRisk::ReadOnly,
    );
    assert!(validate_plugin_manifest(&invalid_template).is_err());

    let unmatched_brace = plugin_manifest(
        "brace-plugin",
        "echo",
        vec!["value}"],
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    assert!(validate_plugin_manifest(&unmatched_brace).is_err());

    let empty_command = plugin_manifest(
        "empty-command",
        "  ",
        Vec::new(),
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    assert!(validate_plugin_manifest(&empty_command).is_err());

    let mut too_long_timeout = plugin_manifest(
        "slow-plugin",
        "echo",
        Vec::new(),
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    too_long_timeout.timeout_seconds = Some(301);
    assert!(validate_plugin_manifest(&too_long_timeout).is_err());
    too_long_timeout.timeout_seconds = Some(0);
    assert!(validate_plugin_manifest(&too_long_timeout).is_err());
    too_long_timeout.timeout_seconds = Some(300);
    assert!(validate_plugin_manifest(&too_long_timeout).is_ok());

    let mut bad_name = plugin_manifest(
        "Bad_Name",
        "echo",
        Vec::new(),
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    assert!(validate_plugin_manifest(&bad_name).is_err());
    bad_name.name = "good-name".to_string();
    assert!(validate_plugin_manifest(&bad_name).is_ok());
}

#[test]
fn render_plugin_args_is_literal_and_strict() {
    let manifest = plugin_manifest(
        "render-plugin",
        "echo",
        vec![
            "--pod={pod}",
            "{message}",
            "{optional}",
            "{with_default}",
            "{recursive}",
        ],
        vec![
            placeholder("pod", true, None),
            placeholder("message", true, None),
            placeholder("optional", false, None),
            placeholder("with_default", true, Some("fallback value")),
            placeholder("recursive", true, None),
            placeholder("other", false, Some("SHOULD_NOT_EXPAND")),
        ],
        PluginRisk::ReadOnly,
    );
    let mut provided = BTreeMap::new();
    provided.insert("pod".to_string(), "web-1".to_string());
    let metacharacters = "hello world; rm -rf / && echo $(id) | cat > x".to_string();
    provided.insert("message".to_string(), metacharacters.clone());
    provided.insert("recursive".to_string(), "{other}".to_string());
    let rendered = render_plugin_args(&manifest, &provided).expect("render");
    assert_eq!(rendered.len(), 5);
    assert_eq!(rendered[0], "--pod=web-1");
    assert_eq!(rendered[1], metacharacters);
    assert_eq!(rendered[2], "");
    assert_eq!(rendered[3], "fallback value");
    assert_eq!(rendered[4], "{other}");

    let mut unknown = provided.clone();
    unknown.insert("unknown".to_string(), "x".to_string());
    assert!(render_plugin_args(&manifest, &unknown).is_err());

    let mut missing_required = BTreeMap::new();
    missing_required.insert("pod".to_string(), "web-1".to_string());
    assert!(render_plugin_args(&manifest, &missing_required).is_err());

    let default_applies = render_plugin_args(&manifest, &{
        let mut map = BTreeMap::new();
        map.insert("pod".to_string(), "p".to_string());
        map.insert("message".to_string(), "m".to_string());
        map.insert("recursive".to_string(), "r".to_string());
        map
    })
    .expect("defaults");
    assert_eq!(default_applies[3], "fallback value");
    assert_eq!(default_applies[2], "");
}

#[test]
fn plugin_registry_installs_lists_gets_and_removes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("plugins");
    let registry = PluginRegistry::new(&root);
    assert!(registry.list().expect("empty list").is_empty());

    let yaml = r#"
name: get-pods
description: List pods
command: kubectl
args: ["get", "pods", "-n", "{namespace}"]
placeholders:
  - name: namespace
    default: default
risk: read_only
timeout_seconds: 20
"#;
    let installed = registry.install_manifest_str(yaml).expect("install yaml");
    assert_eq!(installed.name, "get-pods");
    let stored = root.join("get-pods.json");
    assert!(stored.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&stored)
            .expect("stored metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let stored_text = fs::read_to_string(&stored).expect("read stored json");
    assert!(serde_json::from_str::<PluginManifest>(&stored_text).is_ok());

    let listed = registry.list().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0], installed);
    assert_eq!(registry.get("get-pods").expect("get"), installed);
    assert!(matches!(
        registry.get("missing"),
        Err(ExtensionError::NotFound(_))
    ));

    let external = temp.path().join("external.yaml");
    fs::write(
        &external,
        r#"
name: external-plugin
description: External manifest
command: /bin/true
args: []
placeholders: []
risk: mutating
"#,
    )
    .expect("write external yaml");
    let from_file = registry.install_file(&external).expect("install file");
    assert_eq!(from_file.name, "external-plugin");
    assert!(from_file.requires_confirmation());
    assert!(root.join("external-plugin.json").is_file());
    assert_eq!(
        registry
            .list()
            .expect("list two")
            .into_iter()
            .map(|manifest| manifest.name)
            .collect::<Vec<_>>(),
        vec!["external-plugin", "get-pods"]
    );

    let invalid = r#"
name: bad-plugin
description: Broken
command: kubectl
args: ["{undeclared}"]
placeholders: []
risk: read_only
"#;
    assert!(registry.install_manifest_str(invalid).is_err());
    assert!(!root.join("bad-plugin.json").exists());

    registry.remove("get-pods").expect("remove");
    assert!(!root.join("get-pods.json").exists());
    assert!(matches!(
        registry.get("get-pods"),
        Err(ExtensionError::NotFound(_))
    ));
    assert!(registry.remove("get-pods").is_err());

    // External YAML manifests placed directly in the registry are readable too.
    fs::write(
        root.join("yaml-direct.yaml"),
        "name: yaml-direct\ndescription: Direct YAML\ncommand: /bin/true\nrisk: read_only\n",
    )
    .expect("write direct yaml");
    let direct = registry.get("yaml-direct").expect("get direct yaml");
    assert_eq!(direct.name, "yaml-direct");
}

#[cfg(unix)]
fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
    let mut permissions = fs::metadata(&path).expect("script metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod script");
    path
}

#[cfg(unix)]
#[tokio::test]
async fn run_plugin_passes_arguments_without_shell_interpretation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let script = write_script(temp.path(), "echo-args.sh", "printf '%s\\n' \"$@\"");
    let manifest = plugin_manifest(
        "echo-plugin",
        script.to_str().expect("script path"),
        Vec::new(),
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    let pwned = temp.path().join("pwned");
    let args = vec![
        "hello world".to_string(),
        "; echo injected".to_string(),
        format!("$(touch {})", pwned.display()),
        "`id`".to_string(),
        "*".to_string(),
        "{pod}".to_string(),
    ];
    let result = run_plugin(&manifest, &args, Some(Duration::from_secs(10)))
        .await
        .expect("run plugin");
    assert!(!result.timed_out);
    assert!(!result.truncated);
    assert_eq!(result.omitted_bytes, 0);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.stdout, format!("{}\n", args.join("\n")));
    assert!(result.stderr.is_empty());
    assert!(!pwned.exists(), "shell metacharacters must not execute");
}

#[cfg(unix)]
#[tokio::test]
async fn run_plugin_captures_stderr_and_exit_code() {
    let temp = tempfile::tempdir().expect("tempdir");
    let script = write_script(
        temp.path(),
        "exit-code.sh",
        "echo out; echo err >&2; exit 7",
    );
    let manifest = plugin_manifest(
        "exit-plugin",
        script.to_str().expect("script path"),
        Vec::new(),
        Vec::new(),
        PluginRisk::Mutating,
    );
    let result = run_plugin(&manifest, &[], None).await.expect("run plugin");
    assert_eq!(result.stdout, "out\n");
    assert_eq!(result.stderr, "err\n");
    assert_eq!(result.exit_code, Some(7));
    assert!(!result.timed_out);
    assert!(!result.truncated);
    assert_eq!(result.omitted_bytes, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn run_plugin_timeout_kills_child() {
    let temp = tempfile::tempdir().expect("tempdir");
    let script = write_script(temp.path(), "sleepy.sh", "sleep 10");
    let manifest = plugin_manifest(
        "sleepy-plugin",
        script.to_str().expect("script path"),
        Vec::new(),
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    let started = Instant::now();
    let result = run_plugin(&manifest, &[], Some(Duration::from_millis(200)))
        .await
        .expect("run timed plugin");
    assert!(result.timed_out);
    assert_eq!(result.exit_code, None);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[cfg(unix)]
#[tokio::test]
async fn run_plugin_truncates_large_output_and_counts_omitted_bytes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let script = write_script(temp.path(), "noisy.sh", "yes x | head -c 1100000");
    let manifest = plugin_manifest(
        "noisy-plugin",
        script.to_str().expect("script path"),
        Vec::new(),
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    let result = run_plugin(&manifest, &[], Some(Duration::from_secs(10)))
        .await
        .expect("run noisy plugin");
    assert!(!result.timed_out);
    assert!(result.truncated);
    assert_eq!(result.stdout.len(), DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES);
    assert_eq!(
        result.omitted_bytes,
        1_100_000 - DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES
    );
    assert!(
        result
            .stdout
            .bytes()
            .all(|byte| byte == b'x' || byte == b'\n')
    );
}

#[tokio::test]
async fn run_plugin_reports_spawn_failure() {
    let manifest = plugin_manifest(
        "missing-binary",
        "/nonexistent/freelens-plugin-test-binary",
        Vec::new(),
        Vec::new(),
        PluginRisk::ReadOnly,
    );
    assert!(run_plugin(&manifest, &[], None).await.is_err());
}
