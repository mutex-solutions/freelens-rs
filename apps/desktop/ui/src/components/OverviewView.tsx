/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useMemo, useState } from "react";
import { runInAction } from "mobx";
import { observer } from "mobx-react";
import { ArrowUpRight, Box, Boxes, ChevronRight, Layers, Server, TriangleAlert } from "lucide-react";
import {
  apiTopNodes,
  apiTopPods,
  apiListResources,
  apiCostEstimate,
  isAuthError,
  type ClusterSummary,
  type ResourceSummary,
} from "../api";
import { deploymentReadiness, namespaceHealth, usageTotals } from "../dashboard";
import { desk } from "../workspace";
import { store as s } from "../store";
import { useQuery } from "../live";
import { statusTone } from "../format";
import { Badge } from "./Badge";
import { ErrorState, LoadingState } from "./StateViews";
import { UsageChart } from "./UsageChart";
import { useMetricHistory } from "../usage";
import { KIND_QUERY_BY_KIND, type ViewId } from "../views";

// Change scope and route together so a drill-down issues one list request, not
// an intermediate cluster refresh or a query against the previous namespace.
function browse(view: ViewId, namespace = "") {
  runInAction(() => {
    if (view === "pods" || view === "deployments" || view === "events") {
      s.allNamespaces = !namespace;
      s.namespace = namespace;
      if (view === "events") s.eventsWarningOnly = true;
    }
    s.setView(view);
  });
}

function Phases({ summary }: { summary: ClusterSummary }) {
  const total = summary.pods_total;
  const parts: [string, number, string][] = [
    ["Running", summary.pods_running, "var(--ok)"],
    ["Pending", summary.pods_pending, "var(--warn)"],
    ["Failed", summary.pods_failed, "var(--bad)"],
    ["Succeeded", summary.pods_succeeded, "var(--accent)"],
    ["Unknown", summary.pods_unknown, "var(--text-muted)"],
  ];
  let offset = 0;
  return (
    <div className="phases">
      <svg viewBox="0 0 130 130" role="img" aria-label={`${total} total pods`}>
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
              strokeDasharray={`${pct - Math.min(0.32, pct / 10)} 100`}
              strokeDashoffset={-start}
            >
              <title>
                {title}: {n}
              </title>
            </circle>
          );
        })}
        <text
          x="65"
          y="65"
          textAnchor="middle"
          fill="var(--text)"
          fontWeight="650"
          fontSize={total > 9999 ? 18 : 24}
        >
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

function Alerts({ items, empty }: { items: ResourceSummary[]; empty: string }) {
  return (
    <>
      {items.map((x) => (
        <button
          className="alertrow"
          key={x.uid ?? `${x.namespace}/${x.name}`}
          onClick={() => s.openSummary(x, KIND_QUERY_BY_KIND[x.kind] ?? x.kind)}
        >
          <TriangleAlert />
          <div>
            <strong>{x.columns.reason || x.status}</strong> · {x.namespace}
            <p>{x.columns.message || `${x.kind}/${x.name}`}</p>
          </div>
          <small>{x.columns.last_seen ?? x.age}</small>
        </button>
      ))}
      {!items.length && <p className="subtle">{empty}</p>}
    </>
  );
}

