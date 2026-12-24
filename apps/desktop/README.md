# Freelens Desktop

Tauri 2 desktop application over the shared `freelens-core`, `freelens-bridge`, and `freelens-extensions` crates, with a React 19 + MobX 7 + TypeScript + Vite UI. The frontend never talks to Kubernetes directly: every read and every mutation goes through typed Tauri commands backed by the Rust core. No Tauri types appear in the core, CLI, MCP, or TUI crates.

## Layout

```
apps/desktop/
├── src-tauri/                  standalone Cargo project (own [workspace])
│   ├── Cargo.toml              tauri 2.13.1, portable-pty, serde, serde_json, tokio, chrono,
│   │                           serde_yaml_ng, uuid; path deps on ../../../crates/{freelens-core,freelens-bridge,freelens-extensions}
│   ├── build.rs                tauri_build::build()
│   ├── tauri.conf.json         productName "Freelens Rust", identifier app.freelens.rust, strict CSP
│   ├── capabilities/default.json   main window capability with core:default
│   ├── icons/                  Freelens Rust original icon set
│   └── src/{main.rs,lib.rs,commands.rs,error.rs,commands/*.rs}
└── ui/                         React 19 + MobX 7 + TypeScript + Vite
    ├── package.json            monaco-editor, @xterm/xterm + fit, lucide-react, yaml, Inter, Tauri API
    ├── DESIGN.md               design system, operating model, keyboard map, boundaries, checks
    ├── index.html              app shell; carries the __TAURI_SCRIPT_NONCE__ CSP-nonce placeholder
    ├── src/{api.ts,workspace.ts,live.ts,demo.ts,store.ts,format.ts,views.ts,App.tsx,styles.css,workspace.css}
    └── src/components/         TopBar, Sidebar, Dock, Editor, Inspector, Library, Preferences, Registry,
                                Sessions, OverviewView, ResourceView, AllKindsView, EventsView, HelmView,
                                Approvals/Audit, GitOps/Gateway/Security/Cost, Extensions/Plugins,
                                DetailPanel, ApprovalModal, ActionDialog, ...
```

Backend command modules live in `src-tauri/src/commands/`:

- `preferences.rs` — private JSON preferences with defaults deep-merged (`$FREELENS_STATE_DIR/preferences.json` or XDG config)
- `themes.rs` — eight built-in palettes plus custom Kubernetes-shaped theme YAML
- `watch.rs` — live resource snapshots/deltas with two-second polling and backoff
- `logs_stream.rs` — `kubectl logs` streaming with redacted chunks and follow/stop support
- `terminal.rs` — portable-pty sessions for local shells and `kubectl exec -it`
- `port_forward.rs` — `kubectl port-forward` process manager with free local port selection and readiness polling
- `helm_ext.rs` — Helm repositories, chart search, history, values, manifest, template
- `templates.rs` — 16 built-in Kubernetes YAML templates plus user templates
- `assistant.rs` — local resource/context/prompt builder; `assistant_llm.rs` — optional OpenAI-compatible endpoint client (HTTPS, loopback HTTP, or explicit insecure-HTTP opt-in; origin-bound private-file API key stored 0600 next to preferences for persistence across updates, redacted allowlisted preview, no streaming; no external calls unless configured and confirmed)
- `kubeconfig_saved.rs` — managed kubeconfig library: validated private 0600 copies under the state directory, qualified context aliases, manifest digests, legacy migration, strict alias resolution, legacy-compatible removal
- `marketplace.rs` — extension catalog browsing/install and signature verification
- `util.rs` — shared helpers and structured `ApiError` mapping
- `update.rs` — auto-update checks/install/restart via `tauri-plugin-updater`
- `interface.rs` — native webview interface zoom

## Build and run

Prerequisites: Rust 1.92+, Node 24 + pnpm, Linux WebKitGTK 4.1 / GTK 3 development libraries, a kubeconfig, and `helm` on `PATH` (or `HELM_BIN`) for Helm views. `KUBECONFIG`, `HELM_BIN`, `KUBECTL_BIN`, `FREELENS_STATE_DIR`, `FREELENS_EXTENSIONS_DIR`, and `FREELENS_PLUGINS_DIR` are honored.

