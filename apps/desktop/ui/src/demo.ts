/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import pkg from "../package.json" with { type: "json" };
import { parse, stringify } from "yaml";
import { RESOURCE_VIEWS, KIND_QUERY_BY_KIND, type ViewId } from "./views.ts";
import type { ContextInfo, ResourceSummary } from "./api";
const contexts: ContextInfo[] = ["prod-us-east-1", "staging-eu-west", "local-kind"].map((name, i) => ({
  name,
  cluster: name,
  user: "platform",
  current: !i,
  namespace: "default",
  server: `https://${name}.example.invalid:6443`,
}));
const namespaces = [
  "default",
  "payments",
  "platform",
  "kube-system",
  "observability",
  "frontend",
  "data",
  "delivery",
  "security",
  "jobs",
  "edge",
  "infra",
];
const names = [
  "checkout-api",
  "inventory-worker",
  "billing-api",
  "redis-cache",
  "gateway",
  "metrics-server",
  "prometheus",
  "grafana",
  "ingress-nginx",
  "storefront",
  "order-router",
  "auth-service",
];
const nodes = ["control-01", "worker-01", "worker-02", "worker-03", "worker-04", "worker-05"];
const warnings = ["BackOff", "FailedScheduling", "Unhealthy", "FailedMount"].map((reason, i) => ({
  kind: "Event",
  api_version: "v1",
  name: names[i],
  namespace: namespaces[i + 1],
  columns: {
    reason,
    message: [
      "Back-off restarting failed container in pod checkout-api",
      "No nodes available: insufficient CPU",
      "Readiness probe failed: connection refused",
      "Volume configuration not found",
    ][i],
    object: "Pod/" + names[i],
    last_seen: `${i * 6 + 2}m`,
  },
  age: `${i * 6 + 2}m`,
  status: "Warning",
}));
function descriptor(key: string) {
  const plural = key.split(".")[0];
  const def = RESOURCE_VIEWS[plural as ViewId];
  return {
    plural,
    kind:
      Object.keys(KIND_QUERY_BY_KIND).find((k) => KIND_QUERY_BY_KIND[k] === plural) ??
      (def?.title ?? "Widget").replace(/s$/, ""),
    api_version: "v1",
    group: key.split(".").slice(1).join("."),
    version: "v1",
    namespaced: def?.namespaced ?? true,
    verbs: ["get", "list", "watch"],
    short_names: [],
  };
}
function resources(key: string): ResourceSummary[] {
  if (key === "events") return warnings;
  const d = descriptor(key);
  const pods = key === "pods";
  const count = key === "nodes" ? 6 : key === "namespaces" ? 12 : pods ? 128 : key === "deployments" ? 32 : 8;
  return Array.from({ length: count }, (_, i) => {
    const name =
      key === "nodes"
        ? nodes[i]
        : key === "namespaces"
          ? namespaces[i]
          : names[i % 12] + (pods ? `-7cb5cf${i + 10}-${(i + 20342).toString(36)}n` : i >= 12 ? "-" + i : "");
    const status = pods
      ? (["CrashLoopBackOff", "Pending", "Pending", "Pending", "Succeeded", "Succeeded"][i] ?? "Running")
      : key === "nodes"
        ? "Ready"
        : key === "services"
          ? "ClusterIP"
          : "Active";
    const columns: Record<string, string> = {};
    if (pods)
      Object.assign(columns, { node: nodes[(i % 5) + 1], pod_ip: `10.2.1.${i + 1}`, qos: "Burstable" });
    else if (key === "nodes")
      Object.assign(columns, {
        roles: i ? "worker" : "control-plane",
        version: "v1.32.3",
        internal_ip: `10.0.1.${i + 10}`,
      });
    else if (key === "services")
      Object.assign(columns, { cluster_ip: `10.96.20.${i + 4}`, ports: "8080/TCP" });
    else if (key === "deployments") Object.assign(columns, { available: "3", up_to_date: "3" });
    else if (key !== "secrets") columns.team = namespaces[i % 12];
    return {
      api_version: "v1",
      kind: d.kind,
      name,
      status,
      columns,
      age: `${i + 1}d`,
      namespace: d.namespaced ? namespaces[(i + 1) % 12] : null,
      uid: `demo-${key}-${i}`,
      ready: pods ? (i < 4 ? "0/1" : "1/1") : key === "deployments" ? "3/3" : null,
      restarts: pods ? (i ? 0 : 7) : null,
    };
  });
}
const log =
  "INFO  Started server on :8080\nINFO  GET /healthz  200   3ms\nWARN  Retry queued for downstream request\n";
