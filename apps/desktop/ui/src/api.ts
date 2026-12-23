/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { invoke as nativeInvoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export async function invoke<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
  if (isTauriRuntime()) return nativeInvoke<T>(command, args);
  const { demo } = await import("./demo");
  return (await demo(command, args)) as T;
}

export async function subscribe<T>(event: string, receive: (data: T) => void) {
  if (isTauriRuntime()) return listen<T>(event, (e) => receive(e.payload));
  const handler = (e: Event) => receive((e as CustomEvent<T>).detail);
  window.addEventListener(event, handler);
  return () => window.removeEventListener(event, handler);
}

// ---------------------------------------------------------------------------
// Types mirroring freelens-core JSON shapes returned by the Tauri commands.
// ---------------------------------------------------------------------------

export interface ContextInfo {
  name: string;
  cluster: string;
  user?: string | null;
  namespace?: string | null;
  server?: string | null;
  current: boolean;
  display_name?: string | null;
  source?: string | null;
  managed?: boolean | null;
}

export type SavedKubeconfig = {
  id: string;
  name: string;
  contexts: ContextInfo[];
  error?: string;
};

export interface ClusterIdentity {
  context: string;
  cluster: string;
  server: string;
  user?: string | null;
  namespace: string;
  cluster_uid?: string | null;
  server_version?: string | null;
  principal?: string | null;
}

export interface ResourceSummary {
  api_version: string;
  kind: string;
  name: string;
  namespace?: string | null;
  uid?: string | null;
  status: string;
  ready?: string | null;
  restarts?: number | null;
  created_at?: string | null;
  age: string;
  columns: Record<string, string>;
}

export interface ResourceDescriptor {
  api_version: string;
  group: string;
  version: string;
  kind: string;
  plural: string;
  namespaced: boolean;
  verbs: string[];
  short_names: string[];
}

export interface ClusterSummary {
  context: ClusterIdentity;
  nodes_total: number;
  nodes_ready: number;
  namespaces: number;
  pods_total: number;
  pods_running: number;
  pods_pending: number;
  pods_failed: number;
  pods_succeeded: number;
  pods_unknown: number;
  warning_events: number;
  degraded_workloads: ResourceSummary[];
  recent_warnings: ResourceSummary[];
  warnings: string[];
}

export interface ClusterOverviewResult {
  identity: ClusterIdentity;
  contexts: ContextInfo[];
  summary: ClusterSummary;
  resource_kinds: number;
}

export interface ResourceListResult {
  context: ClusterIdentity;
  descriptor: ResourceDescriptor;
  namespace?: string | null;
  all_namespaces: boolean;
  count: number;
  items: ResourceSummary[];
  truncated: boolean;
  continue_token?: string | null;
}

export interface ResourceDetailResult {
  context: ClusterIdentity;
  descriptor: ResourceDescriptor;
  namespace?: string | null;
  summary: ResourceSummary;
  object: Record<string, unknown>;
  yaml: string;
  events: ResourceSummary[];
  events_warning?: string | null;
}

export interface LogsResult {
  context: ClusterIdentity;
  pod: string;
  namespace: string;
  container?: string | null;
  containers: string[];
  init_containers: string[];
  tail_lines: number;
  text: string;
  truncated: boolean;
  omitted_bytes: number;
}

export interface EventItem {
  summary: ResourceSummary;
  event: Record<string, unknown>;
}

export interface EventsResult {
  context: ClusterIdentity;
  count: number;
  items: EventItem[];
}

export interface HelmReleasesResult {
  context: ClusterIdentity;
  count: number;
  releases: Record<string, unknown>[];
}

export interface Finding {
  severity: string;
  code: string;
  message: string;
}

export interface Diagnosis {
  context: ClusterIdentity;
  kind: string;
  name: string;
  namespace?: string | null;
  target: ResourceSummary;
  pods: ResourceSummary[];
  events: ResourceSummary[];
  logs_excerpt?: string | null;
  logs_pod?: string | null;
  findings: Finding[];
  next: string[];
  coverage: Record<string, boolean>;
}

export type RiskClass = "low" | "medium" | "high" | "destructive";

export type PlanStatus = "pending" | "approved" | "denied" | "executed" | "failed" | "expired" | "conflict";

export interface TargetRef {
  api_version: string;
  kind: string;
  plural: string;
  namespace?: string | null;
  name: string;
  uid?: string | null;
  resource_version?: string | null;
}

