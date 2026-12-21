//! CLI/TUI plugin manifests, strict argv rendering and shell-free execution.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use freelens_core::write_private_file;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::error::ExtensionError;
use crate::manifest::validate_extension_name;
use crate::util::{default_data_root, ensure_private_dir, remove_path_any};

/// Default plugin execution timeout when `timeout_seconds` is omitted.
pub const DEFAULT_PLUGIN_TIMEOUT_SECONDS: u64 = 30;
/// Maximum allowed plugin timeout in seconds.
pub const MAX_PLUGIN_TIMEOUT_SECONDS: u64 = 300;
/// Bounded stdout/stderr capture limit per stream (1 MiB).
pub const DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES: usize = 1024 * 1024;

/// Risk classification for a CLI/TUI plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginRisk {
    ReadOnly,
    Mutating,
}

impl PluginRisk {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Mutating => "mutating",
        }
    }
}

impl fmt::Display for PluginRisk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_required() -> bool {
    true
}

/// Placeholder accepted by a plugin argument template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginPlaceholder {
    pub name: String,
    #[serde(default = "default_required")]
    pub required: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

/// CLI/TUI plugin manifest (JSON or YAML on install, stored as private JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub name: String,
    pub description: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub placeholders: Vec<PluginPlaceholder>,
    pub risk: PluginRisk,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    #[serde(default)]
    pub output: Option<String>,
    /// If set, the child runs with a cleared environment and only these
    /// environment variables are forwarded when present in the parent.
    #[serde(default)]
    pub env_allowlist: Option<Vec<String>>,
}

impl PluginManifest {
    /// Effective timeout, defaulting to 30 seconds and clamped to 1..=300.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(
            self.timeout_seconds
                .unwrap_or(DEFAULT_PLUGIN_TIMEOUT_SECONDS)
                .clamp(1, MAX_PLUGIN_TIMEOUT_SECONDS),
        )
    }

    /// Whether callers must confirm before running this plugin.
    #[must_use]
    pub fn requires_confirmation(&self) -> bool {
        matches!(self.risk, PluginRisk::Mutating)
    }

    /// Validate this manifest against the plugin ABI.
    pub fn validate(&self) -> Result<(), ExtensionError> {
        validate_plugin_manifest(self)
    }
}

/// Result of a bounded, shell-free plugin execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRunResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub truncated: bool,
    pub omitted_bytes: usize,
}

fn validate_plugin_name(name: &str) -> Result<(), ExtensionError> {
    validate_extension_name(name).map_err(|_| {
        ExtensionError::InvalidPluginManifest(format!(
            "invalid plugin name {name:?}: must match [a-z0-9][a-z0-9-]{{0,63}}"
        ))
    })
}

fn is_valid_placeholder_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    name.len() <= 64 && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

enum TemplatePart<'a> {
    Literal(&'a str),
    Placeholder(&'a str),
}

fn parse_template_arg(arg: &str) -> Result<Vec<TemplatePart<'_>>, ExtensionError> {
    let bytes = arg.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0;
    let mut literal_start = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                if literal_start < index {
                    parts.push(TemplatePart::Literal(&arg[literal_start..index]));
                }
                let Some(close_rel) = arg[index + 1..].find('}') else {
                    return Err(ExtensionError::InvalidPluginManifest(format!(
                        "unterminated placeholder in argument {arg:?}"
                    )));
                };
                let close = index + 1 + close_rel;
                let name = &arg[index + 1..close];
                if !is_valid_placeholder_name(name) {
                    return Err(ExtensionError::InvalidPluginManifest(format!(
                        "invalid placeholder {{{name}}} in argument {arg:?}"
                    )));
                }
                parts.push(TemplatePart::Placeholder(name));
                index = close + 1;
                literal_start = index;
            }
            b'}' => {
                return Err(ExtensionError::InvalidPluginManifest(format!(
                    "unmatched '}}' in argument {arg:?}"
                )));
            }
            _ => {
                index += 1;
            }
        }
    }
    if literal_start < arg.len() {
        parts.push(TemplatePart::Literal(&arg[literal_start..]));
    }
    Ok(parts)
}

