use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};
use freelens_extensions::{
    CatalogEntry, EXTENSION_MANIFEST_FILE, ExtensionCatalog, ExtensionError, ExtensionManifest,
    ExtensionRegistry, PluginManifest, PluginRisk, WasmLimits, canonical_manifest_bytes,
    default_trusted_keys_path, load_catalog, load_trusted_keys, run_plugin, run_wasm_module,
    sha256_directory, sha256_hex, validate_plugin_manifest,
};
use serde_json::{Value, json};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct EnvRestore {
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvRestore {
    fn new(keys: &[&'static str]) -> Self {
        Self {
            saved: keys
                .iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect(),
        }
    }

    fn set(&self, key: &str, value: &str) {
        // SAFETY: env-mutating tests serialize on ENV_LOCK.
        unsafe {
            std::env::set_var(key, value);
        }
    }

    fn remove(&self, key: &str) {
        // SAFETY: env-mutating tests serialize on ENV_LOCK.
        unsafe {
            std::env::remove_var(key);
        }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            // SAFETY: env-mutating tests serialize on ENV_LOCK.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

const CATALOG_ENV_KEYS: &[&str] = &[
    "FREELENS_TRUSTED_KEYS_FILE",
    "FREELENS_TRUSTED_KEYS",
    "FREELENS_REQUIRE_SIGNED_EXTENSIONS",
    "XDG_CONFIG_HOME",
    "HOME",
];

fn clean_catalog_env(env: &EnvRestore, temp: &Path) {
    env.set(
        "FREELENS_TRUSTED_KEYS_FILE",
        temp.join("missing-trusted-keys.json")
            .to_str()
            .expect("utf-8 path"),
    );
    env.remove("FREELENS_TRUSTED_KEYS");
    env.remove("FREELENS_REQUIRE_SIGNED_EXTENSIONS");
}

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

fn write_manifest(dir: &Path, manifest: &ExtensionManifest) -> Vec<u8> {
    fs::create_dir_all(dir).expect("create extension dir");
    let bytes = serde_json::to_vec_pretty(manifest).expect("serialize manifest");
    fs::write(dir.join(EXTENSION_MANIFEST_FILE), &bytes).expect("write manifest");
    bytes
}

fn sign_manifest(manifest: &mut ExtensionManifest, key: &SigningKey) -> String {
    manifest.signature = None;
    let bytes = canonical_manifest_bytes(manifest).expect("canonical manifest");
    let signature = key.sign(&bytes);
    let signature_hex = hex::encode(signature.to_bytes());
    manifest.signature = Some(signature_hex.clone());
    signature_hex
}

fn make_source(dir: &Path, manifest: &ExtensionManifest, files: &[(&str, &[u8])]) -> Vec<u8> {
    for (rel, bytes) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create source parent");
        }
        fs::write(path, bytes).expect("write source file");
    }
    write_manifest(dir, manifest)
}

fn make_signed_key() -> SigningKey {
    SigningKey::from_bytes(&[7_u8; 32])
}

fn entry(
    name: &str,
    source: &str,
    sha256: Option<String>,
    signature: Option<String>,
) -> CatalogEntry {
    CatalogEntry {
        name: name.to_string(),
        version: "1.0.0".to_string(),
        description: "Test extension".to_string(),
        author: None,
        homepage: None,
        permissions: Vec::new(),
        source: source.to_string(),
        sha256,
        signature,
    }
}

fn write_catalog(dir: &Path, catalog: &ExtensionCatalog) -> PathBuf {
    let path = dir.join("catalog.json");
    fs::write(
        &path,
        serde_json::to_vec_pretty(catalog).expect("serialize catalog"),
    )
    .expect("write catalog");
    path
}

fn make_tar_gz(files: &[(&str, &[u8])], symlinks: &[(&str, &str)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, path, *bytes)
            .expect("append tar file");
    }
    for (path, target) in symlinks {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        header.set_link_name(target).expect("set symlink target");
        header.set_cksum();
        builder
            .append_data(&mut header, path, &[][..])
            .expect("append tar symlink");
    }
    let tar_bytes = builder.into_inner().expect("finish tar");
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&tar_bytes).expect("gzip tar");
    encoder.finish().expect("finish gzip")
}

fn make_tar_gz_with_traversal(
    unsafe_path: &str,
    unsafe_bytes: &[u8],
    files: &[(&str, &[u8])],
) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(unsafe_bytes.len() as u64);
    header.set_mode(0o644);
    {
        let gnu = header.as_gnu_mut().expect("gnu header");
        let name = unsafe_path.as_bytes();
        assert!(name.len() < gnu.name.len());
        gnu.name[..name.len()].copy_from_slice(name);
    }
    header.set_cksum();
    builder
        .append(&header, unsafe_bytes)
        .expect("append traversal entry");
    for (path, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, path, *bytes)
            .expect("append tar file");
    }
    let tar_bytes = builder.into_inner().expect("finish tar");
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&tar_bytes).expect("gzip tar");
    encoder.finish().expect("finish gzip")
}