const yaml =
  "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: app-settings\n  namespace: default\ndata:\n  mode: production\n";
const now = () => new Date().toISOString();
function plan(summary: string, context = contexts[0].name) {
  return {
    plan_id: crypto.randomUUID(),
    status: "pending",
    summary,
    context: { context, cluster: context, user: "platform", server: "demo", namespace: "default" },
    risk: "medium",
    created_at: now(),
    expires_at: new Date(Date.now() + 3600000).toISOString(),
    request: { action: "scale" },
    targets: [{ kind: "Deployment", name: "checkout-api", namespace: "payments" }],
    diff: "--- before\n+++ after\n-  replicas: 2\n+  replicas: 3",
    preconditions: [],
    plan_hash: "demo-hash",
  };
}
const plans = [plan("Scale checkout-api to 3 replicas")];
const audit = [
  {
    ts: now(),
    event: "plan.created",
    context: contexts[0].name,
    action: "scale",
    principal: "platform",
    outcome: "pending",
    plan_id: plans[0].plan_id,
  },
];
let forwards: Record<string, unknown>[] = [];
let themes: Record<string, unknown>[] = [];
let saved: Record<string, unknown>[] = [];
let kubeconfigSeq = 0;
let templates = [
  {
    id: "config",
    name: "Application config",
    description: "Store non-sensitive settings.",
    category: "Config",
    yaml,
  },
  {
    id: "pod",
    name: "Web server",
    description: "Run a single container.",
    category: "Workloads",
    yaml: "apiVersion: v1\nkind: Pod\nmetadata:\n  name: web\nspec:\n  containers:\n    - name: web\n      image: nginx:stable\n",
  },
];
let repos = [{ name: "platform", url: "https://charts.example.invalid" }];
const extension = {
  name: "Cluster notebook",
  enabled: true,
  version: "1.1.0",
  description: "Explore the current context.",
  permissions: ["contexts.read"],
  has_ui: true,
  checksum_ok: true,
  signature_present: true,
};
let extensions = [extension];
function emit(name: string, detail: unknown) {
  setTimeout(() => window.dispatchEvent(new CustomEvent(name, { detail })), 50);
}
// Sample releases sit ahead of the app version so release bumps cannot make them stale.
const [major, minor, patch] = pkg.version.split(".").map((part) => parseInt(part, 10));
const sampleUpdate = `${major}.${minor}.${patch + 1}`;
const changedUpdate = `${major}.${minor}.${patch + 2}`;
export function demo(cmd: string, a: Record<string, unknown>): unknown {
  const name = String(a.name ?? "");
  const key = String(a.kind ?? "pods");
  const namespace = String(a.namespace ?? "default");
  const context = String(a.context ?? contexts[0].name);
  const identity = {
    ...contexts.find((c) => c.name === context),
    context,
    principal: "platform",
    server_version: "v1.32.3",
  };
  const rows = () =>
    resources(key).filter((r) => a.allNamespaces || !r.namespace || r.namespace === namespace);
  switch (cmd) {
    case "list_contexts":
      return contexts;
    case "cluster_overview":
      return {
        identity,
        contexts,
        resource_kinds: 64,
        summary: {
          context: identity,
          nodes_total: 6,
          nodes_ready: 6,
          namespaces: 12,
          pods_total: 128,
          pods_running: 122,
          pods_failed: 1,
          pods_pending: 3,
          pods_succeeded: 2,
          pods_unknown: 0,
          warning_events: 4,
          degraded_workloads: resources("pods").slice(0, 4),
          recent_warnings: warnings,
          warnings: [],
        },
      };
    case "list_resources": {
      let list = rows();
      const field = typeof a.fieldSelector === "string" ? a.fieldSelector : "";
      const nodeMatch = /^spec\.nodeName=(.+)$/.exec(field);
      if (nodeMatch) list = list.filter((row) => row.columns?.node === nodeMatch[1]);
      return {
        context: identity,
        items: list,
        count: list.length,
        all_namespaces: a.allNamespaces,
        namespace,
        descriptor: descriptor(key),
      };
    }
    case "list_resource_kinds":
      return [...Object.keys(RESOURCE_VIEWS), "widgets.example.io"].map(descriptor);
    case "get_resource": {
      const summary = resources(key).find((x) => x.name === name) ?? resources(key)[0];
      const object = {
        apiVersion: "v1",
        kind: summary.kind,
        metadata: {
          name,
          namespace: summary.namespace,
          labels: { app: name.split("-")[0], tier: "backend" },
          annotations: { team: "platform" },
        },
        spec:
          summary.kind === "Pod"
            ? {
                containers: [
                  {
                    name: "app",
                    image: "example/app:1.2",
                    resources: { requests: { cpu: "250m", memory: "512Mi" } },
                  },
                ],
              }
            : {},
        status: { conditions: [{ type: "Ready", status: summary.ready === "0/1" ? "False" : "True" }] },
      };
      return {
        summary,
        object,
        yaml: stringify(object),
        events: summary.ready === "0/1" ? warnings.slice(0, 1) : [],
        descriptor: descriptor(key),
        context: identity,
      };
    }
    case "top_nodes":
    case "top_pods":
      return {
        items: resources(cmd === "top_nodes" ? "nodes" : "pods").map((x, i) => {
          const cpu = cmd === "top_nodes" ? [812, 1380, 925, 2010, 1482, 1660][i] : 20 + (i % 80);
          const mb = cpu * 2 + 32;
          return {
            name: x.name,
            namespace: x.namespace,
            cpu_millicores: cpu,
            cpu: cpu + "m",
            memory_bytes: mb * 1048576,
            memory: mb + "Mi",
          };
        }),
      };
    case "list_events":
      return { context: identity, count: 4, items: warnings.map((summary) => ({ summary, event: {} })) };
    case "get_logs":
      return { containers: ["app"], init_containers: [], text: log };
    case "logs_stream_start": {
      const stream_id = crypto.randomUUID();
      emit("logs-stream", {
        stream_id,
        chunk: a.timestamps
          ? log
              .trim()
              .split("\n")
              .map((l) => now() + " " + l)
              .join("\n")
          : log,
        done: true,
      });
      return stream_id;
    }
    case "watch_start": {
      const watch_id = crypto.randomUUID();
      emit("watch-event", { watch_id, event: "snapshot", items: rows() });
      return watch_id;
    }
    case "terminal_create": {
      const terminal_id = crypto.randomUUID();
      emit("terminal-output", { terminal_id, data: "Browser demo · input is echoed, never executed.\r\n$ " });
      return terminal_id;
    }
    case "terminal_write":
      emit("terminal-output", { terminal_id: a.terminalId, data: a.data === "\r" ? "\r\n$ " : a.data });
      return;
    case "terminal_resize":
    case "terminal_close":
    case "watch_stop":
    case "logs_stream_stop":
      return;
    case "diagnose_workload":
      return {
        findings: [{ code: "Probe", severity: "warning", message: "Check readiness probe configuration." }],
        next: ["Check logs"],
        pods: resources("pods").slice(0, 2),
        events: warnings,
        coverage: { logs: true },
        logs_excerpt: log,
      };
    case "bridge_status":
      return {
        running: true,
        external: false,
        protocol: "demo",
        pending: plans.filter((p) => p.status === "pending").length,
      };
    case "audit_tail":
      return audit;
    case "list_plans":
      return plans;
    case "plan_apply_yaml":
    case "plan_change": {
      const p = plan(
        `Demo · ${String((a.request as Record<string, unknown>)?.action ?? "apply manifest")}`,
        context,
      );
      p.diff = "Browser simulation only — no cluster changes.";
      plans.unshift(p);
      return p;
    }
    case "deny_plan":
    case "approve_plan":
    case "execute_plan": {
      const p = plans.find((p) => p.plan_id === a.planId)!;
      p.status = cmd === "deny_plan" ? "denied" : cmd === "approve_plan" ? "approved" : "executed";
      audit.unshift({
        ...audit[0],
        ts: now(),
        event: "plan." + p.status,
        outcome: p.status,
        plan_id: p.plan_id,
      });
      const isNodeDebug = String(p.plan_id) === "plan_demo_node_debug";
      return {
        ...p,
        approval_id: "demo",
        audit_event: audit[0],
        outcome: "simulated",
        result: isNodeDebug
          ? {
              kind: "Pod",
              name: "freelens-node-debug-demo",
              namespace:
                ((p.request as { manifest?: { metadata?: { namespace?: string } } }).manifest?.metadata
                  ?.namespace) ?? "default",
              updated: { metadata: { uid: "demo-node-debug-uid" } },
            }
          : "No changes made.",
      };
    }
    case "cost_estimate": {
      const hours = Number(a.hours ?? 730);
      const cpu_core_hour_price = Number(a.cpuPriceHour ?? 0.04);
      const memory_gib_hour_price = Number(a.memoryGibHour ?? 0.005);
      const total_cost = (cpu_core_hour_price * 12 + memory_gib_hour_price * 28) * hours;
      return {
        hours,
        total_cost,
        total_cpu_cores: 12,
        total_memory_gib: 28,
        pods: 128,
        cpu_core_hour_price,
        memory_gib_hour_price,
        namespaces: namespaces.map((namespace) => ({
          namespace,
          monthly_cost: total_cost / 12,
          pods: 10,
          cpu_cores: 1,
          memory_gib: 28 / 12,
        })),
        note: "Estimated from requested resources.",
        warnings: [],
      };
    }
    case "security_summary":
      return {
        trivy_available: true,
        vulnerability_reports: 3,
        critical: 0,
        high: 1,
        medium: 2,
        low: 0,
        unknown: 0,
        pods_scanned: 128,
        privileged_containers: 0,
        host_namespace_pods: 1,
        latest_tag_containers: 1,
        warnings: [],
        findings: [
          {
            severity: "high",
            resource: "Pod/checkout-api",
            message: "Host namespace enabled",
            code: "HOST_NAMESPACE",
          },
        ],
      };
    case "gateway_status":
      return {
        available: true,
        gateways: [
          {
            name: "public",
            namespace: "edge",
            gateway_class: "nginx",
            addresses: ["10.20.1.1"],
            accepted: true,
            programmed: true,
            listeners: 2,
          },
        ],
        routes: [
          {
            kind: "HTTPRoute",
            name: "shop",
            gateway_refs: ["public"],
            hostnames: ["shop.example.invalid"],
            accepted: true,
            status: "Accepted",
          },
        ],
        warnings: [],
      };
    case "gitops_status":
      return {
        flux_available: true,
        argo_available: true,
        apps: ["Application", "Kustomization"].map((kind, i) => ({
          kind,
          name: names[i],
          engine: i ? "flux" : "argo",
          namespace: "delivery",
          health: "Healthy",
          revision: "main",
          sync: "Synced",
        })),
        totals: { total: 2, healthy: 2, degraded: 0, progressing: 0, suspended: 0, unknown: 0 },
        sources: [],
        warnings: [],
      };
    case "list_helm_releases":
      return {
        context: identity,
        releases: names
          .slice(0, 5)
          .map((name, i) => ({
            name,
            namespace: namespaces[i],
            revision: 3,
            status: "deployed",
            chart: name + "-3.1",
            app_version: "2.5",
            updated: now(),
          })),
      };
    case "helm_history":
      return {
        revisions: [1, 2, 3].map((revision) => ({
          revision,
          updated: now(),
          status: revision === 3 ? "deployed" : "superseded",
        })),
      };
    case "helm_values":
      return { values: "replicaCount: 3\n" };
    case "helm_manifest":
    case "helm_template":
      return { manifest: yaml };
    case "helm_repos_list":
      return repos;
    case "helm_repo_add":
      repos.push({ name, url: String(a.url) });
      return;
    case "helm_repo_remove":
      repos = repos.filter((r) => r.name !== name);
      return;
    case "helm_charts_search":
      return names
        .filter((n) => n.includes(String(a.query)))
        .map((n) => ({
          name: "platform/" + n,
          version: "1.2.3",
          app_version: "2",
          description: "Example deployment",
        }));
    case "templates_list":
      return templates;
    case "template_save":
      templates = [
        ...templates.filter((t) => t.name !== name),
        { name, id: name, category: "Custom", description: "Saved locally", yaml: String(a.yaml) },
      ];
      return;
    case "template_delete":
      templates = templates.filter((t) => t.name !== name);
      return;
    case "preferences_get":
      return JSON.parse(localStorage.getItem("demo.preferences") ?? "{}");
    case "preferences_set": {
      const previous = JSON.parse(localStorage.getItem("demo.preferences") ?? "{}");
      for (const [key, val] of Object.entries(a.preferences as object)) {
        previous[key] =
          val && typeof val === "object" && !Array.isArray(val) ? { ...previous[key], ...val } : val;
      }
      localStorage.setItem("demo.preferences", JSON.stringify(previous));
      return previous;
    }
    case "themes_list":
      return themes;
    case "theme_save": {
      const t = parse(String(a.yaml));
      const theme = { ...t.spec, name: t.metadata.name, raw_yaml: a.yaml };
      themes = [...themes.filter((x) => x.name !== theme.name), theme];
      return theme;
    }
    case "theme_delete":
      themes = themes.filter((t) => t.name !== name);
      return;
    case "kubeconfig_saved_list":
      return saved;
    case "kubeconfig_notices":
      return [];
    case "kubeconfig_add": {
      // Keep the counter in the first six characters: the UI shows only those.
      const id = `d${String(++kubeconfigSeq).padStart(5, "0")}000000`;
      const source = String(a.filename ?? "demo-kubeconfig.yaml");
      const attached: ContextInfo = {
        name: `fl-managed-${id}-0-demo-attached`,
        cluster: "demo-attached",
        user: "demo-user",
        namespace: "default",
        server: "https://attached.example.invalid:6443",
        current: false,
        display_name: "demo-attached",
        source,
        managed: true,
      };
      if (!contexts.some((c) => c.name === attached.name)) contexts.push(attached);
      const result = { id, name: source, contexts: [attached] };
      saved.push(result);
      return result;
    }
    case "kubeconfig_remove": {
      const id = String(a.id ?? "");
      const entry = saved.find((item) => item.id === id) as
        | { id: string; name: string; contexts: ContextInfo[] }
        | undefined;
      const aliases = entry?.contexts.map((c) => c.name) ?? [];
      saved = saved.filter((item) => item.id !== id);
      for (const alias of aliases) {
        const index = contexts.findIndex((c) => c.name === alias);
        if (index >= 0) contexts.splice(index, 1);
      }
      return { removed: Boolean(entry), contexts: aliases };
    }
    case "port_forward_list":
      return forwards;
    case "port_forward_start": {
      const item = {
        id: crypto.randomUUID(),
        kind: key,
        context,
        namespace,
        name,
        status: "running",
        local_port: a.localPort || 8181,
        remote_port: a.remotePort,
      };
      forwards.push(item);
      return item;
    }
    case "port_forward_stop":
      forwards = forwards.filter((f) => f.id !== a.id);
      return;
    case "assistant_context":
      return {
        title: name,
        summary: "Local resource assessment",
        facts: [context, namespace, key],
        observations: ["Review pod conditions and recent warnings."],
        events: warnings.slice(0, 1),
        logs_excerpt: log,
        prompt: `${a.question} · ${key}/${name} in ${namespace} · inspect events and logs.`,
        suggested_actions: ["Review probe settings"],
      };
    case "extension_list":
      return extensions;
    case "extension_set_enabled":
      return Object.assign(
        extensions.find((e) => e.name === name)!,
        { enabled: a.enabled },
      );
    case "extension_remove":
      extensions = extensions.filter((x) => x.name !== name);
      return;
    case "extension_install":
    case "marketplace_install": {
      const e = { ...extension, name: name || "Local example" };
      extensions = [...extensions.filter((x) => x.name !== e.name), e];
      return e;
    }
    case "marketplace_catalog":
      return { entries: [{ ...extension, name: "Node explorer" }], path: "Demo catalog" };
    case "extension_verify":
      return { checksum_ok: true, signature_present: true };
    case "extension_read_ui":
      return `<body style="color:#94a3b8"><h3>Sandbox · cluster notebook</h3><button onclick="parent.postMessage({type:'freelens:broker',id:1,method:'contexts.list'},'*')">List contexts</button><p></p><script>onmessage=e=>document.querySelector('p').textContent=JSON.stringify(e.data.data)</script></body>`;
    case "extension_broker":
      return contexts.map((c) => c.name);
    case "plugin_list":
      return [
        {
          name: "Inspect deployment",
          description: "Print a resource name",
          args: ["{name}"],
          command: "echo",
          placeholders: [{ name: "name", required: true }],
          risk: "read_only",
          timeout_seconds: 10,
        },
      ];
    case "plugin_run":
      return { stdout: JSON.stringify(a.args), stderr: "", exit_code: 0 };
    case "node_debug_ready":
      return { ready: true, phase: "Running" };
    case "node_debug_cleanup":
      return { deleted: true };
    case "node_debug_plan": {
      const p = {
        plan_id: "plan_demo_node_debug",
        plan_hash: "demo-node-debug-hash",
        created_at: new Date().toISOString(),
        expires_at: new Date(Date.now() + 300000).toISOString(),
        context: identity,
        request: {
          action: "apply",
          manifest: {
            apiVersion: "v1",
            kind: "Pod",
            metadata: {
              name: "freelens-node-debug-demo",
              namespace: a.namespace,
              labels: { "app.kubernetes.io/managed-by": "freelens-rust", "freelens.dev/node-debug": "true" },
            },
            spec: { nodeName: a.node, activeDeadlineSeconds: a.ttlSeconds, containers: [{ image: a.image }] },
          },
        },
        targets: [{ kind: "Pod", namespace: a.namespace, name: "freelens-node-debug-demo" }],
        preconditions: [],
        diff: "+ node debug pod (demo)",
        risk: "high",
        summary: `create node debug pod for ${a.node} (demo)`,
        status: "pending",
      } as unknown as (typeof plans)[number];
      plans.unshift(p);
      return p;
    }
    case "assistant_validate_endpoint": {
      const endpoint = String(a.endpoint ?? "").trim();
      const allowHttp = Boolean(a.allowInsecureHttp);
      const loopback = /localhost|127\.0\.0\.1/.test(endpoint);
      if (endpoint.startsWith("http://") && !loopback && !allowHttp)
        throw new Error(
          "LLM endpoint uses plain HTTP. Enable “Allow unencrypted HTTP endpoint” in Preferences → Assistant (or use HTTPS; http:// is always allowed for localhost/loopback).",
        );
      if (!endpoint.startsWith("https://") && !endpoint.startsWith("http://"))
        throw new Error("LLM endpoint must use https:// (or http:// with explicit opt-in)");
      return { host: new URL(endpoint).host, chat_url: endpoint.replace(/\/+$/, "") + "/chat/completions" };
    }
    case "assistant_llm_key_status":
      return { configured: false };
    case "assistant_set_llm_key":
      return { configured: Boolean(a.key) };
    case "assistant_llm_test":
      return { ok: true, host: "mock.local", model: a.model || "demo-model", latency_ms: 12, reply: "OK" };
    case "assistant_cluster_context":
      return {
        title: "Cluster",
        summary: "nodes 6/6 ready, pods 286 running / 0 pending / 0 failed (293 total), namespaces 12, warning events 1",
        facts: [
          "Context: prod-us-east-1 (cluster prod-us-east-1, server demo)",
          "Nodes: 6 ready / 6 total",
          "Pods: 286 running, 0 pending, 0 failed, 7 succeeded, 0 unknown (293 total)",
          "Namespaces: 12",
          "Warning events: 1",
        ],
        observations: ["1 warning event(s) reported in the cluster"],
        finding_codes: ["EventClusterWarnings"],
        events: warnings.slice(0, 3),
        logs_excerpt: "",
        prompt: "Demo cluster prompt",
        suggested_actions: ["Open Events with warning-only filtering to review recent cluster warnings"],
      };
    case "assistant_llm_prepare":
      if (!String(a.kind ?? "").trim() || !String(a.name ?? "").trim()) {
        return {
          host: "mock.local",
          chat_url: "https://mock.local/v1/chat/completions",
          model: a.model || "demo-model",
          payload: {
            kind: "Cluster",
            question: a.question ?? "",
            status: "nodes 6/6 ready, pods 286 running / 0 pending / 0 failed (293 total), namespaces 12, warning events 1",
            resource: a.includeIdentifiers ? "prod-us-east-1" : null,
            observations: ["warning:PodWarning"],
            events: a.includeEvents ? ["Warning BackOff: demo event"] : [],
            logs_excerpt: null,
            included_events: Boolean(a.includeEvents),
            included_logs: false,
            included_identifiers: Boolean(a.includeIdentifiers),
          },
          messages: [
            { role: "system", content: "Demo system prompt" },
            { role: "user", content: `Question: ${a.question ?? ""}` },
          ],
        };
      }
      return {
        host: "mock.local",
        chat_url: "https://mock.local/v1/chat/completions",
        model: a.model || "demo-model",
        payload: {
          kind: a.kind,
          question: a.question ?? "",
          status: "Running",
          ready: "1/1",
          restarts: 0,
          age: "1h",
          resource: a.includeIdentifiers ? `${a.kind}/${a.name}` : null,
          namespace: a.includeIdentifiers ? a.namespace : null,
          observations: ["No critical findings in demo data"],
          events: a.includeEvents ? ["Normal Scheduled: demo event"] : [],
          logs_excerpt: a.includeLogs ? "demo log line" : null,
          included_events: Boolean(a.includeEvents),
          included_logs: Boolean(a.includeLogs),
          included_identifiers: Boolean(a.includeIdentifiers),
        },
        messages: [
          { role: "system", content: "Demo system prompt" },
          { role: "user", content: `Question: ${a.question ?? ""}` },
        ],
      };
    case "assistant_llm_send":
      return {
        content: [
          "## Summary",
          "",
          "At the level of detail provided, **nothing is clearly unhealthy** — but the evidence is thin.",
          "",
          "**What looks healthy:**",
          "- **Nodes:** 6/6 Ready",
          "- **Pods:** 284 Running, 0 Pending, 0 Failed",
          "- **Namespaces:** 46",
          "",
          "**Suggested read-only next steps:**",
          "1. List warning events: `kubectl get events -A --field-selector type=Warning`",
          "2. Check non-running pod phases:",
          "",
          "```bash",
          "kubectl get pods -A --field-selector status.phase!=Running",
          "```",
          "",
          "> I have not executed anything and cannot change the cluster.",
          "",
          "See [Kubernetes docs](https://kubernetes.io/docs/) — do not open [unsafe](javascript:alert(1)).",
          "",
          "| Check | Status |",
          "| --- | --- |",
          "| Nodes Ready | 6/6 |",
          "| Warning events | 15 |",
        ].join("\n"),
        model: a.model || "demo-model",
        usage: null,
        truncated: false,
      };
    case "update_check": {
      const params = new URLSearchParams(window.location.search);
      if (params.get("fail") === "check") throw Error("Simulated update check failure");
      if (params.get("update") === "1") {
        return {
          available: true,
          current_version: pkg.version,
          version: sampleUpdate,
          date: "2026-12-23",
          body: "Friendlier update card\n• Direct Install / Download buttons right in the reminder\n• Download progress with verification status\n• Clear Restart now / Install & restart actions",
          install_restarts_app: params.get("restart") === "1",
        };
      }
      return {
        available: false,
        current_version: pkg.version,
        version: null,
        date: null,
        body: null,
        install_restarts_app: params.get("restart") === "1",
      };
    }
    case "app_version":
      return pkg.version;
    case "update_download": {
      const params = new URLSearchParams(window.location.search);
      if (params.get("fail") === "download") return Promise.reject(Error("Simulated download failure"));
      if (params.get("fail") === "changed") {
        return Promise.reject(
          Error(
            `available update changed from ${sampleUpdate} to ${changedUpdate}; check for updates again`,
          ),
        );
      }
      const version = String(a.expectedVersion ?? sampleUpdate);
      const total = params.get("total") === "unknown" ? null : 88 * 1024 * 1024;
      const emitProgress = (detail: Record<string, unknown>) =>
        window.dispatchEvent(new CustomEvent("update-progress", { detail }));
      return new Promise((resolve) => {
        const fractions = [0.08, 0.36, 0.72, 1];
        let index = 0;
        const tick = () => {
          const fraction = fractions[index] ?? 1;
          const downloaded = total
            ? Math.round(total * fraction)
            : Math.round(12 * 1024 * 1024 * fraction);
          emitProgress({
            downloaded,
            total,
            percent: total ? Math.round(fraction * 100) : null,
            phase: "downloading",
          });
          index += 1;
          if (index < fractions.length) {
            window.setTimeout(tick, 120);
          } else {
            window.setTimeout(() => {
              emitProgress({ downloaded, total, percent: total ? 100 : null, phase: "verifying" });
              window.setTimeout(
                () =>
                  resolve({
                    downloaded: true,
                    version,
                    previous_version: pkg.version,
                    size: downloaded,
                    install_restarts_app: params.get("restart") === "1",
                  }),
                250,
              );
            }, 100);
          }
        };
        window.setTimeout(tick, 120);
      });
    }
    case "update_install": {
      const params = new URLSearchParams(window.location.search);
      if (params.get("fail") === "install") return Promise.reject(Error("Simulated install failure"));
      const version = String(a.expectedVersion ?? sampleUpdate);
      if (params.get("restart") === "1") return new Promise(() => {});
      return {
        installed: true,
        version,
        previous_version: pkg.version,
        restart_required: true,
        install_restarts_app: false,
      };
    }
    case "update_restart": {
      const params = new URLSearchParams(window.location.search);
      if (params.get("fail") === "restart") return Promise.reject(Error("Simulated restart failure"));
      return null;
    }
    case "set_interface_zoom":
      return null;
    case "clear_cluster_sessions":
      return null;
    default:
      throw Error(`Unavailable in demo: ${cmd}`);
  }
}
