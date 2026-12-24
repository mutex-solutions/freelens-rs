# Freelens Rust

A Rust workspace for working with Kubernetes clusters from the terminal, from coding agents, and from a desktop app. All interfaces share one core library, so context handling, redaction, resource discovery, plan approval, audit logging, and cluster access behave the same everywhere.

## Workspace layout

| Path | Purpose |
| --- | --- |
| `crates/freelens-core` | Shared Kubernetes core: kubeconfig/contexts, discovery (built-ins and CRDs), list/get, logs, events, metrics, authorization checks, summaries, diagnosis, redaction, streaming watches, action plans, approvals, audit, Helm, remote operations, and read-only insights (GitOps, Gateway API, security posture, cloud metadata, cost estimates). |
| `crates/freelens-cli` | `freelens` binary: read commands, safe mutations with plan/approval, remote operations, Helm, TUI, schema, extensions, plugins, insights, and bridge commands. |
| `crates/freelens-mcp` | Model Context Protocol server (stdio and loopback HTTP) exposing 15 read tools, 6 approval-gated write tools, documentation resources, and prompts. |
| `crates/freelens-bridge` | Local bridge daemon and typed client for out-of-band approvals and events; Unix domain socket on Unix and named-pipe support on Windows. |
| `crates/freelens-extensions` | Sandboxed extension registry, capability broker, WASM runtime, signing/catalog support, and shell-free CLI/TUI plugin runner. |
| `crates/freelens-agent-install` | Registration of the MCP server and skills with Claude Code, Codex, and DSH. |
| `crates/freelens-skills` | Canonical `SKILL.md` guides installed for coding agents. |
| `apps/desktop` | Tauri 2 desktop application with a React 19 + MobX 7 + TypeScript UI and typed Tauri commands over the shared core. |
| `*-rs/` | Standalone napi-rs helper crates with their own `Cargo.toml`, unit tests, and input/case data. |

## Build and test

Prerequisites:

- Rust 1.92 or newer
- Node.js 24 and pnpm (for the desktop UI)
- Linux WebKitGTK 4.1 / GTK 3 development libraries for the Tauri app
- A kubeconfig; `helm` and `kubectl` on `PATH` for Helm and stream/terminal features

```sh
# Core workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p freelens-cli

# Desktop UI + shell
cd apps/desktop/ui
pnpm install --frozen-lockfile
pnpm build                 # strict tsc + Vite -> dist/
cd ../src-tauri
cargo test                 # desktop shell tests
cargo build                # embeds ui/dist

# Standalone helper crate example
cd formatduration-rs && cargo test
```

`KUBECONFIG`, `HELM_BIN`, `KUBECTL_BIN`, `FREELENS_STATE_DIR`, `FREELENS_EXTENSIONS_DIR`, and `FREELENS_PLUGINS_DIR` are honored by the workspace. Plans, approvals, and audit records live under `$FREELENS_STATE_DIR`, `$XDG_STATE_HOME/freelens`, or `~/.local/state/freelens` (private `0600` files).

## CLI quick start

Commands support `--output json|yaml|ndjson|table|text|wide|name`, `--context`, `--namespace`, `--all-namespaces`, `--kubeconfig`, `--read-only`, `--yes`, and `--dry-run`. stdout carries data; stderr carries progress and errors. Exit codes: `0` success, `1` runtime error, `2` usage/config, `3` auth, `4` not found, `5` conflict/precondition, `6` approval required or denied, `7` partial/truncated, `8` outcome unknown.