// ---------------------------------------------------------------------------
// WASM runtime
// ---------------------------------------------------------------------------

const ECHO_WAT: &str = r#"
(module
  (memory (export "memory") 1)
  (func (export "freelens_alloc") (param $len i32) (result i32)
    i32.const 1024)
  (func (export "freelens_handle") (param $ptr i32) (param $len i32) (result i32)
    (local $i i32)
    i32.const 64
    local.get $len
    i32.store
    block $done
      loop $loop
        local.get $i
        local.get $len
        i32.ge_u
        br_if $done
        i32.const 68
        local.get $i
        i32.add
        local.get $ptr
        local.get $i
        i32.add
        i32.load8_u
        i32.store8
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $loop
      end
    end
    i32.const 64)
)
"#;

const SPIN_ON_BANG_WAT: &str = r#"
(module
  (memory (export "memory") 1)
  (func (export "freelens_alloc") (param $len i32) (result i32)
    i32.const 1024)
  (func (export "freelens_handle") (param $ptr i32) (param $len i32) (result i32)
    (local $i i32)
    (local $found i32)
    block $done_scan
      loop $scan
        local.get $i
        local.get $len
        i32.ge_u
        br_if $done_scan
        local.get $ptr
        local.get $i
        i32.add
        i32.load8_u
        i32.const 33
        i32.eq
        if
          i32.const 1
          local.set $found
        end
        local.get $i
        i32.const 1
        i32.add
        local.set $i
        br $scan
      end
    end
    local.get $found
    if
      loop $spin
        br $spin
      end
    end
    i32.const 64
    i32.const 4
    i32.store
    i32.const 68
    i32.const 0x6c6c756e
    i32.store
    i32.const 64)
)
"#;

const GROW_WAT: &str = r#"
(module
  (memory (export "memory") 1)
  (func (export "freelens_alloc") (param $len i32) (result i32)
    i32.const 2048
    memory.grow
    drop
    i32.const -1)
  (func (export "freelens_handle") (param $ptr i32) (param $len i32) (result i32)
    i32.const 64)
)
"#;

const TOO_MUCH_INITIAL_MEMORY_WAT: &str = r#"
(module
  (memory (export "memory") 1025)
  (func (export "freelens_alloc") (param i32) (result i32)
    i32.const 0)
  (func (export "freelens_handle") (param i32 i32) (result i32)
    i32.const 0)
)
"#;