/// Validate a plugin manifest: name, command, timeout, placeholder declaration
/// uniqueness and template references.
pub fn validate_plugin_manifest(manifest: &PluginManifest) -> Result<(), ExtensionError> {
    validate_plugin_name(&manifest.name)?;
    if manifest.command.trim().is_empty() {
        return Err(ExtensionError::InvalidPluginManifest(
            "command must not be empty".to_string(),
        ));
    }
    if manifest.command.contains('\0') {
        return Err(ExtensionError::InvalidPluginManifest(
            "command must not contain NUL".to_string(),
        ));
    }
    if let Some(seconds) = manifest.timeout_seconds
        && !(1..=MAX_PLUGIN_TIMEOUT_SECONDS).contains(&seconds)
    {
        return Err(ExtensionError::InvalidPluginManifest(format!(
            "timeout_seconds must be between 1 and {MAX_PLUGIN_TIMEOUT_SECONDS}"
        )));
    }
    if let Some(allowlist) = &manifest.env_allowlist {
        for name in allowlist {
            if name.is_empty()
                || name.len() > 128
                || name.trim().is_empty()
                || name.contains('\0')
                || name.contains('=')
            {
                return Err(ExtensionError::InvalidPluginManifest(format!(
                    "invalid env_allowlist variable name {name:?}: must be non-empty, at most 128 characters and contain no NUL or '='"
                )));
            }
        }
    }
    let mut declared = BTreeSet::new();
    for placeholder in &manifest.placeholders {
        if !is_valid_placeholder_name(&placeholder.name) {
            return Err(ExtensionError::InvalidPluginManifest(format!(
                "invalid placeholder name {:?}: must be an identifier",
                placeholder.name
            )));
        }
        if !declared.insert(placeholder.name.as_str()) {
            return Err(ExtensionError::InvalidPluginManifest(format!(
                "duplicate placeholder {:?}",
                placeholder.name
            )));
        }
    }
    for arg in &manifest.args {
        for part in parse_template_arg(arg)? {
            if let TemplatePart::Placeholder(name) = part
                && !declared.contains(name)
            {
                return Err(ExtensionError::InvalidPluginManifest(format!(
                    "placeholder {{{name}}} in arguments is not declared"
                )));
            }
        }
    }
    Ok(())
}

/// Render a plugin argument template into argv.
///
/// `{key}` occurrences are replaced literally within each template argument.
/// Values are never shell-split, quoted or re-expanded: spaces and shell
/// metacharacters stay inside the same single argv element. Unknown provided
/// keys are rejected; a missing required placeholder without a default errors;
/// defaults apply when provided is absent; an optional placeholder without a
/// default renders as the empty string. Literal braces in templates are not
/// supported and are rejected during validation.
pub fn render_plugin_args(
    manifest: &PluginManifest,
    provided: &BTreeMap<String, String>,
) -> Result<Vec<String>, ExtensionError> {
    validate_plugin_manifest(manifest)?;
    let declared: BTreeSet<&str> = manifest
        .placeholders
        .iter()
        .map(|placeholder| placeholder.name.as_str())
        .collect();
    for key in provided.keys() {
        if !declared.contains(key.as_str()) {
            return Err(ExtensionError::InvalidPluginManifest(format!(
                "unknown placeholder {key:?} provided"
            )));
        }
    }
    let mut values: BTreeMap<&str, String> = BTreeMap::new();
    for placeholder in &manifest.placeholders {
        let value = if let Some(value) = provided.get(&placeholder.name) {
            value.clone()
        } else if let Some(default) = &placeholder.default {
            default.clone()
        } else if placeholder.required {
            return Err(ExtensionError::InvalidPluginManifest(format!(
                "missing required placeholder {:?}",
                placeholder.name
            )));
        } else {
            String::new()
        };
        values.insert(placeholder.name.as_str(), value);
    }
    let mut rendered = Vec::with_capacity(manifest.args.len());
    for arg in &manifest.args {
        let mut output = String::with_capacity(arg.len());
        for part in parse_template_arg(arg)? {
            match part {
                TemplatePart::Literal(text) => output.push_str(text),
                TemplatePart::Placeholder(name) => {
                    let value = values.get(name).ok_or_else(|| {
                        ExtensionError::InvalidPluginManifest(format!(
                            "placeholder {{{name}}} is not declared"
                        ))
                    })?;
                    output.push_str(value);
                }
            }
        }
        rendered.push(output);
    }
    Ok(rendered)
}

/// Registry of CLI/TUI plugin manifests stored as private `<name>.json` files.
#[derive(Debug, Clone)]
pub struct PluginRegistry {
    root: PathBuf,
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::new(default_data_root("FREELENS_PLUGINS_DIR", "plugins"))
    }
}