```sh
# Read and inspect
freelens contexts list -o json
freelens get pods -n shop -o wide
freelens get deployments -n shop -o yaml
freelens describe deploy/checkout -n shop
freelens logs checkout-abc -n shop --tail 200
freelens events -n shop --warning-only
freelens top pods -n shop
freelens auth can-i create deployments -n shop
freelens diagnose deploy/checkout -n shop
freelens schema --json
freelens doctor

# Streaming and insights
freelens get pods -n shop -o ndjson -w --output-watch-events
freelens events -n shop -w --output-watch-events
freelens gitops status -o json
freelens gateway status -o json
freelens security summary -o json
freelens cloud status -o json
freelens cost estimate -n shop -o json

# Safe changes: plan -> approval -> apply
freelens plan scale deployment/web -n shop --replicas 3 -o json
freelens approvals approve <plan_id>
freelens apply-plan <plan_id> --approval-id <approval_id>
# Or with direct confirmation in a TTY / --yes:
freelens scale deployment/web -n shop --replicas 3 --yes

# Other writes
freelens apply -f manifests/ -n shop --yes
freelens delete configmap/old -n shop --yes
freelens rollout restart deployment/web -n shop --yes
freelens patch deployment/web -n shop -p '{"spec":{"paused":false}}' --yes
freelens cordon node-1 --yes
freelens drain node-1 --ignore-daemonsets --delete-emptydir-data --yes
freelens gitops reconcile kustomization flux-system/apps --yes
freelens gitops sync argocd/shop --yes
freelens gitops refresh argocd/shop --mode hard --yes
freelens helm list -A
freelens helm upgrade shop ./chart -n shop --yes

# Remote operations
freelens exec deploy/web -n shop -- env
freelens port-forward svc/web -n shop 8080:80
freelens cp ./local.txt shop/pod:/tmp/remote.txt
freelens debug pod/checkout -n shop --image busybox:1.36
```

For GitOps, `status` is read-only; `reconcile`, `sync`, and `refresh` are approval-gated GitOps actions.

Every change builds an `ActionPlan` with a deterministic diff, risk, target identity, UID/resourceVersion preconditions, expiry, and a one-shot approval bound to the plan hash. Non-interactive execution without approval fails closed. Audit records are append-only JSONL with redacted metadata.

## MCP and coding-agent integration

```sh
# Stdio server (default)
freelens mcp
freelens mcp --read-only        # 15 read-only tools

# Loopback Streamable HTTP server
freelens mcp --transport http --bind 127.0.0.1:38471 --token-file ~/.local/state/freelens/mcp.http.token

# Register with coding agents (dry-run by default; --apply writes config and skills)
freelens agent install claude --apply
freelens agent install codex --apply
freelens agent install dsh --profile dsh-tui --apply
freelens agent status claude
```

The MCP server exposes read tools, approval-gated write tools (`change_plan`, `change_apply`, `approval_status`, `pod_exec`, `helm_plan`, `helm_apply`), documentation resources under `freelens://docs/...`, and prompts (`diagnose_workload`, `plan_change`). Write tools never approve themselves: when the bridge daemon is running they can create plans, wait for a human with `wait_seconds`, and execute the human-approved plan; when the MCP client supports elicitation, `elicitation: true` asks the human through a form or MRTR request bound to the plan hash and request digest.

HTTP mode is loopback-only, requires a bearer token file (`0600`), validates `Host` and `Origin`, and rejects non-loopback bind addresses. `FREELENS_BRIDGE=auto|on|off` controls whether MCP uses the local bridge.

## Bridge daemon

```sh
freelens daemon                     # foreground; SIGINT/SIGTERM cleans socket, token, lock
freelens bridge status -o json
freelens bridge call health
freelens approvals wait <plan_id> --timeout 60
```

The daemon listens on a Unix socket (`$XDG_RUNTIME_DIR/freelens/agent.sock` or the state directory) with a per-launch token (`0600`) and peer UID verification on Unix. It uses an `agent.lock` file to prevent concurrent daemons and streams events (`plan.created`, `approval.decided`, `action.executed`, `action.failed`) to subscribers. `approvals approve`/`deny` and `apply-plan` route through the bridge when it is running so the desktop app sees decisions immediately.

## Extensions and plugins

Extensions use a capability-brokered manifest (`freelens-extension.json`):

- strict manifest validation, allowlisted permissions (`cluster.read`, `resources.read`, `logs.read`, `events.read`, `metrics.read`, `actions.plan`, `audit.read`)
- SHA-256 checksums, optional Ed25519 signatures and trusted-key verification
- sandboxed UI HTML with a locked Content Security Policy and an opaque-origin iframe host
- pure-compute WASM modules with fuel, memory, and I/O limits and no host imports
- local or `.tar.gz` catalog installation with archive safety checks
- capability broker for redacted reads and plan creation (never approval/execution)

```sh
freelens extensions install ./my-extension
freelens extensions list
freelens extensions ui my-extension
freelens extensions broker my-extension contexts.list
freelens extensions run-wasm my-extension echo --params '{"value":1}'
freelens extensions verify my-extension
freelens extensions catalog --path marketplace.json
freelens extensions catalog-install my-extension --path marketplace.json
```