const IMPORT_WAT: &str = r#"
(module
  (import "wasi_snapshot_preview1" "fd_write" (func $fd_write (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (func (export "freelens_alloc") (param i32) (result i32)
    i32.const 0)
  (func (export "freelens_handle") (param i32 i32) (result i32)
    i32.const 0)
)
"#;

#[test]
fn wasm_echo_roundtrips_request_json() {
    let bytes = wat::parse_str(ECHO_WAT).expect("compile echo wat");
    let params = json!({"message": "hello", "n": 42});
    let response = run_wasm_module(&bytes, "echo", params.clone(), &WasmLimits::default())
        .expect("run echo module");
    assert_eq!(response, json!({"method": "echo", "params": params}));
}

#[test]
fn wasm_infinite_loop_is_stopped_by_fuel() {
    let bytes = wat::parse_str(SPIN_ON_BANG_WAT).expect("compile spin wat");
    let limits = WasmLimits {
        fuel: 50_000,
        ..WasmLimits::default()
    };
    let normal = run_wasm_module(&bytes, "ping", json!({"ok": true}), &limits)
        .expect("non-triggering input returns null");
    assert_eq!(normal, Value::Null);
    let err = run_wasm_module(&bytes, "ping", json!({"boom": "trigger!"}), &limits)
        .expect_err("infinite loop must exhaust fuel");
    match err {
        ExtensionError::Wasm(message) => {
            assert!(message.contains("fuel"), "unexpected message: {message}");
        }
        other => panic!("expected Wasm error, got {other:?}"),
    }
}

#[test]
fn wasm_memory_cap_and_oversized_growth_are_enforced() {
    let grow_bytes = wat::parse_str(GROW_WAT).expect("compile grow wat");
    let err = run_wasm_module(&grow_bytes, "alloc", json!({}), &WasmLimits::default())
        .expect_err("growth past cap must fail");
    assert!(matches!(err, ExtensionError::Wasm(_)), "got {err:?}");

    let too_big = wat::parse_str(TOO_MUCH_INITIAL_MEMORY_WAT).expect("compile big memory wat");
    let err = run_wasm_module(&too_big, "alloc", json!({}), &WasmLimits::default())
        .expect_err("initial memory past cap must fail");
    match err {
        ExtensionError::Wasm(message) => {
            assert!(
                message.contains("wasm") || message.contains("limit") || message.contains("memory"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected Wasm error, got {other:?}"),
    }
}

#[test]
fn wasm_rejects_imports_invalid_bytes_and_missing_exports() {
    let import_bytes = wat::parse_str(IMPORT_WAT).expect("compile import wat");
    let err = run_wasm_module(&import_bytes, "m", json!({}), &WasmLimits::default())
        .expect_err("imports must be rejected");
    match err {
        ExtensionError::Wasm(message) => {
            assert!(message.contains("imports"), "unexpected message: {message}");
            assert!(
                message.contains("wasi_snapshot_preview1::fd_write"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected Wasm error, got {other:?}"),
    }

    let err = run_wasm_module(b"not-a-wasm-module", "m", json!({}), &WasmLimits::default())
        .expect_err("invalid bytes must be rejected");
    assert!(matches!(err, ExtensionError::Wasm(_)));

    let missing_exports = wat::parse_str(
        r#"(module (memory (export "memory") 1)
             (func (export "freelens_alloc") (param i32) (result i32) i32.const 0))"#,
    )
    .expect("compile missing export wat");
    let err = run_wasm_module(&missing_exports, "m", json!({}), &WasmLimits::default())
        .expect_err("missing handle export must fail");
    match err {
        ExtensionError::Wasm(message) => {
            assert!(
                message.contains("freelens_handle"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected Wasm error, got {other:?}"),
    }
}

#[test]
fn wasm_io_cap_rejects_oversized_request() {
    let bytes = wat::parse_str(ECHO_WAT).expect("compile echo wat");
    let limits = WasmLimits {
        max_io_bytes: 16,
        ..WasmLimits::default()
    };
    let err = run_wasm_module(&bytes, "echo", json!({"payload": "x".repeat(64)}), &limits)
        .expect_err("request over cap must fail");
    match err {
        ExtensionError::Wasm(message) => {
            assert!(
                message.contains("max_io_bytes"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected Wasm error, got {other:?}"),
    }
}

#[test]
fn registry_run_wasm_checks_installed_enabled_and_checksum() {
    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("src");
    let wasm_bytes = wat::parse_str(ECHO_WAT).expect("compile echo wat");
    let mut manifest = base_manifest("wasm-ext");
    manifest.wasm = Some("bin/ext.wasm".to_string());
    manifest
        .checksums
        .insert("bin/ext.wasm".to_string(), sha256_hex(&wasm_bytes));
    make_source(&src, &manifest, &[("bin/ext.wasm", &wasm_bytes)]);

    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    assert!(matches!(
        registry.run_wasm("wasm-ext", "echo", json!({})),
        Err(ExtensionError::NotFound(_))
    ));
    let installed = registry.install_from_dir(&src).expect("install wasm ext");
    assert!(installed.has_wasm);
    let response = registry
        .run_wasm("wasm-ext", "echo", json!({"x": 1}))
        .expect("run installed wasm");
    assert_eq!(response, json!({"method": "echo", "params": {"x": 1}}));

    registry
        .set_enabled("wasm-ext", false)
        .expect("disable extension");
    assert!(matches!(
        registry.run_wasm("wasm-ext", "echo", json!({})),
        Err(ExtensionError::Disabled(_))
    ));
    registry
        .set_enabled("wasm-ext", true)
        .expect("enable extension");

    fs::write(registry.root().join("wasm-ext/bin/ext.wasm"), b"tampered").expect("tamper wasm");
    assert!(matches!(
        registry.run_wasm("wasm-ext", "echo", json!({})),
        Err(ExtensionError::ChecksumMismatch(..))
    ));
}

// ---------------------------------------------------------------------------
// Catalog and signing trust root
// ---------------------------------------------------------------------------

#[test]
fn catalog_loads_json_and_yaml_and_validates_entries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let json_path = temp.path().join("catalog.json");
    fs::write(
        &json_path,
        r#"{
            "apiVersion": "v1",
            "entries": [{
                "name": "hello-ext",
                "version": "1.0.0",
                "description": "Hello",
                "author": "tester",
                "homepage": "https://example.invalid",
                "permissions": ["cluster.read", "audit.read"],
                "source": "extensions/hello",
                "sha256": "abc",
                "signature": "def"
            }]
        }"#,
    )
    .expect("write json catalog");
    let catalog = load_catalog(&json_path).expect("load json catalog");
    assert_eq!(catalog.api_version.as_deref(), Some("v1"));
    assert_eq!(catalog.entries.len(), 1);
    assert_eq!(catalog.entries[0].name, "hello-ext");
    assert_eq!(catalog.entries[0].permissions.len(), 2);
    let roundtrip = serde_json::to_string(&catalog).expect("serialize catalog");
    assert!(roundtrip.contains("\"apiVersion\":\"v1\""));
    let parsed: ExtensionCatalog = serde_json::from_str(&roundtrip).expect("roundtrip");
    assert_eq!(parsed, catalog);

    let yaml_path = temp.path().join("catalog.yaml");
    fs::write(
        &yaml_path,
        r#"
apiVersion: v1
entries:
  - name: yaml-ext
    version: 2.0.0
    description: YAML extension
    permissions:
      - logs.read
    source: ../yaml-ext
"#,
    )
    .expect("write yaml catalog");
    let yaml_catalog = load_catalog(&yaml_path).expect("load yaml catalog");
    assert_eq!(yaml_catalog.api_version.as_deref(), Some("v1"));
    assert_eq!(yaml_catalog.entries[0].name, "yaml-ext");
    assert_eq!(yaml_catalog.entries[0].source, "../yaml-ext");

    let duplicate_path = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![
                entry("dup-ext", "a", None, None),
                entry("dup-ext", "b", None, None),
            ],
        },
    );
    assert!(load_catalog(&duplicate_path).is_err());

    let invalid_name_path = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("Bad_Name", "a", None, None)],
        },
    );
    assert!(load_catalog(&invalid_name_path).is_err());

    let bad_version_path = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![CatalogEntry {
                version: "  ".to_string(),
                ..entry("empty-version", "a", None, None)
            }],
        },
    );
    assert!(load_catalog(&bad_version_path).is_err());

    let too_many_path = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: (0..=500)
                .map(|index| entry(&format!("ext-{index}"), "src", None, None))
                .collect(),
        },
    );
    assert!(load_catalog(&too_many_path).is_err());

    let garbage_path = temp.path().join("garbage.json");
    fs::write(&garbage_path, "entries: [unterminated").expect("write garbage");
    assert!(load_catalog(&garbage_path).is_err());
}

#[test]
fn trusted_keys_path_formats_and_env_extension() {
    let _lock = env_lock();
    let temp = tempfile::tempdir().expect("tempdir");
    let env = EnvRestore::new(CATALOG_ENV_KEYS);
    clean_catalog_env(&env, temp.path());

    let file_path = temp.path().join("trusted-keys.json");
    env.set(
        "FREELENS_TRUSTED_KEYS_FILE",
        file_path.to_str().expect("utf-8 path"),
    );
    assert_eq!(default_trusted_keys_path(), file_path);
    assert!(load_trusted_keys().expect("missing file").is_empty());

    let key_a = SigningKey::from_bytes(&[1_u8; 32]);
    let key_b = SigningKey::from_bytes(&[2_u8; 32]);
    let key_c = SigningKey::from_bytes(&[3_u8; 32]);
    let hex_a = hex::encode(key_a.verifying_key().to_bytes());
    let hex_b = hex::encode(key_b.verifying_key().to_bytes());
    let hex_c = hex::encode(key_c.verifying_key().to_bytes());

    fs::write(
        &file_path,
        serde_json::to_vec(&json!([
            hex_a.to_uppercase(),
            {"name": "second", "public_key": hex_b}
        ]))
        .expect("serialize keys"),
    )
    .expect("write keys file");
    let from_array = load_trusted_keys().expect("array keys");
    assert_eq!(from_array, vec![hex_a.clone(), hex_b.clone()]);

    fs::write(
        &file_path,
        serde_json::to_vec(&json!({
            "keys": [
                {"name": "first", "public_key": hex_a},
                {"name": "second", "public_key": hex_b}
            ]
        }))
        .expect("serialize named keys"),
    )
    .expect("write named keys file");
    env.set("FREELENS_TRUSTED_KEYS", &format!("{hex_c}, {hex_a}"));
    let combined = load_trusted_keys().expect("combined keys");
    assert_eq!(combined, vec![hex_a.clone(), hex_b, hex_c]);

    fs::write(&file_path, b"[\"not-hex\"]").expect("write invalid keys");
    env.remove("FREELENS_TRUSTED_KEYS");
    assert!(matches!(
        load_trusted_keys(),
        Err(ExtensionError::InvalidSignature(_))
    ));

    env.set("FREELENS_TRUSTED_KEYS_FILE", file_path.to_str().unwrap());
    env.remove("FREELENS_TRUSTED_KEYS_FILE");
    env.set("XDG_CONFIG_HOME", temp.path().join("xdg").to_str().unwrap());
    assert_eq!(
        default_trusted_keys_path(),
        temp.path().join("xdg/freelens/trusted-keys.json")
    );
    env.remove("XDG_CONFIG_HOME");
    env.set("HOME", temp.path().join("home").to_str().unwrap());
    assert_eq!(
        default_trusted_keys_path(),
        temp.path().join("home/.config/freelens/trusted-keys.json")
    );
}

#[test]
fn catalog_install_local_checksum_and_signature_policy() {
    let _lock = env_lock();
    let temp = tempfile::tempdir().expect("tempdir");
    let env = EnvRestore::new(CATALOG_ENV_KEYS);
    clean_catalog_env(&env, temp.path());

    let key = make_signed_key();
    let public_key = hex::encode(key.verifying_key().to_bytes());
    let trusted_path = temp.path().join("trusted-keys.json");
    fs::write(
        &trusted_path,
        serde_json::to_vec(&json!([public_key])).unwrap(),
    )
    .expect("write trusted keys");
    env.set("FREELENS_TRUSTED_KEYS_FILE", trusted_path.to_str().unwrap());

    let src = temp.path().join("catalog-dir/src/hello");
    let mut manifest = base_manifest("hello-ext");
    let signature = sign_manifest(&mut manifest, &key);
    let manifest_bytes = make_source(&src, &manifest, &[("ui/index.html", b"<html></html>")]);
    let digest = sha256_directory(&src).expect("directory digest");
    let catalog_dir = temp.path().join("catalog-dir");
    let catalog_path = write_catalog(
        &catalog_dir,
        &ExtensionCatalog {
            api_version: Some("v1".to_string()),
            entries: vec![entry(
                "hello-ext",
                "src/hello",
                Some(digest),
                Some(signature.clone()),
            )],
        },
    );
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    let installed = registry
        .install_from_catalog(&catalog_path, "hello-ext")
        .expect("install local catalog entry");
    assert_eq!(installed.name, "hello-ext");
    assert!(installed.signature_present);
    registry
        .verify_installed_signature("hello-ext")
        .expect("installed signature verifies");

    // A sha256 of the manifest file is also accepted for local sources.
    let manifest_digest = sha256_hex(&manifest_bytes);
    let manifest_digest_path = write_catalog(
        &catalog_dir,
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry(
                "hello-ext",
                "src/hello",
                Some(manifest_digest),
                Some(signature.clone()),
            )],
        },
    );
    assert!(
        registry
            .install_from_catalog(&manifest_digest_path, "hello-ext")
            .is_ok()
    );

    // Wrong digest is rejected with ChecksumMismatch.
    let wrong_digest_path = write_catalog(
        &catalog_dir,
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry(
                "hello-ext",
                "src/hello",
                Some("0".repeat(64)),
                Some(signature.clone()),
            )],
        },
    );
    assert!(matches!(
        registry.install_from_catalog(&wrong_digest_path, "hello-ext"),
        Err(ExtensionError::ChecksumMismatch(..))
    ));

    // An invalid catalog signature fails when trusted keys are configured.
    let bad_signature_path = write_catalog(
        &catalog_dir,
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("hello-ext", "src/hello", None, Some("00".repeat(64)))],
        },
    );
    assert!(matches!(
        registry.install_from_catalog(&bad_signature_path, "hello-ext"),
        Err(ExtensionError::InvalidSignature(_))
    ));

    // An entry signature from an untrusted key fails.
    let wrong_key = SigningKey::from_bytes(&[9_u8; 32]);
    let mut bad_manifest = manifest.clone();
    let untrusted_sig = sign_manifest(&mut bad_manifest, &wrong_key);
    let untrusted_path = write_catalog(
        &catalog_dir,
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("hello-ext", "src/hello", None, Some(untrusted_sig))],
        },
    );
    assert!(matches!(
        registry.install_from_catalog(&untrusted_path, "hello-ext"),
        Err(ExtensionError::InvalidSignature(_))
    ));

    // Unknown catalog entry name is NotFound.
    assert!(matches!(
        registry.install_from_catalog(&catalog_path, "missing-ext"),
        Err(ExtensionError::NotFound(_))
    ));

    // With no trusted keys configured, a signed entry is allowed unless strict mode is set.
    env.set(
        "FREELENS_TRUSTED_KEYS_FILE",
        temp.path().join("absent.json").to_str().unwrap(),
    );
    let installed_untrusted = registry
        .install_from_catalog(&bad_signature_path, "hello-ext")
        .expect("no keys configured allows non-strict install");
    assert!(installed_untrusted.signature_present);
}