export interface ActionPlan {
  plan_id: string;
  plan_hash: string;
  created_at: string;
  expires_at: string;
  requester?: string | null;
  client?: string | null;
  context: ClusterIdentity;
  request: Record<string, unknown>;
  targets: TargetRef[];
  preconditions: Record<string, unknown>[];
  diff: string;
  risk: RiskClass;
  summary: string;
  dry_run?: unknown;
  status: PlanStatus;
  approval_id?: string | null;
  decided_at?: string | null;
  decided_by?: string | null;
  executed_at?: string | null;
  result?: unknown;
  error?: string | null;
}

export interface PlanApproval {
  plan_id: string;
  approval_id: string;
  plan_hash: string;
  approved_at: string;
  approved_by: string;
  expires_at: string;
}

export interface AuditEvent {
  ts: string;
  event: string;
  plan_id?: string | null;
  approval_id?: string | null;
  plan_hash?: string | null;
  client?: string | null;
  context?: string | null;
  cluster_uid?: string | null;
  principal?: string | null;
  action?: string | null;
  targets?: string[];
  risk_class?: string | null;
  dry_run?: boolean;
  decision?: string | null;
  decided_by?: string | null;
  outcome?: string | null;
  error_code?: string | null;
  duration_ms?: number | null;
  detail?: string | null;
}

export interface ActionExecution {
  plan_id: string;
  approval_id: string;
  outcome: string;
  result: unknown;
  audit_event: AuditEvent;
}

export interface BridgeStatus {
  running: boolean;
  external: boolean;
  socket_path: string;
  token_path: string;
  protocol: string;
  pending: number;
  error?: string | null;
}

export interface BridgeEvent {
  ts: string;
  kind: string;
  data: unknown;
}

export interface GitOpsApp {
  engine: string;
  kind: string;
  namespace: string;
  name: string;
  health: string;
  sync?: string | null;
  message?: string | null;
  revision?: string | null;
  suspended: boolean;
}

export interface GitOpsTotals {
  total: number;
  healthy: number;
  degraded: number;
  progressing: number;
  suspended: number;
  unknown: number;
}

export interface GitOpsStatus {
  flux_available: boolean;
  argo_available: boolean;
  apps: GitOpsApp[];
  totals: GitOpsTotals;
  sources: string[];
  warnings: string[];
}

export interface GatewaySummary {
  namespace?: string | null;
  name: string;
  gateway_class?: string | null;
  addresses: string[];
  accepted: boolean;
  programmed: boolean;
  listeners: number;
}

export interface GatewayRoute {
  kind: string;
  namespace?: string | null;
  name: string;
  gateway_refs: string[];
  hostnames: string[];
  accepted: boolean;
  status: string;
}

export interface GatewayStatus {
  available: boolean;
  gateways: GatewaySummary[];
  routes: GatewayRoute[];
  warnings: string[];
}

export interface SecurityFinding {
  severity: string;
  code: string;
  resource: string;
  message: string;
}

export interface SecuritySummary {
  trivy_available: boolean;
  vulnerability_reports: number;
  critical: number;
  high: number;
  medium: number;
  low: number;
  unknown: number;
  pods_scanned: number;
  privileged_containers: number;
  host_namespace_pods: number;
  latest_tag_containers: number;
  findings: SecurityFinding[];
  warnings: string[];
}

export interface NamespaceCost {
  namespace: string;
  pods: number;
  cpu_cores: number;
  memory_gib: number;
  monthly_cost: number;
}

export interface CostEstimate {
  hours: number;
  cpu_core_hour_price: number;
  memory_gib_hour_price: number;
  pods: number;
  total_cpu_cores: number;
  total_memory_gib: number;
  total_cost: number;
  namespaces: NamespaceCost[];
  note: string;
  warnings: string[];
}

export interface InstalledExtension {
  name: string;
  version: string;
  description: string;
  permissions: string[];
  enabled: boolean;
  path: string;
  has_ui: boolean;
  has_wasm: boolean;
  signature_present: boolean;
  checksum_ok: boolean;
}

export interface PluginPlaceholder {
  name: string;
  required: boolean;
  default?: string | null;
  description?: string | null;
}

export interface PluginManifest {
  name: string;
  description: string;
  command: string;
  args: string[];
  placeholders: PluginPlaceholder[];
  risk: "read_only" | "mutating";
  timeout_seconds?: number | null;
  output?: string | null;
}

export interface PluginRunResult {
  stdout: string;
  stderr: string;
  exit_code: number | null;
  timed_out: boolean;
  truncated: boolean;
  omitted_bytes: number;
}

