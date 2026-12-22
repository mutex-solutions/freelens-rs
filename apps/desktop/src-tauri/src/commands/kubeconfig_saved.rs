//! Managed kubeconfigs: private copies under the Freelens state directory.
//!
//! Every attached file is copied into `$state/kubeconfigs/<id>.yaml` (0600),
//! with all context names rewritten to a reserved, source-qualified alias
//! (`fl-managed-<id>-<index>-<sanitized-original>`) plus a small JSON manifest
//! storing the display filename and a SHA-256 digest of the stored copy. The
//! original kubeconfig (`~/.kube/config`, `$KUBECONFIG`) is never modified.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use freelens_core::{ContextInfo, list_contexts as core_list_contexts, load_kubeconfig};
use kube::config::Kubeconfig;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::commands::{ApiError, ApiResult, state_paths, util};

pub(crate) const MANAGED_PREFIX: &str = "fl-managed-";
const ID_LEN: usize = 12;
const MAX_KUBECONFIG_BYTES: usize = 512 * 1024;
const MAX_FILENAME_CHARS: usize = 120;
const MAX_CONTEXT_PIECE_CHARS: usize = 48;
const KUBECONFIG_DIR: &str = "kubeconfigs";

static MANAGED_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn io_lock() -> &'static Mutex<()> {
    MANAGED_IO_LOCK.get_or_init(|| Mutex::new(()))
}

pub(crate) fn is_reserved_managed_context(name: &str) -> bool {
    name.starts_with(MANAGED_PREFIX)
}

fn managed_dir(root: &Path) -> PathBuf {
    root.join(KUBECONFIG_DIR)
}

fn managed_dir_is_symlink(dir: &Path) -> bool {
    fs::symlink_metadata(dir)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn is_legacy_uuid_stem(stem: &str) -> bool {
    // Only copies created by the previous desktop release used canonical
    // lowercase hyphenated UUID filenames (`<uuid>.yaml`).
    Uuid::parse_str(stem)
        .map(|uuid| uuid.hyphenated().to_string() == stem)
        .unwrap_or(false)
}

fn same_file(a: &Path, b: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return a == b;
    }
    let absolute = |path: &Path| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    };
    absolute(a) == absolute(b)
}

fn referenced_by_live_kubeconfig(path: &Path) -> bool {
    let mut live: Vec<PathBuf> = Vec::new();
    if let Ok(value) = std::env::var("KUBECONFIG") {
        live.extend(std::env::split_paths(&value));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        live.push(PathBuf::from(home).join(".kube").join("config"));
    }
    live.iter().any(|candidate| same_file(path, candidate))
}