#[test]
fn catalog_strict_env_requires_signed_extension_and_trusted_key() {
    let _lock = env_lock();
    let temp = tempfile::tempdir().expect("tempdir");
    let env = EnvRestore::new(CATALOG_ENV_KEYS);
    clean_catalog_env(&env, temp.path());
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));

    let unsigned_src = temp.path().join("unsigned");
    let unsigned_manifest = base_manifest("unsigned-ext");
    make_source(&unsigned_src, &unsigned_manifest, &[]);
    let catalog_dir = temp.path();
    let unsigned_catalog = write_catalog(
        catalog_dir,
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("unsigned-ext", "unsigned", None, None)],
        },
    );
    env.set("FREELENS_REQUIRE_SIGNED_EXTENSIONS", "1");
    assert!(matches!(
        registry.install_from_catalog(&unsigned_catalog, "unsigned-ext"),
        Err(ExtensionError::MissingSignature)
    ));

    let key = make_signed_key();
    let public_key = hex::encode(key.verifying_key().to_bytes());
    let signed_src = temp.path().join("signed");
    let mut signed_manifest = base_manifest("signed-ext");
    let signature = sign_manifest(&mut signed_manifest, &key);
    make_source(&signed_src, &signed_manifest, &[]);
    let signed_catalog = write_catalog(
        catalog_dir,
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("signed-ext", "signed", None, Some(signature))],
        },
    );

    // Strict mode with no keys configured is a trust failure.
    assert!(matches!(
        registry.install_from_catalog(&signed_catalog, "signed-ext"),
        Err(ExtensionError::InvalidSignature(_))
    ));

    let trusted_path = temp.path().join("trusted.json");
    fs::write(
        &trusted_path,
        serde_json::to_vec(&json!([public_key])).unwrap(),
    )
    .expect("write trusted keys");
    env.set("FREELENS_TRUSTED_KEYS_FILE", trusted_path.to_str().unwrap());
    let installed = registry
        .install_from_catalog(&signed_catalog, "signed-ext")
        .expect("strict signed install succeeds");
    assert!(installed.signature_present);
    registry
        .verify_installed_signature("signed-ext")
        .expect("signature verifies");

    // Strict mode with an unrelated trusted key fails verification.
    let other = SigningKey::from_bytes(&[11_u8; 32]);
    fs::write(
        &trusted_path,
        serde_json::to_vec(&json!([hex::encode(other.verifying_key().to_bytes())])).unwrap(),
    )
    .expect("write other trusted key");
    assert!(matches!(
        registry.install_from_catalog(&signed_catalog, "signed-ext"),
        Err(ExtensionError::InvalidSignature(_))
    ));
}