// ---------------------------------------------------------------------------
// Error normalization
// ---------------------------------------------------------------------------

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function errorMessage(err: unknown): string {
  if (typeof err === "string") return err;
  if (err && typeof err === "object") {
    const e = err as { message?: unknown; reason?: unknown; exit_code?: unknown };
    if (typeof e.message === "string" && e.message.trim() !== "") {
      const reason = typeof e.reason === "string" && e.reason !== "" ? ` [${e.reason}]` : "";
      return `${e.message}${reason}`;
    }
    try {
      return JSON.stringify(err);
    } catch {
      return String(err);
    }
  }
  return String(err);
}

// ---------------------------------------------------------------------------
// Invoke wrappers. Command argument names are camelCase on the JS side (Tauri
// default); nested ChangeRequest fields keep the core's snake_case serde shape.
// ---------------------------------------------------------------------------

export async function apiKubeconfigAdd(
  yaml: string,
  filename?: string | null,
): Promise<{ id: string; name: string; contexts: ContextInfo[] }> {
  return invoke("kubeconfig_add", { yaml, filename: filename ?? null });
}

export async function apiKubeconfigList(): Promise<SavedKubeconfig[]> {
  return invoke<SavedKubeconfig[]>("kubeconfig_saved_list");
}

export async function apiKubeconfigRemove(
  id: string,
): Promise<{ removed: boolean; contexts: string[] }> {
  return invoke("kubeconfig_remove", { id });
}

export async function apiKubeconfigNotices(): Promise<string[]> {
  return invoke<string[]>("kubeconfig_notices");
}

export async function apiListContexts(kubeconfig?: string | null): Promise<ContextInfo[]> {
  return invoke<ContextInfo[]>("list_contexts", { kubeconfig: kubeconfig ?? null });
}

export async function apiClusterOverview(
  context: string | null,
  kubeconfig?: string | null,
): Promise<ClusterOverviewResult> {
  return invoke<ClusterOverviewResult>("cluster_overview", {
    context,
    kubeconfig: kubeconfig ?? null,
  });
}

export async function apiListResources(
  context: string | null,
  kind: string,
  namespace: string | null,
  allNamespaces: boolean,
  fieldSelector: string | null = null,
): Promise<ResourceListResult> {
  return invoke<ResourceListResult>("list_resources", {
    context,
    kind,
    namespace,
    allNamespaces,
    fieldSelector,
  });
}

export async function apiGetResource(
  context: string | null,
  kind: string,
  name: string,
  namespace: string | null,
): Promise<ResourceDetailResult> {
  return invoke<ResourceDetailResult>("get_resource", { context, kind, name, namespace });
}

export async function apiGetLogs(
  context: string | null,
  pod: string,
  namespace: string | null,
  container: string | null,
  tailLines: number,
): Promise<LogsResult> {
  return invoke<LogsResult>("get_logs", { context, pod, namespace, container, tailLines });
}

export async function apiListEvents(
  context: string | null,
  namespace: string | null,
  allNamespaces: boolean,
  warningOnly: boolean,
): Promise<EventsResult> {
  return invoke<EventsResult>("list_events", {
    context,
    namespace,
    allNamespaces,
    warningOnly,
  });
}

export async function apiDiagnoseWorkload(
  context: string | null,
  kind: string,
  name: string,
  namespace: string | null,
): Promise<Diagnosis> {
  return invoke<Diagnosis>("diagnose_workload", { context, kind, name, namespace });
}

export async function apiListHelmReleases(
  context: string | null,
  namespace: string | null,
  allNamespaces: boolean,
): Promise<HelmReleasesResult> {
  return invoke<HelmReleasesResult>("list_helm_releases", {
    context,
    namespace,
    allNamespaces,
  });
}

export async function apiPlanChange(
  context: string | null,
  request: Record<string, unknown>,
): Promise<ActionPlan> {
  return invoke<ActionPlan>("plan_change", { context, request });
}

export async function apiApprovePlan(planId: string): Promise<PlanApproval> {
  return invoke<PlanApproval>("approve_plan", { planId });
}

export async function apiDenyPlan(planId: string, reason: string | null): Promise<ActionPlan> {
  return invoke<ActionPlan>("deny_plan", { planId, reason });
}

export async function apiExecutePlan(planId: string, approvalId: string): Promise<ActionExecution> {
  return invoke<ActionExecution>("execute_plan", { planId, approvalId });
}

export async function apiListPlans(): Promise<ActionPlan[]> {
  return invoke<ActionPlan[]>("list_plans");
}

export async function apiAuditTail(limit?: number): Promise<AuditEvent[]> {
  return invoke<AuditEvent[]>("audit_tail", { limit: limit ?? null });
}

