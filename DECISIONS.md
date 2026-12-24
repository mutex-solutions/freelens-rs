# Engineering decisions

This document records the architecture choices behind the Freelens Rust workspace. Each decision describes current behavior; see `README.md` and `GLOSSARY.md` for usage and terminology.

## Desktop architecture

The desktop application uses a Tauri 2 shell over the shared Rust core with a React 19 + MobX 7 + TypeScript + Vite frontend. The frontend never talks to Kubernetes directly: all reads and writes go through typed Tauri commands that connect and discover inside `freelens-core`. This keeps credentials and cluster access in the Rust process, allows strict Content Security Policy and a narrow Tauri capability set, and keeps the webview free of the `kube` client.

The desktop UI uses a custom design system rather than copying Electron renderer code: Inter variable font, bundled icons, Monaco for YAML editing/diffs, xterm for terminal sessions, CSS custom properties for eight built-in palettes plus light/dark variants and custom theme YAML, and a keyboard-first workspace with command palette, hotbar/favorites, recent navigation tabs, resizable dock, and responsive narrow layout.

The desktop shell starts the bridge daemon in-process (`BridgeConfig::default_paths()`), stores the handle in managed state, forwards bridge events to the frontend, and shuts the daemon down on app exit. If another bridge is already listening, startup reports it as an external daemon instead of failing. The process-wide rustls provider (`aws-lc-rs`) is installed before any of this, because dependencies enable two providers and rustls cannot choose between them.

## CLI surface and exit codes

The `freelens` CLI follows kubectl-style resource verbs plus workflow verbs. Resource reads use faithful Kubernetes JSON/YAML shapes; workflow commands use the `freelens.cli/v1` envelope (`ok`, `data`, `warnings`, `truncated`, `next`, `context`, `coverage`). stdout contains data only; stderr contains progress, warnings, and errors.

Exit codes are stable: `0` success, `1` runtime error (or `auth can-i` denied / diff differences), `2` usage/config, `3` authentication/authorization, `4` not found, `5` conflict/precondition, `6` approval required or denied, `7` partial/truncated, `8` outcome unknown, `130` SIGINT, `143` SIGTERM.

## Safe change workflow

Every mutation is represented by an `ActionPlan` with a deterministic normalized request, unified diff, risk class, target identity, context/cluster identity, UID and resourceVersion preconditions, plan hash, and five-minute expiry. Plans are persisted privately in the state directory.

Human approval is recorded out of band and bound to the plan hash and one-shot approval id. Execution rechecks expiry, approval binding, context/cluster identity, and object preconditions before mutating; drift returns a conflict (`5`) without executing. Audit events are append-only redacted JSONL records of planning, approval/denial, execution, and failure. MCP write tools and extension brokers never approve plans on behalf of a user.

Approval paths supported across interfaces:

- CLI TTY confirmation or `--yes`
- `freelens approvals approve <plan_id>` / `deny`, optionally routed through the running bridge
- Desktop review modal in the approval queue
- MCP elicitation where the client supports it (legacy form elicitation or 2026-07-28 MRTR with sealed request state bound to tool, plan id, plan hash, request digest, and a 300-second TTL)

## MCP and coding-agent integration

`freelens mcp` exposes 15 read-only tools and 6 approval-gated write tools (`change_plan`, `change_apply`, `approval_status`, `pod_exec`, `helm_plan`, `helm_apply`). `--read-only` hides the write tools. Tool results are bounded, structured, redacted, and carry scope/truncation metadata; Secret data is never exposed.

Documentation resources are served under `freelens://docs/...` and prompts provide guided diagnosis and planning flows. The server supports stdio and Streamable HTTP. The HTTP transport is loopback-only, requires a bearer token file with `0600` permissions, validates Host and Origin, and is stateless.

When a local bridge is running, write tools create plans through the bridge and execute approved plans through it; `FREELENS_BRIDGE=auto|on|off` controls this behavior. Write tools accept an optional `wait_seconds` (0–120) to wait for human approval, and an optional `elicitation` flag to ask the human through the MCP client. Model-supplied approval flags are never trusted.