#[test]
fn install_from_dir_verified_and_installed_signature_checks() {
    let _lock = env_lock();
    let temp = tempfile::tempdir().expect("tempdir");
    let env = EnvRestore::new(CATALOG_ENV_KEYS);
    clean_catalog_env(&env, temp.path());
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    let key = make_signed_key();
    let public_key = hex::encode(key.verifying_key().to_bytes());

    let unsigned_src = temp.path().join("unsigned");
    make_source(&unsigned_src, &base_manifest("unsigned-ext"), &[]);
    assert!(matches!(
        registry.install_from_dir_verified(&unsigned_src, true),
        Err(ExtensionError::MissingSignature)
    ));
    let installed = registry
        .install_from_dir_verified(&unsigned_src, false)
        .expect("unsigned allowed when not required");
    assert!(!installed.signature_present);
    assert!(matches!(
        registry.verify_installed_signature("unsigned-ext"),
        Err(ExtensionError::MissingSignature)
    ));

    let signed_src = temp.path().join("signed");
    let mut signed_manifest = base_manifest("signed-ext");
    sign_manifest(&mut signed_manifest, &key);
    make_source(&signed_src, &signed_manifest, &[]);
    assert!(matches!(
        registry.install_from_dir_verified(&signed_src, true),
        Err(ExtensionError::InvalidSignature(_))
    ));
    let trusted_path = temp.path().join("trusted.json");
    fs::write(
        &trusted_path,
        serde_json::to_vec(&json!([public_key])).unwrap(),
    )
    .expect("write trusted keys");
    env.set("FREELENS_TRUSTED_KEYS_FILE", trusted_path.to_str().unwrap());
    let installed = registry
        .install_from_dir_verified(&signed_src, true)
        .expect("verified signed install");
    assert!(installed.signature_present);
    registry
        .verify_installed_signature("signed-ext")
        .expect("installed signature verifies");
}