export async function apiTopPods(
  context: string | null,
  namespace: string | null,
  allNamespaces: boolean,
): Promise<{ context: ClusterIdentity; count: number; items: Record<string, unknown>[] }> {
  return invoke("top_pods", { context, namespace, allNamespaces });
}

export async function apiTopNodes(
  context: string | null,
): Promise<{ context: ClusterIdentity; count: number; items: Record<string, unknown>[] }> {
  return invoke("top_nodes", { context });
}

export async function apiBridgeStatus(): Promise<BridgeStatus> {
  return invoke<BridgeStatus>("bridge_status");
}

export async function apiListResourceKinds(context: string | null): Promise<ResourceDescriptor[]> {
  return invoke<ResourceDescriptor[]>("list_resource_kinds", { context });
}

export async function apiPlanApplyYaml(context: string | null, yaml: string): Promise<ActionPlan> {
  return invoke<ActionPlan>("plan_apply_yaml", { context, yaml });
}

export async function apiGitopsStatus(context: string | null): Promise<GitOpsStatus> {
  return invoke<GitOpsStatus>("gitops_status", { context });
}

export async function apiGatewayStatus(context: string | null): Promise<GatewayStatus> {
  return invoke<GatewayStatus>("gateway_status", { context });
}

export async function apiSecuritySummary(context: string | null): Promise<SecuritySummary> {
  return invoke<SecuritySummary>("security_summary", { context });
}

export async function apiCostEstimate(
  context: string | null,
  namespace: string | null,
  hours: number | null,
  cpuPriceHour: number | null,
  memoryGibHour: number | null,
): Promise<CostEstimate> {
  return invoke<CostEstimate>("cost_estimate", {
    context,
    namespace,
    hours,
    cpuPriceHour,
    memoryGibHour,
  });
}

export async function apiExtensionList(): Promise<InstalledExtension[]> {
  return invoke<InstalledExtension[]>("extension_list");
}

export async function apiExtensionInstall(path: string): Promise<InstalledExtension> {
  return invoke<InstalledExtension>("extension_install", { path });
}

export async function apiExtensionRemove(name: string): Promise<{ removed: string; ok: boolean }> {
  return invoke("extension_remove", { name });
}

export async function apiExtensionSetEnabled(name: string, enabled: boolean): Promise<InstalledExtension> {
  return invoke<InstalledExtension>("extension_set_enabled", { name, enabled });
}

export async function apiExtensionReadUi(name: string): Promise<string> {
  return invoke<string>("extension_read_ui", { name });
}

export async function apiExtensionBroker(name: string, method: string, params: unknown): Promise<unknown> {
  return invoke<unknown>("extension_broker", { name, method, params });
}

export async function apiPluginList(): Promise<PluginManifest[]> {
  return invoke<PluginManifest[]>("plugin_list");
}

export async function apiPluginRun(
  name: string,
  args: Record<string, string>,
  confirm: boolean,
): Promise<PluginRunResult> {
  return invoke<PluginRunResult>("plugin_run", { name, args, confirm });
}

export interface UpdateInfo {
  available: boolean;
  current_version: string;
  version?: string | null;
  date?: string | null;
  body?: string | null;
  install_restarts_app?: boolean;
}

export interface UpdateDownloadResult {
  downloaded: boolean;
  up_to_date?: boolean;
  version?: string;
  previous_version?: string;
  size?: number;
  current_version?: string;
  install_restarts_app?: boolean;
}

export interface UpdateProgressPayload {
  downloaded?: number;
  total?: number | null;
  percent?: number | null;
  phase?: "downloading" | "verifying";
}

export interface UpdateInstallResult {
  installed: boolean;
  up_to_date?: boolean;
  version?: string;
  previous_version?: string;
  restart_required?: boolean;
  install_restarts_app?: boolean;
}

export async function apiUpdateCheck(): Promise<UpdateInfo> {
  return invoke<UpdateInfo>("update_check");
}

export async function apiUpdateDownload(expectedVersion: string): Promise<UpdateDownloadResult> {
  return invoke<UpdateDownloadResult>("update_download", { expectedVersion });
}

export async function apiUpdateInstall(expectedVersion: string): Promise<UpdateInstallResult> {
  return invoke<UpdateInstallResult>("update_install", { expectedVersion });
}

export async function apiUpdateRestart(): Promise<void> {
  return invoke<void>("update_restart");
}

export async function apiSetInterfaceZoom(zoom: number): Promise<void> {
  return invoke<void>("set_interface_zoom", { zoom });
}