The agent installer writes only declared files and manifests, backs up modified files, and verifies the resulting configuration for Claude Code, Codex, and DSH profiles. Skills are embedded guides for context/namespace pinning, redaction, bounded reads, plan/approval flow, and drift/unknown-outcome handling.

## Bridge daemon

`crates/freelens-bridge` implements a local daemon and client with newline-delimited JSON RPC over a Unix socket (Windows named-pipe code behind `cfg(windows)`). It uses a per-launch token file (`0600`), compares peer UID against the current user on Unix (failing closed), validates protocol/id/token on every request, bounds message lines, and uses an exclusive `agent.lock` file to prevent concurrent daemons while allowing stale-lock recovery.

RPC methods cover health/capabilities, contexts, cluster summary, plan creation, approvals list/get/decide/wait, plan execution, audit queries, and event subscriptions. All domain logic delegates to `freelens-core`; events broadcast plan/approval/execution changes and client connect/disconnect activity. Shutdown and drop clean socket, token, and lock files.

## Extension host and plugins

The extension host defines a new sandboxed extension ABI (`freelens-extension.json`), not the Freelens v2 npm/Electron extension format. Manifests allowlist permissions, require relative non-symlink paths, cap UI HTML at 2 MiB, verify SHA-256 checksums (required for UI/WASM files), and support optional Ed25519 signatures verified against trusted keys from local configuration or `FREELENS_TRUSTED_KEYS`.

The registry installs from a directory, local catalog, or safely extracted `.tar.gz` archive into a private root. Enabled state is persisted atomically with private permissions. UI HTML is served with a locked CSP (`default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src data:`), and desktop rendering uses an opaque-origin iframe with source-checked postMessage broker requests and a parent script nonce.

The capability broker checks permissions before parsing or connecting and exposes redacted reads plus `plan.change` (plan creation only; never approval or execution). WASM modules use a deterministic pure-compute JSON ABI with memory caps, I/O caps, fuel limits, and no imports; they cannot access the cluster, filesystem, or network.

CLI/TUI plugins are declarative JSON/YAML manifests with strict argv placeholder substitution, no shell invocation, bounded output capture, timeouts, process-group termination, optional environment allowlists, and confirmation for mutating plugins.

## Streaming, insights, and GitOps

`freelens-core` provides native Kubernetes watch streaming using list + watch with bookmarks, reconnect from the last resourceVersion, and relist on expiration; CLI `get -w` and `events -w` stream typed NDJSON records. The desktop backend uses two-second polling snapshots and deltas with backoff so watch state remains bounded inside Tauri.

Read-only insights summarize Flux/Argo CD applications, Gateway API gateways/routes, Trivy vulnerability reports and pod/RBAC hardening, cloud provider metadata inferred from node providerID/labels, and cost estimates from pod requests. GitOps actions (Flux reconcile, Argo CD sync/refresh) are expressed as merge patch plans and go through the same approval/audit flow as other mutations.

## Desktop backend boundaries

The Tauri backend owns preferences and custom themes (private `0600` files), watches, log streams (kubectl child processes with redacted line chunks), PTY terminal sessions (portable-pty local shell or `kubectl exec -it`), port-forward processes with readiness checks, Helm repository/chart/history/manifest/value/template helpers, user templates, saved kubeconfig files, marketplace catalog installs and signature checks, and local assistant context generation. Background processes and sessions are cleaned up on exit.

## Verification approach

- Core and CLI behavior is covered by unit and contract tests plus kind cluster end-to-end scripts under `scripts/`.
- MCP behavior is verified over stdio and Streamable HTTP, including a fixture pending plan for MRTR approval flows.
- Extension tests cover WASM fuel/memory/import limits, catalog extraction safety, signature verification, plugin environment allowlists, and process-group termination.
- Desktop verification includes 46 Rust tests, strict TypeScript/Vite build, headless xvfb smoke with embedded-bridge check, and a browser demonstration-mode smoke.
- Standalone napi-rs helper crates live under `*-rs/` with their own unit tests and case data; they are independent of the main workspace build.