```sh
# 1. Frontend assets -> ui/dist (embedded by Tauri)
cd apps/desktop/ui
pnpm install --frozen-lockfile
pnpm build

# 2. Tauri shell
cd ../src-tauri
cargo test             # desktop shell tests
cargo build            # -> target/debug/freelens-desktop

# 3. Run
./target/debug/freelens-desktop
# Headless smoke (exit 124 means alive):
xvfb-run -a timeout 8s ./target/debug/freelens-desktop
```

On Windows, backend `kubectl`/`helm`/plugin commands and exec credential plugins run hidden, and the desktop configures exec plugins as non-interactive (`interactiveMode: Never`). Browser-based SSO flows still open a browser; plugins that require an interactive terminal must be run in a terminal first. Contexts that fail (including expired credentials) show an inline error or sign-in view with Retry and are not polled until retried. `tauri.conf.json` has no `devUrl` and empty `beforeDevCommand`/`beforeBuildCommand`; packaging with `tauri build` is optional and requires the Tauri CLI. Plans, approvals, and audit live in the shared state directory (`$FREELENS_STATE_DIR`, else `$XDG_STATE_HOME/freelens`, else `~/.local/state/freelens`).

## Architecture

- **Rust shell:** thin `#[tauri::command]` adapters over `freelens-core`, `freelens-bridge`, and `freelens-extensions`. Errors return `ApiError { message, reason, exit_code }` mapped from core, bridge, and extension errors.
- **Bridge lifecycle:** app setup starts the `freelens.bridge/v1` daemon in-process with `BridgeConfig::default_paths()`, stores the handle in managed state, forwards `BridgeEvent` payloads as the Tauri event `bridge-event`, and stops an owned daemon on exit. A healthy external daemon is reported as `external: true` instead of failing startup.
- **Frontend state:** a MobX `AppStore` owns connection, scope, view data, insights, extensions/plugins, detail/log/diagnosis state, dialogs, and plans. `api.ts` uses native Tauri IPC when `__TAURI_INTERNALS__` is present and never substitutes demo data for failed native calls; in an ordinary browser without Tauri, `demo.ts` provides a clearly labeled synthetic demonstration session.
- **Safety:** mutations build plans and open a review modal with server diff, context, targets, expiry, and risk before approval and execution. Interactive pod shells and local terminals require explicit direct confirmation; extension iframes are opaque-origin sandboxed frames with source-checked postMessage broker calls; mutating plugins require consent.

## Commands

Existing read/operation commands: `list_contexts`, `cluster_overview`, `list_resources`, `list_resource_kinds`, `get_resource`, `get_logs`, `list_events`, `diagnose_workload`, `list_helm_releases`, `plan_change`, `plan_apply_yaml`, `approve_plan`, `deny_plan`, `execute_plan`, `list_plans`, `audit_tail`, `top_pods`, `top_nodes`, `bridge_status`, `gitops_status`, `gateway_status`, `security_summary`, `cost_estimate`, `extension_*`, `plugin_*`.

Added desktop commands:

- Preferences/themes: `preferences_get/set`, `themes_list`, `theme_save`, `theme_delete`
- Streaming/sessions: `watch_start/stop`, `logs_stream_start/stop`, `terminal_create/write/resize/close`, `port_forward_start/stop/list`
- Helm: `helm_repos_list/add/remove`, `helm_charts_search`, `helm_history`, `helm_manifest`, `helm_values`, `helm_template`
- Resources/tools: `templates_list/save/delete`, `assistant_context`, `kubeconfig_add/kubeconfig_saved_list/kubeconfig_remove/kubeconfig_notices`, `marketplace_catalog/install`, `extension_verify`

## UI features