impl PluginRegistry {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// List installed plugin manifests sorted by name.
    pub fn list(&self) -> Result<Vec<PluginManifest>, ExtensionError> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(ExtensionError::Io(err)),
        };
        let mut candidates: Vec<(String, u8, PathBuf)> = Vec::new();
        for entry in entries {
            let entry = entry?;
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if !file_type.is_file() {
                continue;
            }
            let path = entry.path();
            let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
                continue;
            };
            let priority = match extension {
                "json" => 0_u8,
                "yaml" | "yml" => 1_u8,
                _ => continue,
            };
            let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            candidates.push((stem.to_string(), priority, path));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut seen = BTreeSet::new();
        let mut manifests = Vec::new();
        for (stem, _priority, path) in candidates {
            if !seen.insert(stem.clone()) {
                continue;
            }
            let manifest = read_plugin_manifest_file(&path)?;
            if manifest.name != stem {
                return Err(ExtensionError::InvalidPluginManifest(format!(
                    "manifest name {:?} does not match file name {stem:?}",
                    manifest.name
                )));
            }
            manifests.push(manifest);
        }
        Ok(manifests)
    }

    /// Fetch one installed plugin manifest by name.
    pub fn get(&self, name: &str) -> Result<PluginManifest, ExtensionError> {
        validate_plugin_name(name)?;
        for extension in ["json", "yaml", "yml"] {
            let path = self.root.join(format!("{name}.{extension}"));
            if fs::symlink_metadata(&path).is_ok() {
                let manifest = read_plugin_manifest_file(&path)?;
                if manifest.name != name {
                    return Err(ExtensionError::InvalidPluginManifest(format!(
                        "manifest name {:?} does not match requested name {name:?}",
                        manifest.name
                    )));
                }
                return Ok(manifest);
            }
        }
        Err(ExtensionError::NotFound(format!("plugin {name:?}")))
    }

    /// Parse a JSON or YAML plugin manifest, validate it and write private JSON.
    pub fn install_manifest_str(
        &self,
        yaml_or_json: &str,
    ) -> Result<PluginManifest, ExtensionError> {
        let manifest = parse_plugin_manifest(yaml_or_json)?;
        ensure_private_dir(&self.root)?;
        let path = self.root.join(format!("{}.json", manifest.name));
        let bytes = serde_json::to_vec_pretty(&manifest)?;
        write_private_file(&path, &bytes).map_err(ExtensionError::Core)?;
        Ok(manifest)
    }

    /// Read, parse (JSON or YAML), validate and install a plugin manifest file.
    pub fn install_file(&self, path: &Path) -> Result<PluginManifest, ExtensionError> {
        let text = fs::read_to_string(path)?;
        self.install_manifest_str(&text)
    }

    /// Remove an installed plugin manifest.
    pub fn remove(&self, name: &str) -> Result<(), ExtensionError> {
        validate_plugin_name(name)?;
        let mut removed = false;
        for extension in ["json", "yaml", "yml"] {
            let path = self.root.join(format!("{name}.{extension}"));
            if fs::symlink_metadata(&path).is_ok() {
                remove_path_any(&path)?;
                removed = true;
            }
        }
        if removed {
            Ok(())
        } else {
            Err(ExtensionError::NotFound(format!("plugin {name:?}")))
        }
    }
}

fn parse_plugin_manifest(input: &str) -> Result<PluginManifest, ExtensionError> {
    match serde_json::from_str::<PluginManifest>(input) {
        Ok(manifest) => {
            validate_plugin_manifest(&manifest)?;
            Ok(manifest)
        }
        Err(json_err) => match serde_yaml_ng::from_str::<PluginManifest>(input) {
            Ok(manifest) => {
                validate_plugin_manifest(&manifest)?;
                Ok(manifest)
            }
            Err(yaml_err) => Err(ExtensionError::InvalidPluginManifest(format!(
                "not valid JSON ({json_err}) or YAML ({yaml_err})"
            ))),
        },
    }
}

fn read_plugin_manifest_file(path: &Path) -> Result<PluginManifest, ExtensionError> {
    let metadata = fs::symlink_metadata(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ExtensionError::NotFound(format!("plugin manifest {}", path.display()))
        } else {
            ExtensionError::Io(err)
        }
    })?;
    if metadata.file_type().is_symlink() {
        return Err(ExtensionError::UnsafePath(format!(
            "plugin manifest {} must not be a symlink",
            path.display()
        )));
    }
    if !metadata.is_file() {
        return Err(ExtensionError::Message(format!(
            "plugin manifest {} is not a regular file",
            path.display()
        )));
    }
    let text = fs::read_to_string(path)?;
    parse_plugin_manifest(&text)
}

struct CaptureState {
    bytes: Vec<u8>,
    omitted: usize,
    cap: usize,
}