function NamespacePanel({ pods }: { pods: ResourceSummary[] }) {
  const [issuesOnly, setIssuesOnly] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const groups = useMemo(() => namespaceHealth(pods), [pods]);
  const rows = issuesOnly ? groups.filter((g) => g.notReady || g.unknown) : groups;
  return (
    <>
      <div className="row">
        <h2>Pods by namespace</h2>
        <label className="toggle">
          <input type="checkbox" checked={issuesOnly} onChange={(e) => setIssuesOnly(e.target.checked)} />
          Needs attention
        </label>
      </div>
      <div className="health-key">
        <span>
          <i className="lamp" style={{ background: "var(--ok)" }} />
          All containers ready
        </span>
        <span>
          <i className="lamp" style={{ background: "var(--warn)" }} />
          Not ready
        </span>
        <span>
          <i className="lamp" style={{ background: "var(--accent)" }} />
          Completed
        </span>
        {groups.some((g) => g.unknown) && (
          <span>
            <i className="lamp" />
            Unknown
          </span>
        )}
      </div>
      {rows.length ? (
        <>
          <div className="health-row health-labels" aria-hidden="true">
            <span>Namespace</span>
            <span>Pod status</span>
            <span>Ready / total</span>
            <span>Restarts</span>
          </div>
          {rows.slice(0, expanded ? rows.length : 5).map((g) => {
            const label = `${g.name}: ${g.ready} ready of ${g.total} pods, ${g.notReady} not ready, ${g.completed} completed, ${g.unknown} unknown, ${g.restarts} restarts`;
            return (
              <button
                key={g.name}
                className="health-row"
                aria-label={`View pods in ${label}`}
                title={label}
                onClick={() => browse("pods", g.name)}
              >
                <span>{g.name}</span>
                <span className="health-bar" aria-hidden="true">
                  <i style={{ flex: g.ready, background: "var(--ok)" }} />
                  <i style={{ flex: g.notReady, background: "var(--warn)" }} />
                  <i style={{ flex: g.completed, background: "var(--accent)" }} />
                  <i style={{ flex: g.unknown, background: "var(--text-muted)" }} />
                </span>
                <span className={g.notReady || g.unknown ? "needs-review" : ""}>
                  {g.ready} / {g.total}
                </span>
                <span>{g.restarts}</span>
                <ChevronRight />
              </button>
            );
          })}
          {rows.length > 5 && (
            <button
              className="link more-namespaces"
              aria-expanded={expanded}
              onClick={() => setExpanded(!expanded)}
            >
              {expanded ? "Show fewer" : `Show all ${rows.length} namespaces`}
            </button>
          )}
        </>
      ) : (
        <p className="subtle">{groups.length ? "No unready or unknown pods." : "No pods to group yet."}</p>
      )}
    </>
  );
}

function useUsage(ctx: string, pods: boolean) {
  return useMetricHistory(
    () => (pods ? apiTopPods(ctx, null, true) : apiTopNodes(ctx)),
    (data) => usageTotals(data.items),
    [ctx, pods],
  );
}

type Comparison = { total: number | null; cpu?: number; memory?: number };
function Usage({ history, total, cpu, memory }: Comparison & { history: ReturnType<typeof useUsage> }) {
  const { latest, error } = history;
  if (error)
    return (
      <div className="usage-note" role="status">
        <p>
          {isAuthError(error)
            ? "Metrics access denied. Check your sign-in and metrics.k8s.io permissions."
            : "Usage unavailable. Check metrics-server and permissions."}
        </p>
        <details>
          <summary>Details</summary>
          {error}
        </details>
        <button className="link" onClick={history.reload}>
          Retry metrics
        </button>
      </div>
    );
  if (!latest)
    return (
      <p role="status" className="subtle">
        Loading usage…
      </p>
    );
  if (!latest.items.length) return <p className="subtle">No metrics reported yet.</p>;
  return (
    <>
      <div className="meters usage-grid">
        <UsageChart
          title="CPU"
          unit="cores"
          samples={history.cpu}
          color="var(--accent)"
          format={(value) => value.toFixed(2)}
          reference={cpu ?? null}
        />
        <UsageChart
          title="Memory"
          unit="GiB"
          samples={history.memory}
          color="var(--violet)"
          format={(value) => value.toFixed(2)}
          reference={memory ?? null}
        />
      </div>
      <small className="usage-caption">
        {latest.items.length}
        {total != null && ` of ${total}`} reporting · Sampled every 15s
      </small>
    </>
  );
}

// Only fetch cluster-wide pod metrics when requested. Keep the node history
// mounted because the health table uses the same snapshot as the charts.
function PodUsage({ ctx, ...props }: Comparison & { ctx: string }) {
  const history = useUsage(ctx, true);
  return <Usage history={history} {...props} />;
}

export const OverviewView = observer(function OverviewView() {
  if (s.overviewError) return <ErrorState message={s.overviewError} onRetry={s.refresh} />;
  if (!s.overview) return <LoadingState label="Connecting to the cluster…" />;
  return <Dashboard summary={s.overview.summary} />;
});

