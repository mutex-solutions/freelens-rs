/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import {
  ArrowUpRight,
  Box,
  Boxes,
  CheckCircle2,
  Cpu,
  Layers,
  MemoryStick,
  Server,
  TriangleAlert,
} from "lucide-react";
import { apiTopNodes, apiListResources, apiCostEstimate, type ResourceSummary } from "../api";
import { desk } from "../workspace";
import { store as s } from "../store";
import { useQuery } from "../live";
import { statusTone } from "../format";
import { Badge } from "./Badge";
import { ErrorState, LoadingState } from "./StateViews";
import { KIND_QUERY_BY_KIND, type ViewId } from "../views";

function Phases({ parts, total }: { parts: [string, number, string][]; total: number }) {
  let offset = 0;
  return (
    <div className="phases">
      <svg viewBox="0 0 130 130" role="img" aria-label="Pod phases">
        <circle r="52" cx="65" cy="65" fill="none" stroke="var(--border)" strokeWidth="13" />
        {parts.map(([title, n, color]) => {
          const pct = (n / (total || 1)) * 100;
          const start = offset;
          offset += pct;
          return (
            <circle
              key={title}
              pathLength="100"
              transform="rotate(-90 65 65)"
              r="52"
              cx="65"
              cy="65"
              fill="none"
              stroke={color}
              strokeWidth="13"
              strokeDasharray={`${Math.max(0, pct - 0.36)} 100`}
              strokeDashoffset={-start}
            >
              <title>
                {title}: {n}
              </title>
            </circle>
          );
        })}
        <text x="65" y="65" textAnchor="middle" fill="var(--text)" fontWeight="650" fontSize="24">
          {total}
        </text>
        <text x="65" y="81" textAnchor="middle" fill="var(--text-muted)" fontSize="10">
          Total pods
        </text>
      </svg>
      <div>
        {parts.map(([title, n, color]) => (
          <div className="row" key={title}>
            <i className="lamp" style={{ background: color }} />
            {title}
            <b>{n}</b>
          </div>
        ))}
      </div>
    </div>
  );
}
function Meter({ cpu, used, requested }: { cpu?: boolean; used?: number; requested?: number }) {
  const Icon = cpu ? Cpu : MemoryStick;
  const unit = cpu ? "cores" : "GiB";
  const max = Math.max(used || 0, requested || 0, 0.01);
  const color = cpu ? "var(--accent)" : "var(--violet)";
  return (
    <div className="meter">
      <div className="row">
        <Icon />
        {cpu ? "CPU" : "Memory"}
        <strong>
          {used?.toFixed(2) ?? "—"} <small>{unit}</small>
        </strong>
      </div>
      <svg viewBox="0 0 400 19" preserveAspectRatio="none" aria-hidden="true">
        {[used, requested].map((n, i) => (
          <g key={i}>
            <rect x="0" y={i * 12} width="400" height="7" rx="3" fill="var(--border)" />
            <rect
              x="0"
              y={i * 12}
              width={(400 * (n || 0)) / max}
              height="7"
              rx="3"
              fill={color}
              opacity={i ? 0.53 : 1}
            />
          </g>
        ))}
      </svg>
      <small>
        Requested · {requested?.toFixed(2) ?? "unavailable"} {requested === undefined ? "" : unit}
      </small>
    </div>
  );
}
function Alerts({ items }: { items: ResourceSummary[] }) {
  return (
    <>
      {items.map((x, i) => (
        <button
          className="alertrow"
          key={i}
          onClick={() => s.openSummary(x, KIND_QUERY_BY_KIND[x.kind] ?? x.kind)}
        >
          <TriangleAlert />
          <div>
            <strong>{x.columns.reason ?? x.status}</strong> · {x.namespace}
            <p>{x.columns.message ?? x.name}</p>
          </div>
          <small>{x.columns.last_seen ?? x.age}</small>
        </button>
      ))}
      {!items.length && <p className="subtle">No recent warnings.</p>}
    </>
  );
}
export const OverviewView = observer(function OverviewView() {
  const ctx = s.selectedContext;
  const summary = s.overview?.summary;
  const deps = [ctx, Boolean(summary), desk.refresh];
  const nodes = useQuery(
    async () => (summary ? apiListResources(ctx, "nodes", null, true) : undefined),
    deps,
  );
  const deploy = useQuery(
    async () => (summary ? apiListResources(ctx, "deployments", null, true) : undefined),
    deps,
  );
  const top = useQuery(async () => (summary ? apiTopNodes(ctx) : undefined), deps);
  const requests = useQuery(
    async () => (summary ? apiCostEstimate(ctx, null, null, null, null) : undefined),
    deps,
  );
  if (!summary)
    return s.overviewError ? (
      <ErrorState message={s.overviewError} onRetry={s.refresh} />
    ) : (
      <LoadingState label="Connecting to the cluster…" />
    );
  const stats: [ViewId, string, number | string, string, typeof Server][] = [
    ["nodes", "Nodes", `${summary.nodes_ready} / ${summary.nodes_total}`, "Ready", Server],
    [
      "pods",
      "Pods",
      summary.pods_running,
      `${summary.pods_pending + summary.pods_failed} pending or failed`,
      Box,
    ],
    [
      "deployments",
      "Deployments",
      deploy.data?.count ?? "—",
      deploy.error ? "List unavailable" : "Across all namespaces",
      Layers,
    ],
    ["namespaces", "Namespaces", summary.namespaces, `${s.overview?.resource_kinds} resource kinds`, Boxes],
  ];
  const parts: [string, number, string][] = [
    ["Running", summary.pods_running, "var(--ok)"],
    ["Pending", summary.pods_pending, "var(--warn)"],
    ["Failed", summary.pods_failed, "var(--bad)"],
    ["Succeeded", summary.pods_succeeded, "var(--accent)"],
    ["Unknown", summary.pods_unknown, "var(--text-muted)"],
  ];
  const sum = (key: string, unit: number) =>
    top.data?.items.length ? top.data.items.reduce((n, x) => n + Number(x[key]), 0) / unit : undefined;
  return (
    <div className="page dashboard">
      <div className="row heading">
        <div>
          <h1>Cluster overview</h1>
          <small>
            {ctx} · {s.identity?.server_version ?? "Kubernetes"} · All namespaces
          </small>
        </div>
        <button className="btn" onClick={() => s.setView("templates")}>
          Create resource <ArrowUpRight />
        </button>
      </div>
      {summary.warnings.map((x, i) => (
        <p key={i} className="alert alert-warn">
          {x}
        </p>
      ))}
      <div className="stats">
        {stats.map(([id, title, n, note, Icon]) => (
          <button key={id} className="panel stat" onClick={() => s.setView(id)}>
            <div className="row">
              <Icon />
              {title}
              <ArrowUpRight />
            </div>
            <strong>{n}</strong>
            <small>
              {id === "nodes" && <CheckCircle2 />}
              {note}
            </small>
          </button>
        ))}
      </div>
      <div className="overviewgrid">
        <section className="panel">
          <div className="row">
            <h2>Resource usage</h2>
            <button className="link" onClick={() => s.setView("cost")}>
              Requests <ArrowUpRight />
            </button>
          </div>
          <div className="meters">
            <Meter cpu used={sum("cpu_millicores", 1000)} requested={requests.data?.total_cpu_cores} />
            <Meter used={sum("memory_bytes", 2 ** 30)} requested={requests.data?.total_memory_gib} />
          </div>
          <small title={top.error || requests.error}>
            {top.error
              ? "Node usage unavailable · check metrics-server"
              : requests.error
                ? "Requests unavailable"
                : "Node usage vs. pod requests · relative to the larger value"}
          </small>
        </section>
        <section className="panel">
          <div className="row">
            <h2>Pod phases</h2>
            <button className="link" onClick={() => s.setView("pods")}>
              View pods <ArrowUpRight />
            </button>
          </div>
          <Phases parts={parts} total={summary.pods_total} />
        </section>
        <section className="panel">
          <div className="row">
            <h2>Node health</h2>
            <button className="link" onClick={() => s.setView("nodes")}>
              All nodes <ArrowUpRight />
            </button>
          </div>
          <div className="table-wrap">
            <table className="compact-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Status</th>
                  <th>CPU</th>
                  <th>Memory</th>
                  <th>Age</th>
                </tr>
              </thead>
              <tbody>
                {nodes.data?.items.slice(0, 7).map((node) => {
                  const metric = top.data?.items.find((x) => x.name === node.name);
                  return (
                    <tr className="clickable" key={node.name} onClick={() => s.openSummary(node, "nodes")}>
                      <td>
                        <button>{node.name}</button>
                      </td>
                      <td>
                        <Badge tone={statusTone(node.status)}>{node.status}</Badge>
                      </td>
                      <td>{String(metric?.cpu ?? "—")}</td>
                      <td>{String(metric?.memory ?? "—")}</td>
                      <td>{node.age}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {!nodes.data?.items.length && <p>{nodes.error || "No node information"}</p>}
        </section>
        <section className="panel">
          <div className="row">
            <h2>
              Recent warnings <b>{summary.warning_events}</b>
            </h2>
            <button className="link" onClick={() => s.setView("events")}>
              Events <ArrowUpRight />
            </button>
          </div>
          <Alerts items={summary.recent_warnings.slice(0, 5)} />
        </section>
        <section className="panel">
          <h2>Degraded workloads</h2>
          <Alerts items={summary.degraded_workloads.slice(0, 5)} />
        </section>
        <section className="panel">
          <div className="row">
            <h2>Change activity</h2>
            <button className="link" onClick={() => s.setView("audit")}>
              Audit log <ArrowUpRight />
            </button>
          </div>
          {s.plans
            .filter((p) => p.status === "pending")
            .slice(0, 3)
            .map((p) => (
              <button
                className="alertrow"
                key={p.plan_id}
                onClick={() => desk.open({ type: "plan", title: "Review plan", plan: p })}
              >
                <Badge tone="warn">Pending</Badge>
                {p.summary}
              </button>
            ))}
          {s.audit.slice(0, 3).map((a, i) => (
            <button key={i} className="alertrow" onClick={() => s.selectAudit(a)}>
              {a.event} · {a.context}
              <small>{a.outcome}</small>
            </button>
          ))}
          {!s.plans.length && !s.audit.length && <p>No recent changes</p>}
        </section>
      </div>
    </div>
  );
});