impl CaptureState {
    fn new(cap: usize) -> Self {
        Self {
            bytes: Vec::new(),
            omitted: 0,
            cap,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        let remaining = self.cap.saturating_sub(self.bytes.len());
        if remaining >= chunk.len() {
            self.bytes.extend_from_slice(chunk);
        } else {
            if remaining > 0 {
                self.bytes.extend_from_slice(&chunk[..remaining]);
            }
            self.omitted += chunk.len() - remaining;
        }
    }
}

async fn capture_stream<R: AsyncRead + Unpin>(mut reader: R, state: Arc<AsyncMutex<CaptureState>>) {
    let mut buffer = [0_u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => {
                let mut guard = state.lock().await;
                guard.push(&buffer[..count]);
            }
            Err(_) => break,
        }
    }
}

async fn finish_reader(handle: Option<JoinHandle<()>>, grace: Duration) {
    if let Some(mut handle) = handle
        && tokio::time::timeout(grace, &mut handle).await.is_err()
    {
        handle.abort();
        let _ = handle.await;
    }
}

/// Kill the process group led by `pid` (if any) on Unix.
///
/// The child is spawned with `process_group(0)`, so its process group ID
/// equals its PID. A negative PID passed to `kill(2)` targets the whole group.
#[cfg(unix)]
fn kill_process_group(pid: Option<u32>) {
    let Some(pid) = pid else {
        return;
    };
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pgid <= 1 {
        return;
    }
    // SAFETY: `kill` with a negative PID sends SIGKILL to the process group
    // created for this child via `process_group(0)`; no Rust memory is
    // aliased or mutated by this call.
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: Option<u32>) {}

/// Execute a plugin without a shell, in its own process group on Unix, with
/// either inherited environment or the manifest's `env_allowlist`, null stdin,
/// piped/bounded stdout+stderr capture, a timeout that kills the entire
/// process group, and a head-only output cap of 1 MiB per stream.
pub async fn run_plugin(
    manifest: &PluginManifest,
    rendered_args: &[String],
    timeout: Option<Duration>,
) -> Result<PluginRunResult, ExtensionError> {
    validate_plugin_manifest(manifest)?;
    let mut command = Command::new(&manifest.command);
    command
        .args(rendered_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    if let Some(allowlist) = &manifest.env_allowlist {
        command.env_clear();
        for name in allowlist {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    let mut child = command.spawn().map_err(|err| {
        ExtensionError::Message(format!(
            "failed to start plugin command {:?}: {err}",
            manifest.command
        ))
    })?;
    let child_pid = child.id();
    let out_state = Arc::new(AsyncMutex::new(CaptureState::new(
        DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES,
    )));
    let err_state = Arc::new(AsyncMutex::new(CaptureState::new(
        DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES,
    )));
    let out_task = child
        .stdout
        .take()
        .map(|stream| tokio::spawn(capture_stream(stream, out_state.clone())));
    let err_task = child
        .stderr
        .take()
        .map(|stream| tokio::spawn(capture_stream(stream, err_state.clone())));

    let effective_timeout = timeout.unwrap_or_else(|| manifest.timeout());
    let mut timed_out = false;
    let status = match tokio::time::timeout(effective_timeout, child.wait()).await {
        Ok(Ok(status)) => {
            kill_process_group(child_pid);
            Some(status)
        }
        Ok(Err(err)) => {
            kill_process_group(child_pid);
            let _ = child.kill().await;
            let _ = child.wait().await;
            finish_reader(out_task, Duration::from_millis(50)).await;
            finish_reader(err_task, Duration::from_millis(50)).await;
            return Err(ExtensionError::Message(format!(
                "failed while waiting for plugin command: {err}"
            )));
        }
        Err(_) => {
            timed_out = true;
            kill_process_group(child_pid);
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
    };
    let grace = if timed_out {
        Duration::from_millis(100)
    } else {
        Duration::from_secs(2)
    };
    finish_reader(out_task, grace).await;
    finish_reader(err_task, grace).await;

    let (stdout_bytes, stdout_omitted) = {
        let guard = out_state.lock().await;
        (guard.bytes.clone(), guard.omitted)
    };
    let (stderr_bytes, stderr_omitted) = {
        let guard = err_state.lock().await;
        (guard.bytes.clone(), guard.omitted)
    };
    let omitted_bytes = stdout_omitted + stderr_omitted;
    let truncated = omitted_bytes > 0;
    let exit_code = if timed_out {
        None
    } else {
        status.and_then(|status| status.code())
    };
    Ok(PluginRunResult {
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        exit_code,
        timed_out,
        truncated,
        omitted_bytes,
    })
}
