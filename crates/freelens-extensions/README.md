# freelens-extensions

Extension and plugin subsystem for Freelens. It contains two
independent, cohesive components:

1. **Sandboxed extension host + capability broker** — a new manifest/ABI
   signed catalog installation, trusted signing keys and a
   deterministic sandboxed WASM runtime. It is **not** compatible with Freelens
   v2 npm/Electron extensions.
2. **CLI/TUI plugin system** — declarative command manifests, strict argv
   templating and shell-free bounded execution in an isolated process group.

All crate functionality is exposed from the crate root (`freelens_extensions`).

## A. Sandboxed extension host

### Manifest: `freelens-extension.json`

The manifest must be a JSON object at the root of the extension source
directory/folder. Unknown fields are rejected (`deny_unknown_fields`).

<!-- manifest-schema -->
```json
{
  "name": "hello-ext",
  "version": "1.0.0",
  "description": "Example extension",
  "author": "optional",
  "homepage": "https://example.invalid",
  "permissions": ["cluster.read", "resources.read"],
  "ui": "ui/index.html",
  "wasm": "bin/extension.wasm",
  "checksums": {
    "ui/index.html": "<64-hex sha256>",
    "bin/extension.wasm": "<64-hex sha256>"
  },
  "signature": "<128-hex ed25519 signature, optional>"
}
```

* `name`: lowercase identifier matching `[a-z0-9][a-z0-9-]{0,63}`.
* `version`: non-empty string (max 128 characters).
* `description`: required string.
* `author`, `homepage`: optional strings.
* `permissions`: list of exact permission strings:
  `cluster.read`, `resources.read`, `logs.read`, `events.read`,
  `metrics.read`, `actions.plan`, `audit.read`. Any other string fails
  deserialization. `Permission::all()`, `as_str()` and `Display` are provided.
* `ui`: optional relative HTML path.
* `wasm`: optional relative WASM module path.
* `checksums`: map of relative path → 64-hex SHA-256. Every file listed must
  exist as a regular non-symlink file in the source and match its digest.
  **Every declared `ui` and `wasm` file must be covered by `checksums`.**
  An extension without `ui`/`wasm` may have an empty checksums map.
* `signature`: optional hex Ed25519 signature over the canonical manifest
  bytes. No trusted key is baked in; default `install_from_dir` does not
  require a signature, while `install_from_dir_verified(_, true)` and
  signed/strict catalog installs verify it against trusted keys.

### Path safety and installation

`ExtensionRegistry` defaults to:
`$FREELENS_EXTENSIONS_DIR` → `$XDG_DATA_HOME/freelens/extensions` →
`$HOME/.local/share/freelens/extensions` → temp fallback.
`ExtensionRegistry::new(root)` uses an explicit root.

`install_from_dir(src)`:

1. Reads and validates `freelens-extension.json` without following symlinks.
2. Validates name, version, relative paths and checksum syntax.
3. Verifies every checksum entry against source bytes; requires checksums for
   `ui`/`wasm`; rejects symlinks at every path component and rejects UI files
   larger than **2 MiB** (`MAX_UI_HTML_BYTES`).
4. Copies the manifest and all checksum-listed files into a private staging
   directory under the registry root, then atomically renames it to
   `<root>/<name>/` (replacing an existing installation via a backup rename).
5. Persists `enabled: true` in `<root>/registry.json` using core
   `write_private_file` (atomic 0600 write). An extension with no registry
   entry is treated as disabled.

Registry API:

```rust
let registry = ExtensionRegistry::new(root);
let installed = registry.install_from_dir(src)?; // InstalledExtension
let listed = registry.list()?;                  // Vec<InstalledExtension>
let one = registry.get("hello-ext")?;           // InstalledExtension
registry.set_enabled("hello-ext", false)?;
let html = registry.read_ui_html("hello-ext")?; // enabled + checksum verified + CSP
let wasm = registry.wasm_path("hello-ext")?;    // enabled + checksum verified
let result = registry.run_wasm("hello-ext", "echo", serde_json::json!({}))?;
let installed = registry.install_from_catalog(&catalog_path, "hello-ext")?;
let installed = registry.install_from_dir_verified(src, true)?;
registry.verify_installed_signature("hello-ext")?;
registry.remove("hello-ext")?;
```