#[test]
fn catalog_local_archive_install_and_unsafe_archive_rejection() {
    let _lock = env_lock();
    let temp = tempfile::tempdir().expect("tempdir");
    let env = EnvRestore::new(CATALOG_ENV_KEYS);
    clean_catalog_env(&env, temp.path());
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));

    let manifest = base_manifest("archive-ext");
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("serialize manifest");
    let archive = make_tar_gz(
        &[
            (
                "archive-ext/freelens-extension.json",
                manifest_bytes.as_slice(),
            ),
            ("archive-ext/ui/index.html", b"<html></html>"),
        ],
        &[],
    );
    let archive_path = temp.path().join("archive-ext.tar.gz");
    fs::write(&archive_path, &archive).expect("write archive");
    let catalog_path = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry(
                "archive-ext",
                "archive-ext.tar.gz",
                Some(sha256_hex(&archive)),
                None,
            )],
        },
    );
    let installed = registry
        .install_from_catalog(&catalog_path, "archive-ext")
        .expect("install local archive");
    assert_eq!(installed.name, "archive-ext");

    // Archive with path traversal is rejected.
    let traversal = make_tar_gz_with_traversal(
        "../escape.txt",
        b"escaped",
        &[("freelens-extension.json", manifest_bytes.as_slice())],
    );
    let traversal_path = temp.path().join("traversal.tar.gz");
    fs::write(&traversal_path, &traversal).expect("write traversal archive");
    let traversal_catalog = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("archive-ext", "traversal.tar.gz", None, None)],
        },
    );
    assert!(matches!(
        registry.install_from_catalog(&traversal_catalog, "archive-ext"),
        Err(ExtensionError::UnsafePath(_))
    ));
    assert!(!temp.path().join("escape.txt").exists());

    // Archive containing a symlink is rejected.
    let symlink_archive = make_tar_gz(
        &[("freelens-extension.json", manifest_bytes.as_slice())],
        &[("evil-link", "/etc/passwd")],
    );
    let symlink_path = temp.path().join("symlink.tar.gz");
    fs::write(&symlink_path, &symlink_archive).expect("write symlink archive");
    let symlink_catalog = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("archive-ext", "symlink.tar.gz", None, None)],
        },
    );
    assert!(matches!(
        registry.install_from_catalog(&symlink_catalog, "archive-ext"),
        Err(ExtensionError::UnsafePath(_))
    ));

    // Remote HTTP failure path is reported as an error.
    let remote_catalog = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry(
                "remote-ext",
                "http://127.0.0.1:1/remote-ext.tar.gz",
                Some("0".repeat(64)),
                None,
            )],
        },
    );
    assert!(
        registry
            .install_from_catalog(&remote_catalog, "remote-ext")
            .is_err()
    );
}