CLI/TUI plugins use declarative JSON or YAML manifests with placeholders, `read_only`/`mutating` risk, timeouts, bounded output capture, optional environment allowlists, and process-group cleanup. Mutating plugins require a TTY confirmation or `--yes`.

## Desktop app

The Tauri app lives in `apps/desktop/`. It starts the bridge daemon in-process, forwards bridge events to the UI, and provides:

- overview with usage charts, catalog, and context management
- resource tables for built-ins and CRDs with filtering, sorting, selection, live watch updates, and metadata-only Secrets
- inspector with overview, YAML (Monaco editor and diff), events, logs, metrics, and diagnosis
- plan review and approval modal for every mutation, plus approvals/audit views
- Helm releases, repositories, charts, templates, history, values, and manifests
- GitOps, Gateway API, security, and cost insights
- extension manager/marketplace with sandboxed frame broker, and plugin runner
- preferences (eight sections), themes (eight built-ins plus custom YAML), command palette, hotkeys/hotbar, favorites, tabs, split view, and resizable dock
- logs streaming, xterm terminal sessions, port-forward management, resource templates, and a local assistant context builder

The desktop app includes automatic update checks through Tauri's updater against the latest GitHub release manifest (`latest.json`). Updates are verified with the configured public key; Preferences shows the current version, checks for updates, installs them, and restarts the app. Release builds are produced by the repository workflows for Linux x86_64, macOS universal (Developer ID signed and notarized), and Windows x86_64, alongside cross-platform CLI archives.

See `apps/desktop/README.md` and `apps/desktop/ui/DESIGN.md` for architecture, commands, design system, keyboard map, and boundaries.

## Verification scripts

The scripts under `scripts/` run against a local kind cluster with metrics-server and clean up their namespaces and CRDs:

- `scripts/e2e-read.sh` — read-only CLI and MCP smoke checks
- `scripts/e2e-mutations.sh` — plan/approval/precondition, mutations, remote operations, Helm, approvals/audit, MCP write flow
- `scripts/e2e-integrations.sh` — insights, extensions, plugins, bridge/MCP events and wait flow, HTTP MCP, desktop bridge smoke
- `scripts/e2e-platform.sh` — insights + cloud + RBAC hardening, GitOps actions, streaming watch, extension catalog/verify, plugin env allowlist, bridge lock/dual-daemon refusal, MCP resources/prompts/elicitation schema, desktop smoke

```sh
export KUBECONFIG=/path/to/kind-kubeconfig
FREELENS_BIN=./target/release/freelens ./scripts/e2e-read.sh
FREELENS_BIN=./target/release/freelens ./scripts/e2e-mutations.sh
FREELENS_BIN=./target/release/freelens ./scripts/e2e-integrations.sh
FREELENS_BIN=./target/release/freelens ./scripts/e2e-platform.sh
```

## Design notes and limitations

See `DECISIONS.md` and `GLOSSARY.md` for architecture decisions and terminology.

- Desktop watch updates use two-second polling; CLI `get -w` uses the Kubernetes watch API with reconnect and relist.
- Desktop logs cover a single pod; terminals, port-forwards, streams, and Helm repository actions require `kubectl`/`helm` on `PATH`.
- Local YAML validation in the desktop editor is advisory; the API server remains authoritative.
- On Windows, background `kubectl`/`helm`/plugin processes and kubeconfig exec credential plugins run hidden (`CREATE_NO_WINDOW`). The desktop app configures exec plugins as non-interactive (`interactiveMode: Never`) so console windows do not flash; browser-based SSO flows still open a browser, while plugins needing an interactive terminal must be run externally. Failed or unauthenticated contexts show an inline error/sign-in view with Retry and are not auto-polled.
- Saved kubeconfigs in the desktop catalog are previewed by path until added to the host `KUBECONFIG`.
- Desktop auto-updates are delivered from GitHub Releases (`latest.json`): Linux AppImage, macOS app bundle, and Windows NSIS builds. Other package formats (`.deb`, `.dmg`) are available for manual installation.
- Interactive pod shells require explicit direct confirmation rather than per-keystroke plans.
- The desktop assistant is local-only by default and makes no external network calls unless you explicitly configure an OpenAI-compatible endpoint, review the redacted payload preview, and click Send.
- WASM extensions are pure compute with no host broker imports; catalog remote HTTP archive fetching is implemented but not exercised live by tests.
- Plugins run in a separate process group with optional environment allowlisting; OS-level sandboxing (cgroups/namespaces/seccomp) is not implemented.
- Windows named-pipe bridge code is present behind `cfg(windows)` and is not exercised on Linux; the Unix socket path is tested.
- HTTP MCP is loopback plaintext and stateless (no session id; GET/DELETE/OPTIONS return 405).
- Freelens v2 npm/Electron extensions are not loadable by the sandboxed extension host.
- Upstream Electron-only UI features such as multi-window layouts, full marketplace infrastructure, and merged workload logs/attach are not included.