const Dashboard = observer(function Dashboard({ summary }: { summary: ClusterSummary }) {
  const ctx = s.selectedContext;
  const [showPods, setShowPods] = useState(false);
  const [snapshot, setSnapshot] = useState(0);
  const live = s.autoRefresh;
  useEffect(() => {
    if (!live) return;
    const timer = window.setInterval(() => {
      if (!document.hidden) setSnapshot((n) => n + 1);
    }, 60_000);
    return () => window.clearInterval(timer);
  }, [live]);
  const deps = [ctx, snapshot];
  const denied = (kind: string) => summary.warnings.some((w) => w.startsWith(`cannot list ${kind}:`));
  const noPods = denied("pods");
  const noNodes = denied("nodes");
  const nodes = useQuery(
    async () => (noNodes ? undefined : apiListResources(ctx, "nodes", null, true)),
    [...deps, noNodes],
  );
  const deploy = useQuery(() => apiListResources(ctx, "deployments", null, true), deps);
  const pods = useQuery(
    async () => (noPods ? undefined : apiListResources(ctx, "pods", null, true)),
    [...deps, noPods],
  );
  const requests = useQuery(
    async () => (noPods ? undefined : apiCostEstimate(ctx, null, null, null, null)),
    [...deps, noPods],
  );
  const history = useUsage(ctx, false);
  const metrics = new Map(history.latest?.items.map((m) => [m.name, m]));
  const reference = { cpu: requests.data?.total_cpu_cores, memory: requests.data?.total_memory_gib };
  const replicas = deploy.data && deploymentReadiness(deploy.data.items);
  const pending = s.plans.filter((p) => p.status === "pending");
  const notRunning = summary.pods_pending + summary.pods_failed + summary.pods_unknown;
  const stats: [ViewId, string, number | string, string, typeof Server, boolean?][] = [
    [
      "nodes",
      "Nodes",
      noNodes ? "—" : `${summary.nodes_ready} / ${summary.nodes_total}`,
      noNodes ? "List unavailable" : "Ready",
      Server,
      summary.nodes_ready < summary.nodes_total,
    ],
    [
      "pods",
      "Pods",
      noPods ? "—" : summary.pods_running,
      noPods
        ? "List unavailable"
        : `Running · ${summary.pods_pending} pending · ${summary.pods_failed} failed${summary.pods_unknown ? ` · ${summary.pods_unknown} unknown` : ""}`,
      Box,
      notRunning > 0,
    ],
    [
      "deployments",
      "Deployments",
      deploy.data?.count ?? "—",
      deploy.error
        ? "List unavailable"
        : !deploy.data
          ? "Loading…"
          : replicas
            ? `${replicas.ready} / ${replicas.total} replicas ready`
            : "Readiness unavailable",
      Layers,
      !!replicas && replicas.ready < replicas.total,
    ],
    [
      "namespaces",
      "Namespaces",
      denied("namespaces") ? "—" : summary.namespaces,
      denied("namespaces") ? "List unavailable" : `${s.overview?.resource_kinds} resource kinds`,
      Boxes,
    ],
  ];
  return (
    <div className="page dashboard">
      <div className="row heading">
        <div>
          <h1>Cluster overview</h1>
          <small>
            {ctx} · {s.identity?.server_version ?? "Kubernetes"} · All namespaces
          </small>
        </div>
        <div className="row">
          {!denied("events") && summary.warning_events > 0 && (
            <button className="btn warning-link" onClick={() => browse("events")}>
              <TriangleAlert />
              {summary.warning_events} warning{summary.warning_events !== 1 && "s"}
            </button>
          )}
          <button className="btn" onClick={() => s.setView("templates")}>
            Create resource <ArrowUpRight />
          </button>
        </div>
      </div>
      {summary.warnings.map((x, i) => (
        <p key={i} className="alert alert-warn">
          {x}
        </p>
      ))}
      <div className="stats">
        {stats.map(([id, title, n, note, Icon, warn]) => (
          <button key={id} className="panel stat" onClick={() => browse(id)}>
            <div className="row">
              <Icon />
              {title}
              <ArrowUpRight />
            </div>
            <strong>{n}</strong>
            <small className={warn ? "needs-review" : ""}>{note}</small>
          </button>
        ))}
      </div>
      <div className="overviewgrid">
        <section className="panel">
          <div className="row">
            <h2>Resource usage</h2>
            <div role="group" aria-label="Usage source" className="usage-source">
              <button aria-pressed={!showPods} onClick={() => setShowPods(false)}>
                Nodes
              </button>
              <button aria-pressed={showPods} onClick={() => setShowPods(true)}>
                Pods
              </button>
            </div>
            <button className="link" onClick={() => s.setView("cost")}>
              Requests <ArrowUpRight />
            </button>
          </div>
          {showPods ? (
            <PodUsage ctx={ctx} total={noPods ? null : summary.pods_total} {...reference} />
          ) : (
            <Usage history={history} total={noNodes ? null : summary.nodes_total} {...reference} />
          )}
          <small className="request-key">
            {requests.error || noPods
              ? "Pod requests unavailable"
              : requests.data
                ? "Pod requests (limits fallback), not capacity"
                : "Loading requests…"}
          </small>
        </section>
        <section className="panel">
          <div className="row">
            <h2>Pod phases</h2>
            <button className="link" onClick={() => browse("pods")}>
              View pods <ArrowUpRight />
            </button>
          </div>
          {noPods ? <p className="subtle">Pod list unavailable.</p> : <Phases summary={summary} />}
        </section>
        <section className="panel">
          {pods.data && !noPods ? (
            <>
              <NamespacePanel pods={pods.data.items} />
              {pods.data.truncated && <small>Partial pod list</small>}
            </>
          ) : (
            <>
              <h2>Pods by namespace</h2>
              <p className="subtle" role="status">
                {noPods ? "Pod list unavailable." : pods.error || "Loading pods…"}
              </p>
            </>
          )}
        </section>
        <section className="panel">
          <div className="row">
            <h2>Recent warnings</h2>
            <button className="link" onClick={() => browse("events")}>
              Warning events <ArrowUpRight />
            </button>
          </div>
          {denied("events") ? (
            <p className="subtle">Events unavailable.</p>
          ) : (
            <Alerts items={summary.recent_warnings.slice(0, 5)} empty="No recent warnings." />
          )}
        </section>
        <section className="panel">
          <div className="row">
            <h2>Node health</h2>
            <button className="link" onClick={() => s.setView("nodes")}>
              All nodes <ArrowUpRight />
            </button>
          </div>
          {nodes.data?.items.length && !noNodes ? (
            <table className="compact-table node-health">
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
                {[...nodes.data.items]
                  .sort((a, b) => Number(a.status === "Ready") - Number(b.status === "Ready"))
                  .slice(0, 7)
                  .map((node) => {
                    const metric = metrics.get(node.name);
                    return (
                      <tr className="clickable" key={node.name} onClick={() => s.openSummary(node, "nodes")}>
                        <td>
                          <button title={node.name}>{node.name}</button>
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
          ) : (
            <p className="subtle">
              {noNodes
                ? "Node list unavailable."
                : nodes.error || (nodes.busy ? "Loading nodes…" : "No nodes found.")}
            </p>
          )}
        </section>
        <section className="panel">
          <div className="row">
            <h2>Degraded workloads</h2>
            <button className="link" onClick={() => browse("deployments")}>
              Deployments <ArrowUpRight />
            </button>
          </div>
          <Alerts
            items={summary.degraded_workloads.slice(0, 5)}
            empty={
              deploy.error || (deploy.busy ? "Checking deployments…" : "No degraded deployments reported.")
            }
          />
        </section>
        <section className="panel change-activity">
          <div className="row">
            <h2>Change activity</h2>
            <button className="link" onClick={() => s.setView("audit")}>
              Audit log <ArrowUpRight />
            </button>
          </div>
          {pending.slice(0, 3).map((p) => (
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
          {!pending.length && !s.audit.length && <p className="subtle">No recent changes</p>}
        </section>
      </div>
    </div>
  );
});