#[test]
fn catalog_rejects_source_manifest_name_or_version_mismatch() {
    let _lock = env_lock();
    let temp = tempfile::tempdir().expect("tempdir");
    let env = EnvRestore::new(CATALOG_ENV_KEYS);
    clean_catalog_env(&env, temp.path());
    let registry = ExtensionRegistry::new(temp.path().join("extensions"));
    let src = temp.path().join("src");
    make_source(&src, &base_manifest("actual-ext"), &[]);

    let wrong_name = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![entry("other-ext", "src", None, None)],
        },
    );
    assert!(matches!(
        registry.install_from_catalog(&wrong_name, "other-ext"),
        Err(ExtensionError::InvalidManifest(_))
    ));

    let wrong_version = write_catalog(
        temp.path(),
        &ExtensionCatalog {
            api_version: None,
            entries: vec![CatalogEntry {
                version: "9.9.9".to_string(),
                ..entry("actual-ext", "src", None, None)
            }],
        },
    );
    assert!(matches!(
        registry.install_from_catalog(&wrong_version, "actual-ext"),
        Err(ExtensionError::InvalidManifest(_))
    ));
}

// ---------------------------------------------------------------------------
// Plugin process-group sandbox and environment allowlist
// ---------------------------------------------------------------------------

fn plugin_manifest(command: &str, risk: PluginRisk) -> PluginManifest {
    PluginManifest {
        name: "test-plugin".to_string(),
        description: "Test plugin".to_string(),
        command: command.to_string(),
        args: Vec::new(),
        placeholders: Vec::new(),
        risk,
        timeout_seconds: None,
        output: None,
        env_allowlist: None,
    }
}

#[cfg(unix)]
fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod script");
    path
}

#[test]
fn plugin_manifest_env_allowlist_parsing_and_validation() {
    let parsed: PluginManifest = serde_json::from_str(
        r#"{
            "name": "env-plugin",
            "description": "Env plugin",
            "command": "/bin/true",
            "risk": "read_only",
            "env_allowlist": ["PATH", "KUBECONFIG"]
        }"#,
    )
    .expect("parse env_allowlist");
    assert_eq!(
        parsed.env_allowlist,
        Some(vec!["PATH".to_string(), "KUBECONFIG".to_string()])
    );
    validate_plugin_manifest(&parsed).expect("valid allowlist");

    let mut invalid = plugin_manifest("/bin/true", PluginRisk::ReadOnly);
    invalid.env_allowlist = Some(vec![String::new()]);
    assert!(validate_plugin_manifest(&invalid).is_err());
    invalid.env_allowlist = Some(vec!["x".repeat(129)]);
    assert!(validate_plugin_manifest(&invalid).is_err());
    invalid.env_allowlist = Some(vec!["BAD=NAME".to_string()]);
    assert!(validate_plugin_manifest(&invalid).is_err());
    invalid.env_allowlist = Some(vec!["x".repeat(128)]);
    assert!(validate_plugin_manifest(&invalid).is_ok());
}