- Masthead with context/namespace/identity, quick search, command palette (Ctrl/Cmd+K), hotbar (F1–F4, F6–F12), bridge status, pending approvals, notifications, theme toggle, and Apply YAML.
- Grouped catalog sidebar with favorites, hotbar, and recent navigation tabs; manual split resource table; resizable lower dock for logs, terminals, YAML drafts, Helm files, port forwards, and plan previews.
- Overview with SVG usage charts comparing node usage to requested pod resources, node health, pod phase breakdown, and recent events.
- Generic resource tables for all discovered built-ins and CRDs with server paging, client search/filter/sort/selection/column visibility, watch snapshots with polling fallback, and metadata-only Secrets.
- Inspector with Overview, YAML (Monaco editor with draft diff), Events, Logs, Metrics, and Diagnose tabs; actions include delete, scale, restart, cordon/uncordon, drain, debug, exec, port forward, Helm, and GitOps patches, all through plan → approval → execute.
- Helm releases and repositories/charts/templates/history/values/manifest; GitOps/Gateway/Security/Cost views; Approvals and Audit views.
- Extensions manager/marketplace with sandboxed UI frame, permission display, verification, and install/enable/remove; Plugins view with placeholder form, argv preview, mutating confirmation, and bounded output.
- Preferences (nine sections), eight themes plus light/dark and custom YAML import/export, Templates/Create Resource, Port Forwards, full-page and dock terminals, log streaming, and local Assistant context builder with optional explicit OpenAI-compatible requests.
- Responsive narrow layout, reduced-motion support, and keyboard navigation. See `ui/DESIGN.md` for the design system and keyboard map.

## Verification

- `cd ui && pnpm build` — strict TypeScript + Vite build (Monaco and xterm bundled locally).
- `cd src-tauri && cargo test` — desktop shell tests covering preferences defaults/merge and file permissions, theme parsing, watch diffs/payloads, log arguments, terminal argv/choices, port-forward arguments, templates validation/scanning, assistant prompt/redaction, kubeconfig save/list, Helm validators, marketplace paths, bridge/extension/plugin behavior.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` pass.
- Headless xvfb smoke plus embedded bridge socket/token/lock check; browser demonstration-mode smoke covers navigation, split tables, inspector, Monaco/diff/Helm views, logs, xterm, sandbox broker, plan/approval flow, theme persistence, and narrow viewport with no application console errors.

### Keyboard regression (browser DEMO)

Run `pnpm preview` from `apps/desktop/ui` after building. Check that the status bar says **DEMO** before testing.

1. Open **Events**, then **Helm → Releases**. Tab to a row's button (reason or release name). Check that the focus ring is visible; press Enter or Space and verify that the same details open as when clicking the row. Escape closes details.
2. Open a **Deployment**, then **Scale…**. Focus starts on **Desired replicas**. Tab and Shift+Tab through the dialog in both directions; each wraps at the edge without reaching **Watching** or any other background controls. Escape or **Cancel** returns focus to **Scale…**. Also use the keyboard to open a deployment row’s **Resource actions** button and choose **Scale**; Escape returns focus to **Resource actions** without scrolling the table.
3. Reopen **Scale…** and use **Create plan…** or Ctrl/Cmd+Enter. Focus moves into the approval dialog; Tab and Shift+Tab wrap there too. Ctrl/Cmd+Enter leaves the plan pending, even when **Approve & Execute** has focus. Escape returns focus to **Scale…**. Holding Enter on **Create plan…** creates one plan and leaves review open. Holding Enter on review **Cancel** returns focus to **Scale…** without reopening it.
4. Reopen the pending plan from **Approvals → Review…** and click **Cancel**. Focus returns to **Review…** and the plan remains pending. In DEMO only, reopen it and click **Approve & Execute**; the dialog reports a simulated execution.
5. Open **Apply YAML**, enter a demo ConfigMap, and focus **Review plan**. Press Ctrl/Cmd+Enter to open approval, then Escape. Focus returns to **Review plan** even though the button was temporarily disabled while planning. Repeat from **Template name** or the YAML editor and hold Enter on review **Cancel**; no extra plan or newline is added.

## Updates

The desktop shell registers `tauri-plugin-updater` and exposes `update_check`, `update_install`, and `update_restart` to the webview. The update endpoint is `https://github.com/mutex-solutions/freelens-rs/releases/latest/download/latest.json` with signature verification enabled (`requireSignedVersion` in the updater config). Preferences → App shows the current version, checks for updates, installs a verified update, and prompts for restart. Release workflows provide the signing key and updater signatures; local development builds do not overwrite installed releases unless a signed newer version is available.