export function isAuthError(err: unknown): boolean {
  const authPattern =
    /\[(AuthError|Unauthorized|KubernetesStatus401|Forbidden|KubernetesStatus403)\]|^authentication failed:|credentials command `[^`]+` failed|cannot start credentials command|kubeconfig exec credentials command/i;
  if (typeof err === "string") return authPattern.test(err);
  if (err && typeof err === "object") {
    const e = err as { exit_code?: unknown; reason?: unknown; message?: unknown };
    if (
      typeof e.reason === "string" &&
      ["AuthError", "Unauthorized", "Forbidden", "KubernetesStatus401", "KubernetesStatus403"].includes(
        e.reason,
      )
    )
      return true;
    if (e.exit_code === 3) return true;
    if (typeof e.message === "string" && authPattern.test(e.message)) return true;
  }
  return false;
}

export async function apiClearClusterSessions(): Promise<void> {
  return invoke<void>("clear_cluster_sessions");
}

export async function apiAppVersion(): Promise<string> {
  return invoke<string>("app_version");
}

export type LlmPayload = {
  kind: string;
  question: string;
  status: string;
  ready?: string | null;
  restarts?: number | null;
  age?: string | null;
  resource?: string | null;
  namespace?: string | null;
  observations: string[];
  events: string[];
  logs_excerpt?: string | null;
  included_events: boolean;
  included_logs: boolean;
  included_identifiers: boolean;
};

export type LlmPreview = {
  host: string;
  chat_url: string;
  model: string;
  payload: LlmPayload;
  messages: { role: string; content: string }[];
};

export type LlmSendResult = {
  content: string;
  model: string;
  usage?: unknown;
  truncated: boolean;
};

export type LlmTestResult = {
  ok: boolean;
  host: string;
  model: string;
  latency_ms: number;
  reply: string;
};

export async function apiAssistantLlmKeyStatus(
  endpoint: string | null,
  allowInsecureHttp: boolean,
): Promise<{ configured: boolean }> {
  return invoke<{ configured: boolean }>("assistant_llm_key_status", {
    endpoint,
    allowInsecureHttp,
  });
}

export async function apiAssistantSetLlmKey(
  key: string | null,
  endpoint: string | null,
  allowInsecureHttp: boolean,
): Promise<{ configured: boolean }> {
  return invoke<{ configured: boolean }>("assistant_set_llm_key", {
    key,
    endpoint,
    allowInsecureHttp,
  });
}

export async function apiAssistantValidateEndpoint(
  endpoint: string,
  allowInsecureHttp: boolean,
): Promise<{ host: string; chat_url: string }> {
  return invoke<{ host: string; chat_url: string }>("assistant_validate_endpoint", {
    endpoint,
    allowInsecureHttp,
  });
}

export async function apiAssistantLlmPrepare(args: {
  context: string | null;
  kind: string;
  name: string;
  namespace: string;
  question: string | null;
  endpoint: string;
  model: string;
  includeEvents: boolean;
  includeLogs: boolean;
  includeIdentifiers: boolean;
  allowInsecureHttp: boolean;
}): Promise<LlmPreview> {
  return invoke<LlmPreview>("assistant_llm_prepare", args);
}

export async function apiAssistantLlmSend(
  endpoint: string,
  model: string,
  payload: LlmPayload,
  allowInsecureHttp: boolean,
): Promise<LlmSendResult> {
  return invoke<LlmSendResult>("assistant_llm_send", {
    endpoint,
    model,
    payload,
    allowInsecureHttp,
  });
}

export async function apiAssistantLlmTest(
  endpoint: string,
  model: string,
  allowInsecureHttp: boolean,
): Promise<LlmTestResult> {
  return invoke<LlmTestResult>("assistant_llm_test", { endpoint, model, allowInsecureHttp });
}

export async function apiNodeDebugPlan(args: {
  context: string | null;
  node: string;
  namespace: string;
  image: string;
  ttlSeconds: number;
}): Promise<ActionPlan> {
  return invoke<ActionPlan>("node_debug_plan", args);
}

export async function apiNodeDebugReady(
  context: string | null,
  namespace: string,
  pod: string,
  uid: string,
  node: string,
): Promise<{ ready: boolean; phase: string }> {
  return invoke<{ ready: boolean; phase: string }>("node_debug_ready", {
    context,
    namespace,
    pod,
    uid,
    node,
  });
}

export async function apiNodeDebugCleanup(
  context: string | null,
  namespace: string,
  pod: string,
  uid: string,
  node: string,
): Promise<{ deleted: boolean }> {
  return invoke<{ deleted: boolean }>("node_debug_cleanup", {
    context,
    namespace,
    pod,
    uid,
    node,
  });
}
