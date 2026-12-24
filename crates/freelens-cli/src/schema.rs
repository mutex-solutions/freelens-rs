//! Machine-readable CLI/MCP catalog for `freelens schema --json`.

use serde_json::{Value, json};

use freelens_core::VERSION;

pub fn schema_json() -> Value {
    json!({
        "schema": "freelens.cli/v1",
        "name": "freelens",
        "version": VERSION,
        "safety": {
            "read_only_flag": "--read-only denies mutations, exec/attach/cp/port-forward, debug, drain, taint and Helm writes",
            "mutating_commands": true,
            "approval_flow": "plan -> human approval (CLI TTY confirmation, --yes, `freelens approvals approve <plan_id>`, desktop approval queue via bridge, or explicit human elicitation in an MCP client) -> execute with one-shot approval_id; plans are bound to plan_hash, context/cluster UID, resourceVersion/UID preconditions and a 5-minute TTL; model-supplied approvals are never trusted",
            "audit": "append-only redacted JSONL at $FREELENS_STATE_DIR or $XDG_STATE_HOME/freelens/audit.jsonl (0600)",
            "bridge": "local bridge daemon over Unix socket or Windows named-pipe code with per-launch token, peer UID check (Unix) and agent.lock cross-process lock; out-of-band approvals/events; CLI daemon/bridge commands, MCP auto-uses bridge for write plans/execution when running",
            "extensions": "new sandboxed extension ABI (freelens-extension.json, capability broker, checksum/Ed25519 signatures + trusted-key verification, CSP-locked web UI, sandboxed fuel/memory-bounded WASM JSON ABI, local/archive catalog marketplace); not Freelens v2 npm compatible",
            "plugins": "shell-free CLI/TUI plugin manifests with strict argv placeholder substitution, timeout, bounded output, process-group kill and optional env allowlist; mutating plugins require confirmation",
            "streaming": "get -w/--watch, get --watch-only/--output-watch-events and events -w stream typed NDJSON change events (kube watch/relist)",
            "secrets": "Secret data is redacted from agent-facing outputs and plan diffs; raw Secret data requires --show-secrets"
        },
        "exit_codes": {
            "0": "success",
            "1": "general/runtime error (or auth can-i denied / diff differences)",
            "2": "usage/config error",
            "3": "authn/authz error",
            "4": "not found",
            "5": "conflict/precondition",
            "6": "approval required/denied",
            "7": "partial/truncated",
            "8": "outcome unknown",
            "130": "SIGINT",
            "143": "SIGTERM"
        },
        "output": {
            "formats": ["table", "text", "wide", "json", "yaml", "name", "ndjson"],
            "resource_verbs": "faithful Kubernetes API shapes for -o json|yaml",
            "workflow_verbs": "freelens.cli/v1 envelope (ok/data/warnings/truncated/next/context/coverage)",
            "stdout": "data only",
            "stderr": "progress, diagnostics, errors"
        },
        "global_flags": [
            "--kubeconfig <PATH>", "--context <NAME>", "-n/--namespace <NS>",
            "-A/--all-namespaces", "-o/--output <FORMAT>", "--read-only",
            "--no-input", "-y/--yes", "-q/--quiet", "--log-level <LEVEL>",
            "--no-color", "--request-timeout <DURATION>", "--as <USER>",
            "--as-group <GROUP>", "--as-uid <UID>", "--config <PATH>",
            "--dry-run <client|server>"
        ],
        "commands": [
            {"name": "contexts list", "risk": "read", "summary": "List kubeconfig contexts", "output": "table|json|yaml|name|ndjson"},
            {"name": "contexts current", "risk": "read", "summary": "Print current context", "output": "name|json|yaml"},
            {"name": "get", "risk": "read", "summary": "List or get resources (built-ins + CRDs); watch streams NDJSON change events", "args": ["resource", "[name]", "--selector/-l", "--field-selector", "--limit", "--continue", "--show-secrets", "-w/--watch", "--watch-only", "--output-watch-events"], "output": "table|wide|json|yaml|name|ndjson"},
            {"name": "apply", "risk": "write", "summary": "Apply manifest file(s) through plan/approval", "args": ["-f/--filename PATH", "--dry-run=client|server", "--yes"], "output": "text|json|yaml"},
            {"name": "delete", "risk": "destructive", "summary": "Delete resources through plan/approval", "args": ["RESOURCE/NAME ...", "-f PATH", "--force", "--grace-period", "--cascade"], "output": "text|json|yaml"},
            {"name": "scale", "risk": "write", "summary": "Scale a workload through plan/approval", "args": ["RESOURCE/NAME", "--replicas N"], "output": "text|json|yaml"},
            {"name": "rollout restart|status", "risk": "write/read", "summary": "Restart a workload or show rollout status", "args": ["RESOURCE/NAME"], "output": "text|json|yaml"},
            {"name": "patch", "risk": "write", "summary": "Patch a resource through plan/approval", "args": ["RESOURCE/NAME", "-p PATCH", "--type merge|strategic|json"], "output": "text|json|yaml"},
            {"name": "edit", "risk": "write", "summary": "Edit YAML in $EDITOR then plan/apply", "args": ["RESOURCE/NAME"], "output": "text|json|yaml"},
            {"name": "plan", "risk": "read", "summary": "Create a change plan without applying (dry-run alias)", "args": ["<mutation subcommand>"], "output": "text|json|yaml"},
            {"name": "apply-plan", "risk": "write", "summary": "Execute an approved plan with its approval_id", "args": ["plan_id", "--approval-id ID"], "output": "text|json|yaml"},
            {"name": "cordon|uncordon", "risk": "write", "summary": "Mark/unmark a node unschedulable through plan/approval", "args": ["NODE"], "output": "text|json|yaml"},
            {"name": "taint", "risk": "write", "summary": "Add/update a node taint through plan/approval", "args": ["NODE", "key=value:effect"], "output": "text|json|yaml"},
            {"name": "drain", "risk": "destructive", "summary": "Cordon and evict pods from a node through plan/approval", "args": ["NODE", "--ignore-daemonsets", "--delete-emptydir-data", "--force", "--timeout"], "output": "text|json|yaml"},
            {"name": "debug", "risk": "write", "summary": "Create an ephemeral debug container through plan/approval", "args": ["POD", "--image", "--target", "--command", "--attach"], "output": "text|json|yaml"},
            {"name": "exec", "risk": "exec", "summary": "Execute a command in a pod (argv-only, no implicit shell)", "args": ["POD", "-c CONTAINER", "-i", "-t", "--timeout", "-- CMD..."], "output": "text|json|yaml", "exit_codes": "remote command exit code"},
            {"name": "attach", "risk": "exec", "summary": "Attach to a pod container", "args": ["POD", "-c CONTAINER", "-t"], "output": "text"},
            {"name": "cp", "risk": "exec", "summary": "Copy files between local path and pod via tar over exec", "args": ["LOCAL POD:/PATH | POD:/PATH LOCAL", "-c CONTAINER"], "output": "text|json|yaml"},
            {"name": "port-forward", "risk": "network", "summary": "Forward local port to pod/service/workload; optional command wrapper", "args": ["POD|SERVICE|WORKLOAD", "LOCAL:REMOTE", "--address", "-- COMMAND..."], "output": "text"},
            {"name": "helm list|history|values|manifest", "risk": "read", "summary": "Helm release reads via helm CLI wrapper", "args": ["-n", "-A"], "output": "table|json|yaml"},
            {"name": "helm install|upgrade|rollback|uninstall", "risk": "write/destructive", "summary": "Helm writes through plan/approval with rendered-template diff", "args": ["RELEASE CHART|REVISION", "--version", "--repo", "-f", "--set", "--wait", "--create-namespace"], "output": "text|json|yaml"},
            {"name": "approvals list|show|approve|deny", "risk": "approval", "summary": "Inspect plans and record one-shot human approvals/denials", "args": ["[plan_id]", "--yes", "--reason"], "output": "table|json|yaml", "list_output": "table|json|yaml|name|ndjson"},
            {"name": "audit tail|export", "risk": "read", "summary": "Inspect/export append-only redacted audit JSONL", "args": ["--limit"], "output": "table|json|yaml|ndjson"},
            {"name": "describe", "risk": "read", "summary": "Detailed resource state, conditions, containers and events", "args": ["resource/[name]", "[name]", "--raw"], "output": "text|json|yaml"},
            {"name": "logs", "risk": "read", "summary": "Pod / workload logs", "args": ["[pod]", "-c/--container", "-f/--follow", "--tail", "--since", "-p/--previous", "--timestamps", "--all-containers", "-l/--selector", "--grep", "--max-bytes"], "output": "text|json|yaml"},
            {"name": "events", "risk": "read", "summary": "List events or watch new events as NDJSON", "args": ["--for RESOURCE/NAME", "--warning-only", "--limit", "-w/--watch", "--watch-only", "--output-watch-events"], "output": "table|json|yaml|ndjson"},
            {"name": "top node|pod", "risk": "read", "summary": "metrics.k8s.io usage", "args": ["[name]", "-n", "-A"], "output": "table|json|yaml"},
            {"name": "auth can-i", "risk": "read", "summary": "SelfSubjectAccessReview check", "args": ["verb", "resource", "[name]", "--subresource", "--group"], "output": "name|json|yaml", "exit_codes": "0 allowed, 1 denied"},
            {"name": "api-resources", "risk": "read", "summary": "List discovered API resources", "args": ["--namespaced", "--cluster-scoped", "--verbs", "--api-group", "--search"], "output": "table|json|yaml"},
            {"name": "api-versions", "risk": "read", "summary": "List API versions", "output": "name|json|yaml"},
            {"name": "explain", "risk": "read", "summary": "Describe a resource kind from discovery", "args": ["resource"], "output": "text|json|yaml"},
            {"name": "diagnose", "risk": "read", "summary": "Deterministic workload diagnosis", "args": ["RESOURCE/NAME", "[NAME]"], "output": "text|json|yaml"},
            {"name": "info", "risk": "read", "summary": "Client and connected cluster identity", "output": "text|json|yaml"},
            {"name": "version", "risk": "read", "summary": "Client version", "output": "name|json|yaml"},
            {"name": "doctor", "risk": "read", "summary": "Check kubeconfig, connectivity, discovery", "output": "table|json|yaml"},
            {"name": "schema", "risk": "read", "summary": "Print this catalog", "output": "json"},
            {"name": "completion", "risk": "read", "summary": "Generate shell completions", "args": ["bash|zsh|fish|powershell|elvish"]},
            {"name": "mcp", "risk": "read/write-gated", "summary": "Run MCP stdio/HTTP server for coding agents; write tools require plan + human approval_id/elicitation; exposes docs resources and prompts", "args": ["--read-only", "--transport stdio|http", "--bind ADDR", "--token-file PATH"], "toolsets": ["read", "write (approval-gated)", "resources", "prompts"]},
            {"name": "agent install|uninstall|status", "risk": "config", "summary": "Register MCP server + skills with Claude Code, Codex or DSH (dry-run default, --apply writes)", "args": ["claude|codex|dsh", "--profile", "--apply", "--force", "--json"]},
            {"name": "daemon", "risk": "local", "summary": "Run the local bridge daemon (Unix socket, per-launch token, out-of-band approvals/events)", "args": ["--socket", "--token-file", "--state-dir"]},
            {"name": "bridge status|call", "risk": "read", "summary": "Inspect or call the local bridge daemon", "args": ["method", "--params JSON"], "output": "table|json|yaml"},
            {"name": "approvals wait", "risk": "approval", "summary": "Wait for a plan approval via bridge or local polling", "args": ["plan_id", "--timeout N"], "output": "table|json|yaml"},
            {"name": "gitops status", "risk": "read", "summary": "Flux/Argo CD application health/sync summary", "output": "table|json|yaml"},
            {"name": "gitops reconcile|sync|refresh", "risk": "write", "summary": "Flux reconcile / Argo CD sync or refresh through plan/approval", "args": ["kustomization|helmrelease namespace/name", "namespace/name", "--mode normal|hard", "--yes"], "output": "text|json|yaml"},
            {"name": "gateway status", "risk": "read", "summary": "Gateway API gateways and routes summary", "output": "table|json|yaml"},
            {"name": "security summary", "risk": "read", "summary": "Trivy vulnerability totals, pod hardening, hostPath and RBAC cluster-admin/wildcard findings", "output": "table|json|yaml"},
            {"name": "cost estimate", "risk": "read", "summary": "Cost estimate from declared pod CPU/memory requests", "args": ["--hours", "--cpu-price-hour", "--memory-gib-hour", "-n"], "output": "table|json|yaml"},
            {"name": "cloud status", "risk": "read", "summary": "Cloud provider/region/zone/instance metadata inferred from node providerIDs/labels (read-only)", "output": "table|json|yaml"},
            {"name": "extensions list|show|install|remove|enable|disable|ui|broker|run-wasm|verify|catalog|catalog-install", "risk": "local", "summary": "Manage sandboxed extensions, WASM runner, capability broker and catalog marketplace", "args": ["name|dir", "--params JSON", "--path PATH", "--query TEXT"], "output": "table|json|yaml"},
            {"name": "plugin list|get|install|remove|render|run", "risk": "read/mutating", "summary": "Manage and run shell-free CLI/TUI plugins; mutating plugins require TTY/--yes", "args": ["name", "--arg KEY=VALUE", "--timeout"], "output": "text|json|yaml"},
            {"name": "tui", "risk": "read/write-gated", "summary": "Terminal UI; write actions use plan + confirmation modal; --read-only restricts", "args": ["--read-only"]}
        ],
        "mcp": {
            "command": "freelens mcp",
            "transports": ["stdio (default)", "loopback http (--transport http --bind 127.0.0.1:38471 --token-file PATH)"],
            "http_security": "bearer token file 0600, loopback-only bind, Host/Origin loopback validation, 401/403 on violation",
            "bridge": "auto-detects running bridge; write plans/execution route through daemon when available; FREELENS_BRIDGE=off|on|auto",
            "read_only_flag": "--read-only hides write tools",
            "read_tools": [
                "contexts_list", "cluster_summary", "resource_kinds_list",
                "resource_explain", "resources_search", "resource_get",
                "events_list", "logs_get", "workload_diagnose",
                "top_pods", "top_nodes", "helm_list", "helm_history",
                "helm_values", "rollout_status"
            ],
            "write_tools": [
                "change_plan", "change_apply", "approval_status",
                "pod_exec", "helm_plan", "helm_apply"
            ],
            "approval_flow": "change_plan/helm_plan/pod_exec create a plan and return approval_required; human runs `freelens approvals approve <plan_id>` or approves in desktop/elicitation; change_apply/helm_apply accept approval_id or wait_seconds (waits for human then executes approved plan) or elicitation:true (explicit human form/MRTR approval); never self-approve",
            "resources": ["freelens://docs/skill/freelens", "freelens://docs/skill/freelens-diagnose", "freelens://docs/workflow/approvals", "freelens://docs/schema/cli"],
            "prompts": ["diagnose_workload", "plan_change"],
            "elicitation": "optional human approval via legacy form elicitation or 2026-07-28 MRTR with HMAC-bound requestState (TTL 300s, plan-hash/tool/request digest bound)"
        },
        "agent_targets": {
            "claude": "claude mcp add --scope user --transport stdio freelens -- <abs-freelens> mcp + skills in ~/.claude/skills",
            "codex": "codex mcp add freelens -- <abs-freelens> mcp + skills in ~/.agents/skills",
            "dsh": "config-only bundle with @deepseek-ai/dsh-mcp-client via dsh plugin --profile <profile> add + skills in ~/.agents/skills"
        }
    })
}
