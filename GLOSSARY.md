# Glossary

Terms used across the Freelens Rust workspace and its interfaces.

| Term | Meaning |
| --- | --- |
| kubeconfig | YAML configuration describing clusters, users, and contexts; selected via `$KUBECONFIG` or `--kubeconfig`. |
| context | Named tuple in a kubeconfig selecting a cluster, user, and default namespace. |
| resource / kind | Kubernetes API resource such as Pod, Deployment, Service, or a CRD; discovered dynamically with group, version, plural, scope, and verbs. |
| namespace | Kubernetes namespace scope for namespaced resources; all-namespaces listing is explicit. |
| catalog | Discovered set of API resources available from the connected cluster. |
| watch | Streaming stream of Added/Modified/Deleted events for a resource list, resumable from a resourceVersion. |
| summary | Redacted, bounded representation of a Kubernetes object used in agent-facing and table output. |
| redaction | Removal or masking of Secret data, managedFields, last-applied configuration, literal environment values, and secret-like fields. |
| plan / ActionPlan | Canonical description of a proposed change with diff, risk, target identity, preconditions, hash, and expiry. |
| approval / ApprovalId | Human decision bound to a plan hash; one-shot and required before execution. |
| audit event | Append-only redacted JSONL record of planning, approval, denial, execution, and failure. |
| unknown outcome | Result state when a request may have reached the API server; callers should re-read state before retrying. |
| bridge daemon | Local process exposing plan, approval, execution, audit, and event RPC over a Unix socket or Windows named pipe. |
| MCP | Model Context Protocol server exposing tools, resources, and prompts to coding agents over stdio or loopback HTTP. |
| read-only mode | Interface mode that hides write tools or denies mutating operations. |
| skill | Embedded guide installed for coding agents describing safe read/plan/approve/apply workflows. |
| extension | Sandboxed package using `freelens-extension.json`, permissions, checksums/signatures, optional CSP-locked UI HTML, and optional pure-compute WASM. |
| capability broker | Permission-checked host proxy used by extension UI frames for redacted reads and plan creation. |
| plugin | Declarative CLI/TUI plugin with placeholder-substituted argv, timeout, bounded output, risk level, and optional environment allowlist. |
| insight | Read-only cluster summary for GitOps, Gateway API, security posture, cloud metadata, or cost. |
| Helm release | Installed Helm release with history, values, manifest, rollback, and uninstall support. |
| GitOps action | Plan-gated patch requesting Flux reconciliation or Argo CD sync/refresh. |
| port-forward | Local TCP listener forwarded to a pod or service, managed by the CLI or desktop backend. |
| template | Built-in or user YAML starting point for creating Kubernetes resources. |
| assistant context | Offline desktop summary of a resource, events, logs, and suggested prompt for an AI assistant. |
| hotbar / favorites | Desktop shortcuts for pinned views and catalog items. |
| state directory | Private directory holding plans, approvals, audit log, preferences, themes, templates, and saved kubeconfigs. |