#[cfg(unix)]
#[tokio::test]
#[allow(clippy::await_holding_lock)] // ENV_LOCK serializes process-global env mutations.
async fn run_plugin_env_allowlist_filters_environment() {
    let _lock = env_lock();
    let temp = tempfile::tempdir().expect("tempdir");
    let env = EnvRestore::new(&[
        "FREELENS_TEST_ALLOWED",
        "FREELENS_TEST_HIDDEN",
        "FREELENS_TEST_MISSING",
    ]);
    env.set("FREELENS_TEST_ALLOWED", "visible");
    env.set("FREELENS_TEST_HIDDEN", "secret");
    env.remove("FREELENS_TEST_MISSING");

    let script = write_script(
        temp.path(),
        "env.sh",
        r#"printf 'allowed=%s\nhidden=%s\nmissing=%s\n' "${FREELENS_TEST_ALLOWED-}" "${FREELENS_TEST_HIDDEN-}" "${FREELENS_TEST_MISSING-}"
/usr/bin/env"#,
    );
    let mut manifest = plugin_manifest(script.to_str().expect("path"), PluginRisk::ReadOnly);
    manifest.env_allowlist = Some(vec![
        "FREELENS_TEST_ALLOWED".to_string(),
        "FREELENS_TEST_MISSING".to_string(),
    ]);
    let result = run_plugin(&manifest, &[], Some(Duration::from_secs(5)))
        .await
        .expect("run allowlisted plugin");
    assert_eq!(result.exit_code, Some(0));
    assert!(
        result
            .stdout
            .starts_with("allowed=visible\nhidden=\nmissing=\n")
    );
    assert!(
        !result.stdout.lines().any(|line| line.starts_with("PATH=")),
        "PATH must not be forwarded unless listed: {}",
        result.stdout
    );

    manifest
        .env_allowlist
        .as_mut()
        .expect("allowlist")
        .push("PATH".to_string());
    let with_path = run_plugin(&manifest, &[], Some(Duration::from_secs(5)))
        .await
        .expect("run allowlisted plugin with PATH");
    assert!(with_path.stdout.contains("allowed=visible"));
    assert!(!with_path.stdout.contains("secret"));
    assert!(
        with_path
            .stdout
            .lines()
            .any(|line| line.starts_with("PATH=")),
        "PATH must be forwarded when listed: {}",
        with_path.stdout
    );

    manifest.env_allowlist = None;
    let inherited = run_plugin(&manifest, &[], Some(Duration::from_secs(5)))
        .await
        .expect("run plugin with inherited env");
    assert!(inherited.stdout.contains("hidden=secret"));
}

#[cfg(target_os = "linux")]
fn pid_is_alive(pid: i32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(end_of_comm) = stat.rfind(')') else {
        return true;
    };
    let rest = stat[end_of_comm + 1..].trim_start();
    !rest.starts_with('Z')
}

#[cfg(target_os = "linux")]
fn wait_until_dead(pid: i32) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while pid_is_alive(pid) {
        assert!(
            Instant::now() < deadline,
            "process {pid} survived plugin cleanup"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn run_plugin_timeout_kills_process_group_grandchild() {
    let temp = tempfile::tempdir().expect("tempdir");
    let pid_file = temp.path().join("grandchild.pid");
    let script = write_script(
        temp.path(),
        "spawn-grandchild.sh",
        "sleep 60 &\necho $! > \"$1\"\nwait",
    );
    let manifest = plugin_manifest(script.to_str().expect("script path"), PluginRisk::ReadOnly);
    let args = vec![pid_file.to_str().expect("pid path").to_string()];
    let started = Instant::now();
    let result = run_plugin(&manifest, &args, Some(Duration::from_millis(500)))
        .await
        .expect("run plugin");
    assert!(result.timed_out);
    assert_eq!(result.exit_code, None);
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid: i32 = fs::read_to_string(&pid_file)
        .expect("grandchild pid file")
        .trim()
        .parse()
        .expect("pid number");
    assert!(pid > 1);
    wait_until_dead(pid);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn run_plugin_cleans_up_background_child_after_normal_exit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let pid_file = temp.path().join("background.pid");
    let script = write_script(
        temp.path(),
        "spawn-background.sh",
        "sleep 60 &\necho $! > \"$1\"\nexit 0",
    );
    let manifest = plugin_manifest(script.to_str().expect("script path"), PluginRisk::ReadOnly);
    let args = vec![pid_file.to_str().expect("pid path").to_string()];
    let result = run_plugin(&manifest, &args, Some(Duration::from_secs(5)))
        .await
        .expect("run plugin");
    assert!(!result.timed_out);
    assert_eq!(result.exit_code, Some(0));
    let pid: i32 = fs::read_to_string(&pid_file)
        .expect("background pid file")
        .trim()
        .parse()
        .expect("pid number");
    assert!(pid > 1);
    wait_until_dead(pid);
}