## License

MIT. See `LICENSE` and `NOTICE`. Freelens Rust is an independent project and is not affiliated with the Freelens project or its maintainers.

- **v0.1.3 UX:** the Cluster catalog cards open contexts in one click and pinned contexts appear in the sidebar, context picker and command palette. Preferences has an **Updates** section (`About & updates`), the status bar shows the local version with a `Check updates` action, and the command palette includes `Check for updates`. Cluster overview and Pod/Node **Metrics** tabs show live 15-second CPU/memory history charts (last ~20 samples, this session). Pod **Shell** auto-detects a usable shell (`/bin/bash`, `/bin/sh`, `/bin/ash`, `/usr/bin/bash`, `sh`) while **Run command…** is the separate approval-gated one-off exec workflow. Assistant/Extensions copy now states local/porting boundaries honestly.

- **v0.1.4:** Windows NSIS installs now upgrade in place for forward versions (the stock Tauri maintenance page is skipped only for confirmed NSIS upgrades, so double-clicking the newer setup no longer defaults to uninstalling the old app). GitOps and Gateway API rows open the resource detail panel (Overview/YAML/JSON/Events); **CRDs** is visible under Custom resources by default and linked from GitOps/Gateway API. The right detail panel can be docked **right or bottom** with a drag handle, and logs wrap/scroll cleanly with improved controls. Optional **Assistant → OpenAI-compatible endpoint** supports HTTPS (or loopback http), API keys (initially session-only; persisted privately since v0.1.11), Test connection, and explicit allowlisted/redacted request previews with opt-in events/logs/identifiers (no streaming yet). Node → **Node shell…** creates an approval-gated privileged debug Pod (hostPID/hostNetwork, TTL, ownership labels, no SA token), opens a `nsenter` host shell and deletes the Pod when the shell closes. The Overview dashboard was upgraded with Headlamp-inspired namespace health drill-downs, warning triage and live node/pod usage comparisons.

- **v0.1.5:** Overview dashboard is capped to a readable centered width on ultrawide windows and fixes panel overflow/rounding artifacts; Pods view now has inline **Namespace**, **Node** (server-side `spec.nodeName` field selector, also used by watches), and **Status** filters with Clear filters. Node detail now has a **Pods** tab listing pods scheduled on that node with namespace/status/search filters and an **Open in Pods view** link. Assistant endpoints may now use plain `http://` on non-localhost hosts only when **Allow unencrypted HTTP endpoint** is explicitly enabled (with clear-text warning); HTTPS remains the default and loopback HTTP is always allowed.

- **v0.1.6:** merged community fixes: demo cost estimate now displays the effective custom CPU/memory rates; CLI help distinguishes read-only GitOps `status` from approval-gated GitOps actions and documents `-o wide`; closing an edited YAML dock tab asks for confirmation (Cancel/Escape keeps the draft, unchanged/reverted tabs close directly); change dialogs use a focus-trapped native dialog across planning→approval and Events/Helm rows expose keyboard-accessible controls; `ensure-binaries-lock-rs` directory-error test uses an existing fixture directory on fresh checkouts.

- **v0.1.7:** Assistant is now chat-first: one prompt box (Enter to send, Shift+Enter newline) with automatic cluster-wide or selected-resource context, automatic evidence collection and model answer in one step (optional Review request before sending), conversation history, evidence details, and quick prompts. Local-only mode also answers cluster-wide questions. The model remains text-only: it has no tools and cannot delete, write, exec, approve plans, or change anything in Kubernetes; mutations still require a separate plan and explicit approval. The model only receives redacted, allowlisted read-only evidence (Secrets/kubeconfig never included).