fn is_valid_id(id: &str) -> bool {
    id.len() == ID_LEN
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn managed_context_id(alias: &str) -> Option<&str> {
    let rest = alias.strip_prefix(MANAGED_PREFIX)?;
    if rest.len() < ID_LEN + 2 {
        return None;
    }
    let id = rest.get(..ID_LEN)?;
    if !is_valid_id(id) || rest.as_bytes().get(ID_LEN) != Some(&b'-') {
        return None;
    }
    Some(id)
}

fn sanitize_context_piece(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().chars() {
        let safe = ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-');
        let mapped = if safe { ch } else { '-' };
        if mapped == '-' {
            if !last_dash && !out.is_empty() {
                out.push('-');
                last_dash = true;
            }
        } else {
            out.push(mapped);
            last_dash = false;
        }
        if out.chars().count() >= MAX_CONTEXT_PIECE_CHARS {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "context".to_string()
    } else {
        out
    }
}

fn managed_alias(id: &str, index: usize, original_name: &str) -> String {
    format!(
        "{MANAGED_PREFIX}{id}-{index}-{}",
        sanitize_context_piece(original_name)
    )
}

fn new_id() -> String {
    let simple = Uuid::new_v4().simple().to_string();
    simple[..ID_LEN].to_string()
}

fn digest_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn sanitize_filename_label(raw: Option<&str>) -> String {
    let raw = raw.unwrap_or("").trim();
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_FILENAME_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "kubeconfig.yaml".to_string()
    } else {
        cleaned.to_string()
    }
}

fn looks_absolute_path(path: &str) -> bool {
    // Use the consuming host's path rules so a Windows drive path is not
    // accepted (and then rebased) on Unix, and vice versa.
    Path::new(path.trim()).is_absolute()
}

fn relative_path_error(field: &str) -> ApiError {
    util::invalid_argument(format!(
        "kubeconfig uses a relative {field} path. File import has no original directory: embed the certificate/token data or use absolute paths, then attach it again."
    ))
}

fn check_no_relative_paths(kubeconfig: &Kubeconfig) -> ApiResult<()> {
    for named in &kubeconfig.clusters {
        if let Some(cluster) = &named.cluster
            && let Some(path) = &cluster.certificate_authority
            && !path.trim().is_empty()
            && !looks_absolute_path(path)
        {
            return Err(relative_path_error("certificate-authority"));
        }
    }
    for named in &kubeconfig.auth_infos {
        let Some(auth) = &named.auth_info else {
            continue;
        };
        for (label, value) in [
            ("tokenFile", &auth.token_file),
            ("client-certificate", &auth.client_certificate),
            ("client-key", &auth.client_key),
        ] {
            if let Some(path) = value
                && !path.trim().is_empty()
                && !looks_absolute_path(path)
            {
                return Err(relative_path_error(label));
            }
        }
        if let Some(exec) = &auth.exec
            && let Some(command) = &exec.command
        {
            let command = command.trim();
            if !command.is_empty()
                && (command.contains('/') || command.contains('\\'))
                && !looks_absolute_path(command)
            {
                return Err(relative_path_error("exec command"));
            }
        }
        if let Some(provider) = &auth.auth_provider {
            for key in [
                "cmd-path",
                "certificate-authority",
                "client-certificate",
                "client-key",
            ] {
                if let Some(value) = provider.config.get(key)
                    && !value.trim().is_empty()
                    && !looks_absolute_path(value)
                {
                    return Err(relative_path_error("auth-provider"));
                }
            }
        }
    }
    Ok(())
}

fn validate_kubeconfig_yaml(yaml: &str) -> ApiResult<Kubeconfig> {
    if yaml.len() > MAX_KUBECONFIG_BYTES {
        return Err(util::invalid_argument(format!(
            "kubeconfig file is too large (limit {} bytes)",
            MAX_KUBECONFIG_BYTES
        )));
    }
    if yaml.trim().is_empty() {
        return Err(util::invalid_argument("kubeconfig YAML must not be empty"));
    }
    let kubeconfig = Kubeconfig::from_yaml(yaml).map_err(|_| {
        util::invalid_argument(
            "file is not valid kubeconfig YAML (content was not echoed for safety)",
        )
    })?;
    if kubeconfig.contexts.is_empty() {
        return Err(util::invalid_argument("kubeconfig contains no contexts"));
    }
    let mut seen = BTreeSet::new();
    for named in &kubeconfig.contexts {
        let name = named.name.trim();
        if name.is_empty() {
            return Err(util::invalid_argument(
                "kubeconfig contains a context with an empty name",
            ));
        }
        if !seen.insert(name.to_string()) {
            return Err(util::invalid_argument(
                "kubeconfig contains duplicate context names",
            ));
        }
    }
    check_no_relative_paths(&kubeconfig)?;
    Ok(kubeconfig)
}

fn write_managed_file(dir: &Path, path: &Path, bytes: &[u8]) -> ApiResult<()> {
    if managed_dir_is_symlink(dir) {
        return Err(util::other(
            "managed kubeconfig directory is a symlink; refusing to write",
        ));
    }
    fs::create_dir_all(dir)
        .map_err(|_| util::other("failed to create managed kubeconfig directory"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let temp = dir.join(format!(".tmp-{}", Uuid::new_v4()));
    let write_result = (|| -> std::io::Result<()> {
        fs::write(&temp, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&temp, path)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp);
        return Err(util::other("failed to store managed kubeconfig"));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManifestContext {
    name: String,
    display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManagedManifest {
    id: String,
    filename: String,
    sha256: String,
    contexts: Vec<ManifestContext>,
}

#[derive(Debug, Clone)]
struct ManagedEntry {
    id: String,
    name: String,
    path: PathBuf,
    contexts: Vec<ContextInfo>,
    error: Option<String>,
}

fn rewrite_managed_kubeconfig(
    mut kubeconfig: Kubeconfig,
    id: &str,
    source: &str,
) -> ApiResult<(String, Vec<ManifestContext>, Vec<ContextInfo>)> {
    let originals: Vec<String> = kubeconfig
        .contexts
        .iter()
        .map(|named| named.name.clone())
        .collect();
    let mut mapping: HashMap<String, String> = HashMap::new();
    for (index, named) in kubeconfig.contexts.iter_mut().enumerate() {
        let original = named.name.clone();
        let alias = managed_alias(id, index, &original);
        mapping.insert(original, alias.clone());
        named.name = alias;
    }
    kubeconfig.current_context = kubeconfig
        .current_context
        .take()
        .and_then(|current| mapping.get(&current).cloned());
    let yaml = serde_yaml_ng::to_string(&kubeconfig)
        .map_err(|_| util::other("failed to serialize managed kubeconfig"))?;
    let parsed = Kubeconfig::from_yaml(&yaml)
        .map_err(|_| util::other("managed kubeconfig failed validation"))?;
    let listed = core_list_contexts(&parsed);
    if listed.len() != originals.len() {
        return Err(util::other("managed kubeconfig context mismatch"));
    }
    let mut manifest_contexts = Vec::with_capacity(listed.len());
    let mut infos = Vec::with_capacity(listed.len());
    for (index, info) in listed.into_iter().enumerate() {
        let display = originals
            .get(index)
            .cloned()
            .unwrap_or_else(|| info.name.clone());
        manifest_contexts.push(ManifestContext {
            name: info.name.clone(),
            display_name: display.clone(),
        });
        infos.push(ContextInfo {
            display_name: Some(display),
            source: Some(source.to_string()),
            managed: Some(true),
            current: false,
            ..info
        });
    }
    Ok((yaml, manifest_contexts, infos))
}

fn manifest_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn yaml_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.yaml"))
}

fn ensure_migrated_unlocked(root: &Path) {
    let dir = managed_dir(root);
    if managed_dir_is_symlink(&dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut legacy_paths = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if extension != "yaml" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        // Only migrate canonical old UUID copies. New-format/arbitrary YAML
        // files (including 12-hex files missing a manifest) are never
        // rewritten or deleted automatically.
        if !is_legacy_uuid_stem(stem) || manifest_path(&dir, stem).is_file() {
            continue;
        }
        if referenced_by_live_kubeconfig(&path) {
            continue;
        }
        legacy_paths.push(path);
    }
    legacy_paths.sort();
    for path in legacy_paths {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.len() > MAX_KUBECONFIG_BYTES {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(kubeconfig) = validate_kubeconfig_yaml(&text) else {
            continue;
        };
        let mut id = new_id();
        for _ in 0..8 {
            if !yaml_path(&dir, &id).exists() && !manifest_path(&dir, &id).exists() {
                break;
            }
            id = new_id();
        }
        if yaml_path(&dir, &id).exists() || manifest_path(&dir, &id).exists() {
            continue;
        }
        let source = "kubeconfig.yaml".to_string();
        let Ok((rewritten, manifest_contexts, _contexts)) =
            rewrite_managed_kubeconfig(kubeconfig, &id, &source)
        else {
            continue;
        };
        let manifest = ManagedManifest {
            id: id.clone(),
            filename: source,
            sha256: digest_hex(rewritten.as_bytes()),
            contexts: manifest_contexts,
        };
        let Ok(manifest_bytes) = serde_json::to_vec_pretty(&manifest) else {
            continue;
        };
        if write_managed_file(&dir, &yaml_path(&dir, &id), rewritten.as_bytes()).is_err() {
            continue;
        }
        if write_managed_file(&dir, &manifest_path(&dir, &id), &manifest_bytes).is_err() {
            let _ = fs::remove_file(yaml_path(&dir, &id));
            continue;
        }
        let _ = fs::remove_file(&path);
    }
}

fn scan_entries_unlocked(root: &Path) -> Vec<ManagedEntry> {
    let dir = managed_dir(root);
    if managed_dir_is_symlink(&dir) {
        return Vec::new();
    }
    let Ok(read_dir) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if matches!(extension.as_str(), "yaml" | "yml") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut entries = Vec::new();
    for path in paths {
        let Some(stem) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !is_valid_id(&stem) {
            continue;
        }
        let manifest_file = manifest_path(&dir, &stem);
        let disabled = |error: String| ManagedEntry {
            id: stem.clone(),
            name: "kubeconfig".to_string(),
            path: path.clone(),
            contexts: Vec::new(),
            error: Some(error),
        };
        let Ok(manifest_bytes) = fs::read(&manifest_file) else {
            entries.push(disabled(
                "Stored kubeconfig metadata is missing; remove and re-import it.".to_string(),
            ));
            continue;
        };
        let Ok(manifest) = serde_json::from_slice::<ManagedManifest>(&manifest_bytes) else {
            entries.push(disabled(
                "Stored kubeconfig metadata is invalid; remove and re-import it.".to_string(),
            ));
            continue;
        };
        if manifest.id != stem {
            entries.push(disabled(
                "Stored kubeconfig metadata does not match the file; remove and re-import it."
                    .to_string(),
            ));
            continue;
        }
        let Ok(yaml_bytes) = fs::read(&path) else {
            entries.push(disabled(
                "Stored kubeconfig file could not be read; remove and re-import it.".to_string(),
            ));
            continue;
        };
        if digest_hex(&yaml_bytes) != manifest.sha256 {
            entries.push(ManagedEntry {
                id: stem.clone(),
                name: manifest.filename.clone(),
                path: path.clone(),
                contexts: Vec::new(),
                error: Some(
                    "Stored kubeconfig was modified on disk; remove and re-import it in Catalog."
                        .to_string(),
                ),
            });
            continue;
        }
        let Ok(text) = String::from_utf8(yaml_bytes) else {
            entries.push(disabled(
                "Stored kubeconfig is not valid UTF-8; remove and re-import it.".to_string(),
            ));
            continue;
        };
        let Ok(kubeconfig) = Kubeconfig::from_yaml(&text) else {
            entries.push(disabled(
                "Stored kubeconfig is invalid; remove and re-import it.".to_string(),
            ));
            continue;
        };
        let listed = core_list_contexts(&kubeconfig);
        let display: HashMap<String, String> = manifest
            .contexts
            .iter()
            .map(|ctx| (ctx.name.clone(), ctx.display_name.clone()))
            .collect();
        let mut contexts = Vec::new();
        let mut okay = true;
        for info in listed {
            let Some(kind) = info.name.strip_prefix(MANAGED_PREFIX) else {
                okay = false;
                break;
            };
            if managed_context_id(&info.name) != Some(stem.as_str()) || kind.is_empty() {
                okay = false;
                break;
            }
            let Some(display_name) = display.get(&info.name).cloned() else {
                okay = false;
                break;
            };
            contexts.push(ContextInfo {
                display_name: Some(display_name),
                source: Some(manifest.filename.clone()),
                managed: Some(true),
                current: false,
                ..info
            });
        }
        if !okay || contexts.is_empty() || contexts.len() != manifest.contexts.len() {
            entries.push(disabled(
                "Stored kubeconfig does not match its manifest; remove and re-import it."
                    .to_string(),
            ));
            continue;
        }
        entries.push(ManagedEntry {
            id: stem,
            name: manifest.filename,
            path,
            contexts,
            error: None,
        });
    }
    entries
}

fn managed_entries_in(root: &Path) -> Vec<ManagedEntry> {
    let Ok(_guard) = io_lock().lock() else {
        return Vec::new();
    };
    ensure_migrated_unlocked(root);
    scan_entries_unlocked(root)
}

pub(crate) fn saved_kubeconfigs_in(root: &Path) -> Vec<Value> {
    managed_entries_in(root)
        .into_iter()
        .map(|entry| {
            let mut value = json!({
                "id": entry.id,
                "name": entry.name,
                "contexts": entry.contexts,
            });
            if let Some(error) = entry.error {
                value["error"] = Value::String(error);
            }
            value
        })
        .collect()
}

pub(crate) fn managed_contexts_in(root: &Path) -> Vec<ContextInfo> {
    let mut contexts = Vec::new();
    for entry in managed_entries_in(root) {
        if entry.error.is_some() {
            continue;
        }
        for context in entry.contexts {
            if !contexts
                .iter()
                .any(|existing: &ContextInfo| existing.name == context.name)
            {
                contexts.push(context);
            }
        }
    }
    contexts
}

/// Resolve a reserved managed context alias to its private kubeconfig path.
/// Missing/invalid aliases are an error; never fall back to the default file.
pub(crate) fn resolve_managed_context_in(root: &Path, alias: &str) -> ApiResult<Option<PathBuf>> {
    if !is_reserved_managed_context(alias) {
        return Ok(None);
    }
    let Some(id) = managed_context_id(alias) else {
        return Err(util::invalid_argument(
            "managed kubeconfig context name is invalid",
        ));
    };
    let entries = managed_entries_in(root);
    for entry in &entries {
        if entry.id == id && entry.error.is_none() {
            if entry.contexts.iter().any(|context| context.name == alias) {
                return Ok(Some(entry.path.clone()));
            }
            return Err(util::not_found(format!(
                "managed kubeconfig context {alias:?} no longer exists; re-attach the file in Catalog"
            )));
        }
    }
    Err(util::not_found(format!(
        "managed kubeconfig context {alias:?} is missing or invalid; re-attach or remove it in Catalog"
    )))
}

pub(crate) fn save_kubeconfig_to(
    root: &Path,
    yaml: &str,
    filename: Option<&str>,
) -> ApiResult<(PathBuf, Vec<ContextInfo>, String)> {
    let _guard = io_lock()
        .lock()
        .map_err(|_| util::other("kubeconfig store lock poisoned"))?;
    if managed_dir_is_symlink(&managed_dir(root)) {
        return Err(util::other(
            "managed kubeconfig directory is a symlink; refusing to store kubeconfig",
        ));
    }
    ensure_migrated_unlocked(root);
    let kubeconfig = validate_kubeconfig_yaml(yaml)?;
    let dir = managed_dir(root);
    let source = sanitize_filename_label(filename);
    let mut id = new_id();
    for _ in 0..8 {
        if !yaml_path(&dir, &id).exists() && !manifest_path(&dir, &id).exists() {
            break;
        }
        id = new_id();
    }
    if yaml_path(&dir, &id).exists() || manifest_path(&dir, &id).exists() {
        return Err(util::other("failed to allocate managed kubeconfig id"));
    }
    let (rewritten, manifest_contexts, contexts) =
        rewrite_managed_kubeconfig(kubeconfig, &id, &source)?;
    let manifest = ManagedManifest {
        id: id.clone(),
        filename: source.clone(),
        sha256: digest_hex(rewritten.as_bytes()),
        contexts: manifest_contexts,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|_| util::other("failed to serialize managed kubeconfig manifest"))?;
    let path = yaml_path(&dir, &id);
    write_managed_file(&dir, &path, rewritten.as_bytes())?;
    if let Err(err) = write_managed_file(&dir, &manifest_path(&dir, &id), &manifest_bytes) {
        let _ = fs::remove_file(&path);
        return Err(err);
    }
    Ok((path, contexts, source))
}

pub(crate) fn remove_kubeconfig_in(root: &Path, id: &str) -> ApiResult<Value> {
    let _guard = io_lock()
        .lock()
        .map_err(|_| util::other("kubeconfig store lock poisoned"))?;
    let id = id.trim();
    if !is_valid_id(id) {
        return Err(util::invalid_argument("managed kubeconfig id is invalid"));
    }
    let dir = managed_dir(root);
    if managed_dir_is_symlink(&dir) {
        return Err(util::other(
            "managed kubeconfig directory is a symlink; refusing to remove",
        ));
    }
    ensure_migrated_unlocked(root);
    let yaml = yaml_path(&dir, id);
    let manifest_file = manifest_path(&dir, id);
    let contexts: Vec<String> = fs::read(&manifest_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ManagedManifest>(&bytes).ok())
        .map(|manifest| manifest.contexts.into_iter().map(|ctx| ctx.name).collect())
        .unwrap_or_default();
    let mut removed = false;
    for path in [&yaml, &manifest_file] {
        match fs::remove_file(path) {
            Ok(()) => removed = true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(util::other("failed to remove managed kubeconfig")),
        }
    }
    Ok(json!({
        "removed": removed,
        "contexts": contexts,
    }))
}

pub(crate) fn notices_in(root: &Path) -> Vec<String> {
    let mut notices = Vec::new();
    let managed = managed_contexts_in(root);
    if load_kubeconfig(None).is_err() && !managed.is_empty() {
        notices.push(
            "Default kubeconfig is unavailable or invalid; showing attached managed kubeconfigs only."
                .to_string(),
        );
    }
    notices
}

/// Validate and attach a kubeconfig as a private managed copy.
#[tauri::command]
pub fn kubeconfig_add(yaml: String, filename: Option<String>) -> ApiResult<Value> {
    let root = state_paths().root;
    let (_path, contexts, source) = save_kubeconfig_to(&root, &yaml, filename.as_deref())?;
    let id = contexts
        .first()
        .and_then(|context| managed_context_id(&context.name))
        .map(str::to_string)
        .ok_or_else(|| util::other("managed kubeconfig id unavailable"))?;
    Ok(json!({
        "id": id,
        "name": source,
        "contexts": contexts,
    }))
}

/// List attached managed kubeconfigs with their non-secret contexts.
#[tauri::command]
pub fn kubeconfig_saved_list() -> ApiResult<Vec<Value>> {
    Ok(saved_kubeconfigs_in(&state_paths().root))
}

/// Remove an attached managed kubeconfig copy (never touches the original file).
#[tauri::command]
pub fn kubeconfig_remove(id: String) -> ApiResult<Value> {
    remove_kubeconfig_in(&state_paths().root, &id)
}

/// Non-blocking notices about the default kubeconfig when attached files exist.
#[tauri::command]
pub fn kubeconfig_notices() -> ApiResult<Vec<String>> {
    Ok(notices_in(&state_paths().root))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "apiVersion: v1\nkind: Config\ncurrent-context: dev\nclusters:\n- name: dev-cluster\n  cluster:\n    server: https://dev.example.invalid:6443\nusers:\n- name: dev-user\n  user:\n    token: test-token-placeholder\ncontexts:\n- name: dev\n  context:\n    cluster: dev-cluster\n    user: dev-user\n    namespace: development\n";

    #[test]
    fn saves_rewrites_contexts_and_lists_without_secrets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let (path, contexts, source) =
            save_kubeconfig_to(&root, SAMPLE, Some("prod.yaml")).expect("save");
        assert_eq!(source, "prod.yaml");
        assert!(path.starts_with(root.join("kubeconfigs")));
        assert_eq!(contexts.len(), 1);
        let alias = &contexts[0].name;
        assert!(alias.starts_with(MANAGED_PREFIX));
        assert_eq!(managed_context_id(alias).map(|id| id.len()), Some(ID_LEN));
        assert_eq!(contexts[0].display_name.as_deref(), Some("dev"));
        assert_eq!(contexts[0].source.as_deref(), Some("prod.yaml"));
        assert_eq!(contexts[0].managed, Some(true));
        assert!(!contexts[0].current);
        assert_eq!(contexts[0].namespace.as_deref(), Some("development"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Stored copy rewrote context names and current-context, original file untouched.
        let stored = fs::read_to_string(&path).expect("read stored");
        assert!(stored.contains(alias));
        assert!(stored.contains(&format!("current-context: {alias}")));
        assert!(stored.contains("test-token-placeholder"));
        let saved = saved_kubeconfigs_in(&root);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["name"], json!("prod.yaml"));
        assert_eq!(saved[0]["contexts"][0]["name"], json!(alias));
        assert_eq!(saved[0]["contexts"][0]["display_name"], json!("dev"));
        let saved_text = saved[0].to_string();
        assert!(!saved_text.contains("test-token-placeholder"));
        assert!(!saved_text.contains("sha256"));
        assert!(!saved_text.contains("state/kubeconfigs"));
        // resolve managed alias returns private file path; managed list works.
        assert_eq!(
            resolve_managed_context_in(&root, alias).expect("resolve"),
            Some(path.clone())
        );
        assert_eq!(managed_contexts_in(&root).len(), 1);
    }

    #[test]
    fn rejects_invalid_and_relative_paths_without_leaking_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let err = save_kubeconfig_to(&root, "", None).expect_err("empty rejected");
        assert_eq!(err.reason, "InvalidArgument");
        let err = save_kubeconfig_to(&root, "not: [valid secret-token-marker", None)
            .expect_err("bad yaml rejected");
        assert_eq!(err.reason, "InvalidArgument");
        assert!(!err.message.contains("secret-token-marker"));
        let err = save_kubeconfig_to(&root, "apiVersion: v1\nkind: Config\ncontexts: []\n", None)
            .expect_err("no contexts rejected");
        assert_eq!(err.reason, "InvalidArgument");
        let relative = "apiVersion: v1\nkind: Config\ncurrent-context: dev\nclusters:\n- name: c\n  cluster:\n    server: https://x.invalid\n    certificate-authority: certs/ca.crt\nusers:\n- name: u\n  user:\n    token: secret-token-marker\ncontexts:\n- name: dev\n  context:\n    cluster: c\n    user: u\n";
        let err = save_kubeconfig_to(&root, relative, None).expect_err("relative rejected");
        assert_eq!(err.reason, "InvalidArgument");
        assert!(err.message.contains("relative"));
        assert!(!err.message.contains("secret-token-marker"));
        let relative_exec = "apiVersion: v1\nkind: Config\ncurrent-context: dev\nclusters:\n- name: c\n  cluster:\n    server: https://x.invalid\nusers:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1\n      command: ./auth-plugin\ncontexts:\n- name: dev\n  context:\n    cluster: c\n    user: u\n";
        assert!(save_kubeconfig_to(&root, relative_exec, None).is_err());
        let bare_exec = "apiVersion: v1\nkind: Config\ncurrent-context: dev\nclusters:\n- name: c\n  cluster:\n    server: https://x.invalid\nusers:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1\n      command: aws\ncontexts:\n- name: dev\n  context:\n    cluster: c\n    user: u\n";
        assert!(save_kubeconfig_to(&root, bare_exec, Some("aws.yaml")).is_ok());
        let entries: Vec<_> = fs::read_dir(root.join("kubeconfigs"))
            .map(|dir| dir.flatten().collect())
            .unwrap_or_default();
        // Only the valid bare-exec import remains.
        assert_eq!(entries.len(), 2, "yaml + manifest for valid import only");
    }

    #[test]
    fn tampered_copy_is_disabled_and_missing_alias_never_falls_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let (path, contexts, _source) =
            save_kubeconfig_to(&root, SAMPLE, Some("prod.yaml")).expect("save");
        let alias = contexts[0].name.clone();
        // Modify the stored private copy: digest mismatch disables it.
        let mut stored = fs::read_to_string(&path).expect("read");
        stored.push_str("\n# changed\n");
        fs::write(&path, stored).expect("tamper");
        let saved = saved_kubeconfigs_in(&root);
        assert_eq!(saved.len(), 1);
        assert!(saved[0]["error"].as_str().is_some());
        let err = resolve_managed_context_in(&root, &alias).expect_err("tampered rejected");
        assert_eq!(err.reason, "NotFound");
        // Plain/reserved invalid aliases are errors, never default fallback.
        assert!(
            resolve_managed_context_in(&root, "fl-managed-not-an-id")
                .expect_err("bad alias")
                .reason
                == "InvalidArgument"
        );
        assert_eq!(
            resolve_managed_context_in(&root, "plain-default-context").expect("not managed"),
            None
        );
    }

    #[test]
    fn removes_by_id_and_migrates_legacy_copies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let dir_path = root.join("kubeconfigs");
        fs::create_dir_all(&dir_path).expect("dir");
        let legacy = dir_path.join("11111111-2222-3333-4444-555555555555.yaml");
        fs::write(&legacy, SAMPLE).expect("legacy");
        let migrated = managed_contexts_in(&root);
        assert_eq!(migrated.len(), 1);
        assert!(migrated[0].name.starts_with(MANAGED_PREFIX));
        assert!(
            !legacy.exists(),
            "legacy copy migrated atomically and removed"
        );
        let (path, contexts, _source) =
            save_kubeconfig_to(&root, SAMPLE, Some("again.yaml")).expect("save");
        let id = managed_context_id(&contexts[0].name)
            .expect("id")
            .to_string();
        let result = remove_kubeconfig_in(&root, &id).expect("remove");
        assert_eq!(result["removed"], json!(true));
        assert!(!path.exists());
        assert!(remove_kubeconfig_in(&root, "../escape").is_err());
    }

    #[test]
    fn only_migrates_canonical_uuid_legacy_copies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let dir_path = root.join("kubeconfigs");
        fs::create_dir_all(&dir_path).expect("dir");
        // Arbitrary valid YAML must not be migrated or deleted.
        let arbitrary = dir_path.join("notes.yaml");
        fs::write(&arbitrary, SAMPLE).expect("arbitrary");
        // A new-format 12-hex file missing its manifest stays disabled.
        let missing_manifest = dir_path.join("abcdef123456.yaml");
        fs::write(&missing_manifest, SAMPLE).expect("12hex");
        let legacy = dir_path.join("11111111-2222-4333-8444-555555555555.yaml");
        fs::write(&legacy, SAMPLE).expect("legacy");
        let saved = saved_kubeconfigs_in(&root);
        assert!(arbitrary.exists(), "arbitrary yaml untouched");
        assert!(
            missing_manifest.exists(),
            "manifest-less 12hex file untouched"
        );
        assert!(!legacy.exists(), "canonical legacy uuid migrated");
        assert_eq!(saved.len(), 2, "migrated + disabled 12hex entry");
        let disabled = saved
            .iter()
            .find(|entry| entry["id"] == json!("abcdef123456"))
            .expect("disabled entry");
        assert!(disabled["error"].as_str().is_some());
        let valid = saved
            .iter()
            .find(|entry| entry["id"] != json!("abcdef123456"))
            .expect("migrated entry");
        assert!(
            valid["contexts"][0]["name"]
                .as_str()
                .unwrap()
                .starts_with(MANAGED_PREFIX)
        );
    }

    #[test]
    fn handles_unicode_alias_without_panicking() {
        assert_eq!(managed_context_id("fl-managed-éééééééééééé-0-x"), None);
        assert_eq!(managed_context_id("fl-managed-é"), None);
        assert_eq!(
            managed_context_id("fl-managed-abcdef123456-0-é"),
            Some("abcdef123456")
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_managed_directory() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let target = dir.path().join("target");
        fs::create_dir_all(&target).expect("target");
        fs::create_dir_all(&root).expect("root");
        symlink(&target, root.join("kubeconfigs")).expect("symlink");
        assert!(saved_kubeconfigs_in(&root).is_empty());
        assert!(save_kubeconfig_to(&root, SAMPLE, Some("x.yaml")).is_err());
        assert!(remove_kubeconfig_in(&root, "abcdef123456").is_err());
    }
}