`InstalledExtension` fields: `name`, `version`, `description`, `permissions`,
`enabled`, `path`, `has_ui`, `has_wasm`, `signature_present`, `checksum_ok`.
`list()` recomputes `checksum_ok`; `install_from_dir` returns `checksum_ok: true`
after verification.

`read_ui_html` requires the extension to be enabled, `ui` configured, and the
file checksum to match. It removes any existing CSP `<meta>` tags and injects
one locked policy at the start of `<head>` (or prepends it when no `<head>`
exists):

```
default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src data:
```

`wasm_path` requires enabled + configured `wasm` + matching checksum and
returns the verified path. `run_wasm(name, method, params)` re-checks
installed/enabled/configured/checksum state and executes the verified module
with default `WasmLimits` (see below).

### Manifest signatures

`canonical_manifest_bytes(&manifest)` returns the deterministic signing bytes:
compact UTF-8 JSON of the manifest with `signature` set to `null`, in struct
field order (`name`, `version`, `description`, `author`, `homepage`,
`permissions`, `ui`, `wasm`, `checksums`, `signature`) with sorted map keys.
`verify_manifest_signature(dir, &manifest, public_key_hex)` verifies the hex
Ed25519 signature with `ed25519-dalek`; for interoperability it also accepts
compact sorted-key JSON of the unsigned manifest with `signature` omitted or
`null`. `dir` is accepted for ABI symmetry and is currently unused.

### Trusted keys and signature verification

`default_trusted_keys_path()` resolves `FREELENS_TRUSTED_KEYS_FILE` →
`$XDG_CONFIG_HOME/freelens/trusted-keys.json` →
`$HOME/.config/freelens/trusted-keys.json` → a temp fallback.

`load_trusted_keys()` reads that file when present and returns normalized
lowercase 64-hex Ed25519 public keys. The file may be a JSON array of hex
strings or:

```json
{ "keys": [{ "name": "release-key", "public_key": "<64-hex>" }] }
```

`FREELENS_TRUSTED_KEYS` (comma-separated hex keys) extends the file keys; every
key is validated as a 32-byte Ed25519 public key and duplicates are removed. A
missing key file yields no file keys (it is not an error); malformed keys or
JSON are errors.

* `verify_installed_signature(name)` loads the installed manifest, requires
  `signature` (`MissingSignature`), and verifies the canonical manifest bytes
  against any trusted key (`InvalidSignature` with a clear message when no
  keys are configured or none match).
* `install_from_dir_verified(src, require_signature)` verifies the source
  manifest under trusted keys before installing when `require_signature` is
  true; with false it delegates to `install_from_dir`.

### Catalog installation

`load_catalog(path)` parses JSON first and falls back to YAML. The document has
an optional `apiVersion` (also accepted as `api_version`) and an `entries`
array:

```json
{
  "apiVersion": "v1",
  "entries": [
    {
      "name": "hello-ext",
      "version": "1.0.0",
      "description": "Example extension",
      "author": "optional",
      "homepage": "https://example.invalid",
      "permissions": ["cluster.read"],
      "source": "extensions/hello-ext",
      "sha256": "<optional 64-hex>",
      "signature": "<optional 128-hex>"
    }
  ]
}
```

Names must match `[a-z0-9][a-z0-9-]{0,63}`; versions must be non-empty (max
128 chars); sources must be non-empty; duplicate names are rejected; at most
500 entries are accepted.

`install_from_catalog(catalog_path, name)` finds the entry and resolves
`source`:

* **Local path** (absolute, or relative to the catalog file's directory): a
  directory installed via `install_from_dir`, or a `.tar.gz` archive extracted
  safely into a temporary directory. When `sha256` is present on a directory,
  it is compared against `sha256_directory(dir)`, the sha256 of
  `freelens-extension.json`, or (for compatibility) a simple sorted
  `path || bytes` concatenation. The canonical directory digest is SHA-256
  over sorted `/`-separated relative paths and file contents:
  `u64_le(path_len) || path || u64_le(file_len) || bytes` per regular file.
  Symlinks and non-regular files in the source are rejected.
* **`http(s)` URL**: fetched with a 30 s read timeout and a 10 MiB cap
  (`MAX_CATALOG_ARCHIVE_BYTES`), optionally checked against `sha256` of the
  archive bytes, then extracted as `.tar.gz` into a temporary directory.

Archive requirements: gzip-compressed tar with regular files/directories only.
Absolute paths, `..` components, symlinks, hardlinks, special files, duplicate
entries and more than 4096 entries or 64 MiB total extracted data are
rejected. The manifest may be at the archive root or inside a single top-level
directory. The manifest name and version must match the catalog entry.

Signature policy:

* If `entry.signature` is present and trusted keys are configured, the
  manifest's canonical bytes are verified against that entry signature under
  any trusted key; failure is `InvalidSignature`.
* If `entry.signature` is absent, or no trusted keys are configured, the
  install is allowed unless strict mode is enabled.
* When `FREELENS_REQUIRE_SIGNED_EXTENSIONS=1` (or `true`), the manifest must
  carry `signature` (`MissingSignature`) and it must verify against a trusted
  key (`InvalidSignature` when no keys are configured or none match).
* Otherwise installation delegates to `install_from_dir` with its checksum
  verification.

### WASM runtime

WASM extensions are **pure sandboxed compute**: modules have no WASI, no host
imports, no cluster/filesystem/network access, and no clock or randomness.
Broker host calls remain available to web-frame/UI extensions through the host,
never to WASM modules.

`run_wasm_module(module_bytes, method, params, &limits) -> Result<Value, _>`:

* Rejects modules declaring any import (including WASI).
* Requires exports: `memory`, `freelens_alloc(len: i32) -> i32` and
  `freelens_handle(ptr: i32, len: i32) -> i32`.
* Host encodes request JSON `{ "method": <string>, "params": <value> }`, calls
  `freelens_alloc`, writes the request bytes into guest memory, calls
  `freelens_handle(ptr, len)`, then reads the response block: a 4-byte
  little-endian length followed by UTF-8 JSON bytes, parsed into a
  `serde_json::Value`.
* `WasmLimits { fuel, max_memory_bytes, max_io_bytes }` defaults to
  `50_000_000` fuel, 64 MiB guest memory and 8 MiB request/response payloads.
  Module bytes are capped at 16 MiB, table elements at 10,000, tables at 4 and
  memories/instances at 1. Fuel is consumed by `start` and both calls.
* Malformed modules, invalid pointers/bounds, memory-limit violations, traps,
  fuel exhaustion, oversized payloads and invalid JSON responses map to
  `ExtensionError::Wasm(message)` with a descriptive message (fuel exhaustion
  includes `fuel`).
* Execution is deterministic for a given module, method, params and limits
  (no host imports, time, randomness or environment).

### Capability broker

```rust
let ctx = BrokerContext { state, kubeconfig, client_label };
let result: serde_json::Value =
    handle_broker_request(&manifest, method, params, &ctx).await?;
```

Permissions are checked **before** parameter parsing or any cluster/session
call. Unknown methods return `ExtensionError::UnknownMethod`. There is no
generic shell/exec/arbitrary HTTP capability. Core errors are wrapped as
`ExtensionError::Core`; broker/manifest/plugin errors use the variants of
`ExtensionError`.

| Method | Required permission(s) | Parameters | Result |
| --- | --- | --- | --- |
| `contexts.list` | `cluster.read` | none | JSON array of `ContextInfo` from the kubeconfig (never secrets/tokens) |
| `cluster.summary` | `cluster.read` | `context?` | `ClusterSummary` (connects, enriches identity, discovers catalog) |
| `resources.list` | `resources.read` | `context?`, `kind` (required), `namespace?`, `all_namespaces?`, `label_selector?`, `field_selector?`, `limit?`, `continue_token?` | `{context, kind, items, truncated, continue_token}`; items are `ResourceSummary` (Secrets never include data) |
| `resources.get` | `resources.read` | `context?`, `kind`, `name`, `namespace?`, `detail?` (`"concise"`/`"detailed"` or bool) | `{context, kind, name, namespace, detail, summary, resource}`; `resource` is `redact_for_agent(value, detailed)` |
| `events.list` | `events.read` | `context?`, `namespace?`, `all_namespaces?`, `warning_only?`, `field_selector?`, `limit?` | `{context, events, count, truncated}` with summaries |
| `logs.get` | `logs.read` | `context?`, `pod` (required), `namespace?`, `container?`, `previous?`, `tail_lines?` (default 200, clamped ≤2000), `since_seconds?`, `grep?`, `max_bytes?` (default 64 KiB, clamped ≤1 MiB) | `{context, pod, namespace, container, text, truncated, omitted}`; resolves container, filters lines, redacts text, truncates |
| `metrics.top_pods` | `metrics.read` | `context?`, `namespace?`, `all_namespaces?` | `{context, pods}` (`PodUsage` entries) |
| `metrics.top_nodes` | `metrics.read` | `context?` | `{context, nodes}` (`NodeUsage` entries) |
| `diagnose.workload` | `resources.read` + `logs.read` + `events.read` | `context?`, `kind`, `name`, `namespace?` | `Diagnosis` |
| `audit.tail` | `audit.read` | `limit?` | JSON array of `AuditEvent` from `read_audit(&ctx.state, limit)` |
| `plan.change` | `actions.plan` | `context?`, `request` (`ChangeRequest`) | `ActionPlan` created with `client = "extension:<name>"`, 300 s TTL, `server_dry_run = false`; never approves or executes |

Every session uses `ConnectOptions { context: params.context, kubeconfig:
ctx.kubeconfig.clone(), ..Default::default() }`. `audit.tail` and
`contexts.list` do not open a cluster session.

## B. CLI/TUI plugin system

### Manifest

JSON or YAML (`deny_unknown_fields`):

```yaml
name: get-pods
description: List pods in a namespace
command: kubectl
args: ["get", "pods", "-n", "{namespace}", "-l", "{selector}"]
placeholders:
  - name: namespace
    required: false
    default: default
    description: Namespace to query
  - name: selector
    required: true
risk: read_only        # or: mutating
timeout_seconds: 30    # optional, validated 1..=300, default 30
output: text           # optional hint
env_allowlist:         # optional; if omitted the environment is inherited
  - PATH
  - KUBECONFIG
```

* `name` matches `[a-z0-9][a-z0-9-]{0,63}`.
* `command` is a non-empty binary path/name; no shell is used.
* `args` are argv template tokens. Placeholder syntax is `{name}` with
  identifier names (`[A-Za-z_][A-Za-z0-9_]*`). Every placeholder referenced in
  `args` must be declared; duplicate, invalid or undeclared placeholders are
  rejected. Literal braces in templates are not supported and are rejected.
* `placeholders[].required` defaults to `true`; `default` and `description` are
  optional.
* `risk` is exact `read_only` or `mutating`. `manifest.requires_confirmation()`
  returns `true` only for `mutating` (callers own confirmation/audit).
* `timeout_seconds` must be `1..=300` when present; `manifest.timeout()`
  defaults to 30 s and clamps for safety.
* `env_allowlist`: optional list of environment variable names (non-empty,
  max 128 characters, no NUL or `=`). When present, the child runs with
  `env_clear()` and only the listed variables that exist in the parent are
  forwarded (`PATH` is included only if listed). When absent, the environment
  is inherited as before.

`PluginRegistry` defaults to `$FREELENS_PLUGINS_DIR` →
`$XDG_DATA_HOME/freelens/plugins` → `$HOME/.local/share/freelens/plugins` →
temp fallback. `install_manifest_str(yaml_or_json)` and `install_file(path)`
parse JSON or YAML, validate, and atomically write private JSON to
`<root>/<name>.json` (0600 via core `write_private_file`), returning the
validated `PluginManifest`. `list()`/`get(name)` read `.json` and also
directly-placed `.yaml`/`.yml` manifests (JSON preferred per name);
`remove(name)` deletes matching stored files.

### Argument rendering

`render_plugin_args(manifest, &provided) -> Result<Vec<String>, _>`:

* Rejects unknown keys in `provided`.
* Missing required placeholder with a default applies the default; missing
  required without a default errors; optional missing without a default
  renders as the empty string.
* Replaces `{key}` occurrences inside each template argument with the value
  **literally**. Values are never shell-split, quoted, escaped or
  re-substituted: spaces and shell metacharacters stay inside the same argv
  element/substring, and `{other}` inside a value is preserved literally.
* Every template argument produces exactly one argv element.

### Execution

`run_plugin(manifest, rendered_args, timeout) -> Result<PluginRunResult, _>`:

* `tokio::process::Command::new(&manifest.command).args(rendered_args)` with
  `stdin = null`, piped stdout/stderr, `kill_on_drop(true)`, inherited
  environment (needed by kubectl/helm plugins) or the manifest's
  `env_allowlist` filtered environment, and **no shell**.
* On Unix the child is started in its own process group (`process_group(0)`,
  so PGID == child PID).
* Timeout: uses the passed `timeout` override or `manifest.timeout()`;
  on expiry the entire process group receives `SIGKILL`, plus the direct child
  is killed and reaped; `timed_out = true`, `exit_code = None`. Any remaining
  members of the process group are also killed after a normal exit so a plugin
  cannot leave background children behind.
* Capture is bounded to 1 MiB head per stream
  (`DEFAULT_PLUGIN_OUTPUT_LIMIT_BYTES`); excess bytes are drained/counted in
  `omitted_bytes`, with `truncated = omitted_bytes > 0`. Non-UTF-8 output is
  converted lossily.
* `PluginRunResult { stdout, stderr, exit_code, timed_out, truncated,
  omitted_bytes }`.
* Spawn/wait failures return an `ExtensionError`.

## Security model and limitations

* **No Freelens v2 compatibility.** Existing npm/Electron extensions are not
  loaded; UI is sandboxed HTML with a locked CSP.
* **WASM extensions are pure sandboxed compute.** Modules cannot import host
  functions or WASI, have no filesystem/network/cluster access and no clock or
  randomness. Execution is bounded by fuel, guest memory, table/instance
  limits and request/response byte caps in `WasmLimits`; violations become
  `ExtensionError::Wasm`. Broker host calls remain the mechanism for
  web-frame/UI extensions and are never available to WASM modules.
* **Broker is the only cluster boundary.** Extensions cannot open sockets or
  spawn processes through the broker; every method maps to a fixed core
  read/plan operation and checks manifest permissions first. `plan.change`
  only creates a plan in local state; approval/execution remains a human CLI/
  desktop workflow.
* **Redaction is applied to broker outputs** (`redact_for_agent` for
  resources, `redact_text` for logs and summary columns, Secrets never expose
  data/stringData, kubeconfig contexts never include tokens). Redaction is
  best-effort pattern/key based, not a guarantee against arbitrary secrets in
  application content.
* **Integrity and paths.** Installations/checksums require non-symlink regular
  files and relative normalized paths; UI HTML is capped at 2 MiB. Signature
  verification uses explicitly configured trusted Ed25519 public keys
  (`FREELENS_TRUSTED_KEYS_FILE` / `FREELENS_TRUSTED_KEYS`); default
  `install_from_dir` allows unsigned extensions, while
  `install_from_dir_verified`, signed catalog entries and
  `FREELENS_REQUIRE_SIGNED_EXTENSIONS=1` enforce verification. Catalog
  archives are capped at 10 MiB, extracted to a temporary directory with
  traversal/symlink/special-file rejection and capped at 64 MiB total. Remote
  downloads do not pin a certificate beyond normal TLS verification; catalogs
  should provide `sha256` (and `signature`/strict mode for trust).
* **CSP injection is textual HTML scanning**, not a full HTML parser; it
  strips `<meta>` tags containing `http-equiv` and `content-security-policy`
  and injects the locked policy at the start of `<head>`. The browser/WebView
  loading the HTML is still responsible for enforcing CSP and frame
  isolation.
* **Plugin process-group sandbox and limitations.** The manifest `risk` field
  only drives `requires_confirmation()`; the caller must enforce confirmation,
  read-only mode and audit. Argument rendering avoids shell injection. On Unix
  the plugin runs in its own process group and timeout/cleanup sends `SIGKILL`
  to the group and the direct child (reaped), preventing ordinary child or
  grandchild survivors. `env_allowlist` clears the environment and forwards
  only listed variables present in the parent. There are **no cgroups,
  namespaces, seccomp or user switching**: the plugin binary still runs with
  the user's privileges and can escape cleanup with `setsid`/double-fork or by
  manipulating its process group, and listing loader variables such as
  `LD_PRELOAD` forwards them. On non-Unix platforms only the direct child is
  killed. Output capture drops bytes beyond the per-stream cap.
* **No UI renderer** is included in this crate; that is a host responsibility.