## Limitations

- Demonstration mode in a plain browser uses synthetic data and does not model all API errors, command effects, or streaming lifetimes; do not enter credentials.
- Split pane refreshes on scope change or manual refresh; primary tables subscribe to watch snapshots and fall back to five-second polling.
- Desktop logs cover one pod at a time (no merged workload logs or attach); interactive shells require direct confirmation rather than per-keystroke plans.
- Local YAML validation checks syntax and identity only; the API server remains authoritative.
- Saved kubeconfigs are previewed by path until added to the host `KUBECONFIG`; watch uses two-second polling; logs, terminal, port-forward, and Helm repository actions require `kubectl`/`helm`; port-forward exit is detected lazily.
- Extension WASM modules are verified by `freelens-extensions` but the desktop UI does not execute WASM; extension UIs use the web-frame broker. Freelens v2 npm/Electron extensions are not loadable.
- Assistant is local-only by default and makes no external network calls; only when you configure an OpenAI-compatible endpoint and explicitly confirm a preview does the app send an allowlisted/redacted payload. API keys are stored privately in a 0600 `assistant-key.json` file next to preferences, bound to the validated endpoint origin, never returned/logged or stored in preferences.json, and cleared by Clear key; this keeps credentials across restarts and app updates. Changing endpoint origin requires re-entering the key. Proxy and trust preferences are persisted for the host; the webview does not change TLS settings.
- Multi-window layouts, full marketplace infrastructure, merged workload logs/attach, and server-side YAML schema validation are not included.

## v0.1.5 changes

- Overview dashboard max-width/overflow fixes for ultrawide windows.
- Pods view filters: namespace, node (server-side field selector, including watch), status; clear filters.
- Node detail **Pods** tab with namespace/status/search filters and Open in Pods view.
- Assistant explicit **Allow unencrypted HTTP endpoint** opt-in (warning shown; key remains origin-bound and persists privately across restarts/updates).

## v0.1.6 changes

- Draft-close confirmation for edited YAML dock tabs (Cancel/Escape preserves text and diff; unchanged/reverted tabs close immediately).
- Focus-trapped native ChangeDialog across action→approval transitions; keyboard Accessible Events and Helm release row controls.
- Demo cost estimate shows effective custom rates; CLI help/quick-start docs updated.

## v0.1.7 changes

- Chat-first Assistant: single prompt box with Enter-to-send, cluster-wide context by default or a resource scope chip when opened from a resource, automatic read-only evidence collection, one-step model answer, optional request review, conversation history and evidence inspection.
- Model remains text-only with no cluster tools; delete/write/exec and plan approval stay outside the model behind human approval.

## v0.1.8 changes

- Managed kubeconfigs: attach via file picker, drag & drop, or pasted YAML in Cluster catalog. Freelens validates (`Kubeconfig::from_yaml`, size cap, rejects relative certificate/key/exec paths), stores a private 0600 copy under `$state/kubeconfigs/<id>.yaml` with a manifest digest, and rewrites every context to a reserved qualified alias (`fl-managed-<id>-<index>-<name>`); the original file and `~/.kube/config`/`$KUBECONFIG` are never modified.
- Attached contexts appear in the catalog and context picker (friendly display name + source label, never the private path or digest). Boot/fallback selection skips managed contexts; opening one resolves its private kubeconfig explicitly in `connect`/`connect_uncached`/session cache, watches, plans/approvals, Assistant, node debug, Helm, and kubectl subprocesses (`--kubeconfig` + `--context` for logs, exec/probe/host shell, port-forward). Missing/tampered copies fail closed and never fall back to a bare default context.
- Removing a file from Freelens deletes only the private copy, clears sessions, stops port forwards for its contexts, closes tools/selections/stale approvals, prunes starred/recent entries, and refreshes contexts. Legacy copies migrate atomically. Notice shown when default kubeconfig is unavailable but managed files exist.
- Explicit merge/export into the user's default kubeconfig is deliberately deferred (KUBECONFIG chain precedence, comments/layout, backups, conflict renames need a separate preview/diff flow).

