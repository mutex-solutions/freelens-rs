import type { ActionPlan, AuditEvent, RiskClass, ResourceSummary } from "./api";

export type Tone = "ok" | "warn" | "bad" | "muted" | "info";

const BAD_STATUSES = new Set([
  "crashloopbackoff",
  "error",
  "failed",
  "imagepullbackoff",
  "errimagepull",
  "oomkilled",
  "notready",
  "createcontainerconfigerror",
  "createcontainererror",
  "invalidimagename",
  "containerstatusunknown",
  "evicted",
  "conflict",
  "unknown",
  "degraded",
  "outofsync",
  "missing",
]);

const WARN_STATUSES = new Set([
  "pending",
  "progressing",
  "terminating",
  "containercreating",
  "podinitializing",
  "<pending>",
  "warning",
  "schedulingdisabled",
  "suspended",
  "approved",
  "expired",
  "notactive",
]);

const MUTED_STATUSES = new Set([
  "scaleddown",
  "idle",
  "terminated",
  "denied",
  "expired",
  "<none>",
  "none",
  "notfound",
]);

const OK_STATUSES = new Set([
  "ready",
  "running",
  "available",
  "active",
  "complete",
  "completed",
  "succeeded",
  "bound",
  "normal",
  "executed",
  "healthy",
  "synced",
]);

export function statusTone(status: string | null | undefined): Tone {
  const s = (status ?? "").trim().toLowerCase();
  if (s === "") return "muted";
  if (BAD_STATUSES.has(s)) return "bad";
  if (OK_STATUSES.has(s)) return "ok";
  if (WARN_STATUSES.has(s)) return "warn";
  if (MUTED_STATUSES.has(s)) return "muted";
  return "info";
}

export function riskTone(risk: RiskClass | string | null | undefined): Tone {
  switch (risk) {
    case "low":
      return "ok";
    case "medium":
      return "warn";
    case "high":
      return "bad";
    case "destructive":
      return "bad";
    default:
      return "muted";
  }
}

export function planStatusTone(status: string | null | undefined): Tone {
  switch (status) {
    case "pending":
      return "warn";
    case "approved":
      return "info";
    case "executed":
      return "ok";
    case "failed":
    case "conflict":
      return "bad";
    case "denied":
    case "expired":
      return "muted";
    default:
      return "info";
  }
}

export function severityTone(severity: string): Tone {
  switch (severity.toLowerCase()) {
    case "error":
    case "critical":
      return "bad";
    case "warning":
    case "warn":
      return "warn";
    case "info":
      return "info";
    default:
      return "muted";
  }
}

export function asRecord(value: unknown): Record<string, unknown> {
  if (value && typeof value === "object" && !Array.isArray(value)) {
    return value as Record<string, unknown>;
  }
  return {};
}

export function formatTimestamp(ts: string | null | undefined): string {
  if (!ts) return "—";
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return ts;
  return date.toLocaleString(undefined, {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  });
}

export function shortId(id: string | null | undefined, length = 10): string {
  if (!id) return "—";
  return id.length <= length ? id : `${id.slice(0, length)}…`;
}

export function prettyJson(value: unknown): string {
  try {
    return JSON.stringify(value, null, 2) ?? String(value);
  } catch {
    return String(value);
  }
}

export function helmField(release: Record<string, unknown>, keys: string[]): string {
  for (const key of keys) {
    const value = release[key];
    if (value === undefined || value === null || value === "") continue;
    if (typeof value === "object") return JSON.stringify(value);
    return String(value);
  }
  return "";
}

export function sameRelease(
  a: Record<string, unknown> | null | undefined,
  b: Record<string, unknown> | null | undefined,
): boolean {
  if (!a || !b) return false;
  return (
    helmField(a, ["name"]) === helmField(b, ["name"]) &&
    helmField(a, ["namespace"]) === helmField(b, ["namespace"])
  );
}

export function matchesSummary(item: ResourceSummary, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const haystack = [
    item.name,
    item.namespace ?? "",
    item.kind,
    item.api_version,
    item.status,
    item.ready ?? "",
    item.age,
    ...Object.values(item.columns),
  ]
    .join(" ")
    .toLowerCase();
  return q.split(/\s+/).every((term) => haystack.includes(term));
}

export function matchesText(parts: Array<string | null | undefined>, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const haystack = parts.join(" ").toLowerCase();
  return q.split(/\s+/).every((term) => haystack.includes(term));
}

export function planExpired(plan: ActionPlan): boolean {
  if (plan.status !== "pending") return false;
  const expires = Date.parse(plan.expires_at);
  return Number.isFinite(expires) && expires < Date.now();
}

export function planTargets(plan: ActionPlan): string {
  if (!plan.targets || plan.targets.length === 0) return "—";
  return plan.targets
    .map((t) => `${t.kind.toLowerCase()}${t.namespace ? ` ${t.namespace}/` : " "}${t.name}`)
    .join(", ");
}

export function planAction(plan: ActionPlan): string {
  const action = plan.request?.action;
  if (typeof action === "string" && action.length > 0) return action;
  return "change";
}

export function auditSummary(event: AuditEvent): string {
  return [
    event.ts,
    event.event,
    event.action ?? "",
    event.decision ?? "",
    event.outcome ?? "",
    event.client ?? "",
    event.context ?? "",
    event.principal ?? "",
    (event.targets ?? []).join(" "),
    event.detail ?? "",
    event.plan_id ?? "",
  ].join(" ");
}