- **v0.1.8:** Kubeconfig attaching fixed and redesigned around a managed private-copy library (no automatic edits to your default kubeconfig or `KUBECONFIG`): choose or drag & drop a kubeconfig file (or paste YAML) in Cluster catalog, and Freelens validates it (rejecting relative certificate/key/exec paths and malformed files), stores a private 0600 copy under its state dir, and rewrites all contexts to reserved qualified IDs (`fl-managed-<id>-<index>-<name>`) with a manifest digest. Attached contexts now appear in the catalog and context picker with their friendly original names and source label, and every desktop path — resource views, watches, plans/approvals, Assistant, node debug, `kubectl` logs/exec/port-forward and Helm — resolves the managed copy explicitly, failing closed if the copy is missing/tampered instead of falling back to the default kubeconfig. Managed contexts are never auto-connected on startup. Removing a file from Freelens deletes only the private copy and cleans up sessions, tools, approvals/plans, port forwards, open selections, and starred/recent entries. Legacy copies auto-migrate. Merging into the user's main kubeconfig is intentionally deferred to a separate explicit export/merge flow (unsafe to silently rewrite `KUBECONFIG` chains/comments).
- **v0.1.9:** Auto-updater UX redesigned around actionable reminders and safe staged installs: when a new version is found, a persistent update card (stacked in a bottom-right rail above the status bar, never covering approval dialogs) shows the version, a direct **Install update** (macOS/Linux) or **Download update** (Windows) button, a collapsible "What's new" section, and **Later**; TopBar/status-bar update chips reopen the card (they never install or exit by themselves). Downloads are verified and staged in memory first with throttled `update-progress` events (download percentage + indeterminate MiB progress when Content-Length is unknown, then a pre-verification "verifying" phase). macOS/Linux automatically chain verified download → install → **Restart now**; Windows keeps download non-disruptive and requires an explicit **Install & restart** step (label + warning that Freelens closes and restarts; a non-dismissible busy sheet blocks edits during the final installer handoff, and TopBar/Ctrl+Enter key capture is guarded). Only disruptive steps (Windows install, macOS/Linux restart) are gated on unsaved edited YAML drafts, active node shells or pending node-shell cleanup, and open action/approval/dialog state; ordinary terminals/port forwards only show a note. Errors keep the actionable phase with inline retry (download/install/restart); changed offers ask **Check again**; silent startup check failures stay quiet and never overwrite a valid offer; Preferences → Updates shares the same panel and manual "Check for updates" fallback (disabled once a package is staged). No auto-install, no auto-restart, no silent downloads, no periodic checks.
- **v0.1.10:** Assistant model answers render as safe Markdown instead of raw text: GFM headings, bold/italic/strikethrough, ordered/unordered and task lists, inline code, fenced code blocks, blockquotes, horizontal rules, tables and links, with light/dark theme styling and `Copy answer` still copying the raw Markdown. Rendering is built directly into React elements from `marked` tokens (no `innerHTML`/raw HTML injection), raw HTML from untrusted model output is shown literally, images are never fetched remotely, and links are restricted to `http(s):`/`mailto:` with `target="_blank" rel="noopener noreferrer"`. Added `marked@18.4.4` UI dependency and safe-href/lexer tests.
- **v0.1.11:** Fixed Assistant LLM API key loss after app updates/restarts. The key was previously memory-only (`SESSION_KEY`), while endpoint/model persist in preferences, so relaunching after an update sent requests without `Authorization` and surfaced HTTP 401 until re-entered. Keys are now saved privately on device next to `preferences.json` (`assistant-key.json`, atomic 0600, symlink/size/corruption checks, never returned/logged, not inside preferences.json), remain bound to the exact endpoint origin, survive updates/restarts, and are removed by **Clear key**. Preferences labels/warnings and docs updated to "Saved API key" (users upgrading enter the key once in v0.1.11; it persists thereafter). Community fixes (#17–#22): demo kubeconfig attachments keep independent visible IDs across remove/reattach and demo updater versions derive from the package version; bundled skills/MCP docs align with real CLI/MCP arguments and distinguish redacted MCP output from full CLI output; desktop installs the aws-lc-rs TLS provider before bridge/UI startup; CLI validates `-o` before dispatch, accepts `-o text`, supports `approvals list -o name|ndjson`, documents `--dry-run`, and returns contract exit codes for missing plugins/extensions and invalid DSH profiles; `doctor` probes the API before reporting success, returns structured failure exit codes for unreachable/auth/config errors, and warns on partial/stale discovery while keeping metrics optional.