## v0.1.9 changes

- Actionable updater card in a shared bottom-right toast/update rail with direct Install/Download action, Later, collapsible release notes, download progress (indeterminate + MiB when total is unknown), verifying/installing status, Restart now / Install & restart, and inline errors; Preferences → Updates renders the same shared panel with the manual Check fallback.
- Backend update flow split into `update_check` (`install_restarts_app = cfg!(windows)`), `update_download` (downloads and verifies into process-memory `UpdateDownloads` state holding the matched `Update` + bytes, rejects missing/changed `expected_version`, emits throttled `update-progress` events with phase `downloading`/`verifying`), and `update_install` (strict staged-version match, verifies again, restores staged bytes on recoverable error, clears on success). Single-flight via atomic busy guard; staged package dropped on replacement, success, or exit.
- Windows uses non-disruptive Download update → explicit Install & restart (plugin launches installer and exits; a non-dismissible busy dialog blocks edits during the final step and TopBar keyboard capture is guarded). macOS/Linux chains download → install → explicit Restart now. Disruptive actions are gated on edited YAML drafts, node shells or pending node-shell cleanup (tracked from scheduling through cancellation/finally), and open dialogs/approvals; terminals/port forwards show an inline note only. Silent startup failures stay quiet; chips only reopen/focus the card/panel; reveal focuses the heading and Later restores focus.
- Demo: `?update=1` offers a sample update; `&restart=1` simulates Windows; `&total=unknown`, `&fail=download|install|restart|check|changed` cover edge cases; default demo remains current.

## v0.1.10 changes

- Safe Markdown rendering for Assistant model answers (`components/Markdown.tsx`, `markdown.ts`): `marked.lexer` with GFM + breaks, token-to-React rendering (no `dangerouslySetInnerHTML`), literal raw HTML, safe link scheme allowlist (`http`, `https`, `mailto`) + `noopener noreferrer`, no remote image loading; headings, emphasis, lists, task lists, inline/fenced code, blockquotes, tables, links styled in `workspace.css`.
- UI dependency: `marked@18.4.4`; dashboard tests cover safe link filtering and GFM tokenization. Demo assistant reply showcases Markdown rendering.

## v0.1.11 changes

- Persisted Assistant LLM API key privately across restarts and app updates. Previously the key lived only in process-memory `SESSION_KEY`, so every update/restart (which relaunches the app) silently dropped it while endpoint/model stayed in preferences, causing HTTP 401 until the key was entered again.
- New storage: `assistant-key.json` in the Freelens config directory next to `preferences.json`, written atomically via `write_private_file` with 0600 permissions, containing `{version, origin, key}`. Reads/writes refuse symlinks, bound record/input sizes, sanitize errors without echoing the key, and only send the key when the validated endpoint origin matches. `Clear key` deletes the file; no key is ever returned to the UI, logged, or stored in `preferences.json`/localStorage. Preferences copy, HTTP warnings, and docs updated from "session key" to "saved API key".
- Backend helpers (`set_llm_key_at`, `configured_key_for_at`, `key_configured_at`) are tested with temp dirs for origin binding, 0600 permissions, clear removal, corrupt/symlink refusal, and input validation. Existing pre-v0.1.11 session keys were never persisted, so users enter the key once in v0.1.11; future updates keep it.
- Community fixes (#17–#22): demo kubeconfig attachments use a monotonic sequence for independent visible IDs; demo updater versions derive from package.json; desktop selects the aws-lc-rs rustls provider before starting the bridge/UI (with regression test); CLI output validation/format/exit-code contract updates and doctor reachability/discovery freshness checks; bundled skills/MCP docs aligned with the CLI schema.
