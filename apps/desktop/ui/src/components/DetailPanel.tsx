/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { Logs } from "./Sessions";
import { PanelBottom, PanelRight } from "lucide-react";
import { Editor } from "./Editor";
import { Inspect, Metrics } from "./Inspect";
import { ReleaseFiles } from "./Registry";
import { desk } from "../workspace";
import { runInAction } from "mobx";
import { useState, type ReactNode } from "react";
import { observer } from "mobx-react";
import {
  apiListResources,
  apiNodeDebugPlan,
  errorMessage,
  type ResourceSummary,
} from "../api";
import { store } from "../store";
import type { DetailTab } from "../store";
import { DIAGNOSABLE_KINDS } from "../views";
import { useQuery } from "../live";
import { matchesSummary } from "../format";
import {
  asRecord,
  formatTimestamp,
  helmField,
  planAction,
  planExpired,
  planStatusTone,
  planTargets,
  riskTone,
  severityTone,
  shortId,
  statusTone,
} from "../format";
import { Badge } from "./Badge";
import { DiffView } from "./DiffView";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";

function PanelShell({
  title,
  subtitle,
  children,
  headerExtra,
  fill = false,
}: {
  title: string;
  subtitle?: string;
  children: ReactNode;
  headerExtra?: ReactNode;
  fill?: boolean;
}) {
  return (
    <>
      <div className="detail-header">
        <div className="detail-heading">
          <div className="detail-title">{title}</div>
          {subtitle ? <div className="detail-sub">{subtitle}</div> : null}
        </div>
        <div className="detail-header-actions">
          {headerExtra}
          <button
            className="icon-btn"
            onClick={() => desk.toggleDetailDock()}
            aria-label={desk.detailDock === "right" ? "Dock details to bottom" : "Dock details to the right"}
            title={desk.detailDock === "right" ? "Dock to bottom" : "Dock to right"}
          >
            {desk.detailDock === "right" ? <PanelBottom /> : <PanelRight />}
          </button>
          <button
            className="icon-btn"
            onClick={() => store.clearSelection()}
            aria-label="Close details"
            title="Close details"
          >
            ✕
          </button>
        </div>
      </div>
      <div className={"detail-body" + (fill ? " detail-body-fill" : "")}>{children}</div>
    </>
  );
}

function CompactSummaryTable({ items }: { items: ResourceSummary[] }) {
  return (
    <table className="compact-table">
      <thead>
        <tr>
          <th>Name</th>
          <th>Status</th>
          <th>Ready</th>
          <th>Restarts</th>
          <th>Age</th>
        </tr>
      </thead>
      <tbody>
        {items.map((item, index) => (
          <tr key={`${item.uid ?? item.name}:${index}`}>
            <td className="cell-name">{item.name}</td>
            <td>
              <Badge tone={statusTone(item.status)}>{item.status || "—"}</Badge>
            </td>
            <td>{item.ready ?? "—"}</td>
            <td>{item.restarts != null ? String(item.restarts) : "—"}</td>
            <td>{item.age}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function CompactEventTable({ items, clickable = false }: { items: ResourceSummary[]; clickable?: boolean }) {
  return (
    <table className="compact-table">
      <thead>
        <tr>
          <th>Last seen</th>
          <th>Type</th>
          <th>Reason</th>
          <th>Message</th>
        </tr>
      </thead>
      <tbody>
        {items.map((item, index) => (
          <tr
            key={`${item.uid ?? item.name}:${index}`}
            className={clickable ? "clickable" : undefined}
            onClick={clickable ? () => void store.openSummary(item, "events") : undefined}
          >
            <td>{item.columns["last_seen"] ?? item.age}</td>
            <td>
              <Badge tone={statusTone(item.status)}>{item.status || "—"}</Badge>
            </td>
            <td>{item.columns["reason"] ?? "—"}</td>
            <td className="wrap-cell">{item.columns["message"] ?? "—"}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}


const NodeShellDialog = observer(function NodeShellDialog({
  node,
  defaultNamespace,
  onClose,
}: {
  node: string;
  defaultNamespace: string;
  onClose: () => void;
}) {
  const [namespace, setNamespace] = useState(defaultNamespace);
  const [image, setImage] = useState("busybox:1.36");
  const [minutes, setMinutes] = useState(30);
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  return (
    <div className="modal-overlay" role="presentation">
      <form
        className="modal action-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Node debug shell"
        onSubmit={(event) => {
          event.preventDefault();
          if (!confirmed || busy) return;
          setBusy(true);
          setError("");
          apiNodeDebugPlan({
            context: store.selectedContext || null,
            node,
            namespace: namespace.trim(),
            image: image.trim(),
            ttlSeconds: Math.round(minutes * 60),
          })
            .then((plan) => {
              onClose();
              store.openApprovalModal(plan);
            })
            .catch((err) => setError(errorMessage(err)))
            .finally(() => setBusy(false));
        }}
      >
        <div className="modal-header">
          <div>
            <h2>Node debug shell · {node}</h2>
            <div className="modal-sub">Approval-gated privileged debug Pod (Linux nodes only)</div>
          </div>
          <button
            type="button"
            className="icon-btn"
            onClick={onClose}
            disabled={busy}
            aria-label="Close node shell dialog"
          >
            ✕
          </button>
        </div>
        <div className="modal-body">
          <div className="alert alert-error">
            <strong>High risk:</strong> this creates a privileged Pod with host PID/network/IPC and root
            access to the node through <code>nsenter</code>. It grants host root equivalent access. The
            Pod has no service-account token, is scheduled only on this node, and is stopped by an active
            deadline. Closing the shell deletes the Pod; if the app crashes, the Pod stops at its deadline
            and may need manual cleanup. Cluster Pod Security must allow privileged Pods in the chosen
            namespace, and the image must contain <code>nsenter</code> (default busybox includes it on
            standard images; use your own trusted image if your cluster requires it).
          </div>
          <p className="hint-line">
            Next you will review the exact manifest in the normal approval dialog. Nothing is created
            until you approve and execute that plan.
          </p>
          <div className="form-grid">
            <label>
              Namespace
              <input
                required
                value={namespace}
                onChange={(event) => setNamespace(event.target.value)}
                placeholder="default"
              />
            </label>
            <label>
              Debug image
              <input
                required
                value={image}
                onChange={(event) => setImage(event.target.value)}
                placeholder="busybox:1.36"
                spellCheck={false}
              />
            </label>
            <label>
              Active deadline (minutes)
              <input
                type="number"
                min={5}
                max={240}
                required
                value={minutes}
                onChange={(event) => setMinutes(Number(event.target.value))}
              />
            </label>
          </div>
          <label className="check-row">
            <input
              type="checkbox"
              checked={confirmed}
              onChange={(event) => setConfirmed(event.target.checked)}
            />
            I understand this grants host root equivalent access on {node} through a privileged debug Pod.
          </label>
          {error ? (
            <div className="alert alert-error" role="alert">
              {error}
            </div>
          ) : null}
        </div>
        <div className="modal-footer">
          <button type="button" className="btn" onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <span className="flex-spacer" />
          <button type="submit" className="btn btn-primary" disabled={busy || !confirmed}>
            {busy ? "Creating plan…" : "Create approval plan…"}
          </button>
        </div>
      </form>
    </div>
  );
});


const NodePods = observer(function NodePods({ nodeName }: { nodeName: string }) {
  const [q, setQ] = useState("");
  const [namespace, setNamespace] = useState("");
  const [status, setStatus] = useState("");
  const ctx = store.selectedContext;
  const { data, error, busy, reload } = useQuery(
    () => apiListResources(ctx, "pods", null, true, `spec.nodeName=${nodeName}`),
    [ctx, nodeName, desk.refresh],
  );
  const rows = data?.items ?? [];
  const namespaces = [...new Set(rows.map((row) => row.namespace).filter(Boolean) as string[])].sort();
  const statuses = [...new Set(rows.map((row) => row.status).filter(Boolean))].sort();
  const filtered = rows.filter(
    (row) =>
      (!namespace || row.namespace === namespace) &&
      (!status || row.status === status) &&
      matchesSummary(row, q),
  );
  return (
    <div className="tab-body node-pods">
      <div className="tools node-pods-tools">
        <input
          className="search-input"
          type="search"
          aria-label="Filter pods on node"
          placeholder="Filter pods on this node…"
          value={q}
          onChange={(event) => setQ(event.target.value)}
        />
        <select
          className="filter-select"
          aria-label="Filter pods on node by namespace"
          value={namespace}
          onChange={(event) => setNamespace(event.target.value)}
        >
          <option value="">All namespaces</option>
          {namespaces.map((value) => (
            <option key={value}>{value}</option>
          ))}
        </select>
        <select
          className="filter-select"
          aria-label="Filter pods on node by status"
          value={status}
          onChange={(event) => setStatus(event.target.value)}
        >
          <option value="">All statuses</option>
          {statuses.map((value) => (
            <option key={value}>{value}</option>
          ))}
        </select>
        <button className="btn" onClick={reload} disabled={busy}>
          {busy ? "Refreshing…" : "Refresh"}
        </button>
        <button className="link" onClick={() => store.showPodsForNode(nodeName)}>
          Open in Pods view →
        </button>
      </div>
      {error ? (
        <ErrorState message={error} onRetry={reload} />
      ) : busy && !data ? (
        <LoadingState label="Loading pods on node…" />
      ) : !filtered.length ? (
        <EmptyState
          title={rows.length ? "No matching pods" : "No pods scheduled on this node"}
          hint={
            rows.length
              ? "Change the namespace, status or search filter."
              : "The node has no pods in the current cluster state."
          }
        />
      ) : (
        <div className="table-wrap">
          <table className="compact-table node-pods-table">
            <thead>
              <tr>
                <th>Name</th>
                <th>Namespace</th>
                <th>Status</th>
                <th>Ready</th>
                <th>Restarts</th>
                <th>Age</th>
              </tr>
            </thead>
            <tbody>
              {filtered.map((row) => (
                <tr
                  key={row.uid ?? `${row.namespace}/${row.name}`}
                  className="clickable"
                  onClick={() => void store.openSummary(row, "pods")}
                >
                  <td className="cell-name" title={row.name}>
                    <button
                      className="link"
                      onClick={(event) => {
                        event.stopPropagation();
                        void store.openSummary(row, "pods");
                      }}
                    >
                      {row.name}
                    </button>
                  </td>
                  <td>{row.namespace ?? "—"}</td>
                  <td>
                    <Badge tone={statusTone(row.status)}>{row.status || "—"}</Badge>
                  </td>
                  <td>{row.ready ?? "—"}</td>
                  <td>{row.restarts != null ? String(row.restarts) : "—"}</td>
                  <td>{row.age}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <small className="subtle">
            {filtered.length}
            {filtered.length !== rows.length ? ` / ${rows.length}` : ""} pods · field selector{" "}
            <code>spec.nodeName={nodeName}</code>
          </small>
        </div>
      )}
    </div>
  );
});

const ResourceDetail = observer(function ResourceDetail() {
  const [nodeShellOpen, setNodeShellOpen] = useState(false);
  const detail = store.detail;
  const summary = detail?.summary ?? store.selectedSummary;
  if (!summary) return null;
  const kind = detail?.descriptor.kind ?? summary.kind;
  const plural = store.selectedKindQuery ?? detail?.descriptor.plural ?? kind.toLowerCase();
  const isPod = kind === "Pod";
  const isNode = kind === "Node";
  const canScale = ["Deployment", "StatefulSet", "ReplicaSet", "ReplicationController"].includes(kind);
  const canRestart = ["Deployment", "StatefulSet", "DaemonSet"].includes(kind);
  const nodeUnschedulable = isNode && asRecord(asRecord(detail?.object).spec).unschedulable === true;
  const tabs: { id: DetailTab; label: string }[] = [];
  if (detail) {
    tabs.push({ id: "overview", label: "Overview" });
    if (isNode) tabs.push({ id: "pods", label: "Pods" });
    if (kind !== "Secret") tabs.push({ id: "yaml", label: "YAML" }, { id: "json", label: "JSON" });
    if (isPod || isNode) tabs.push({ id: "metrics", label: "Metrics" });
    tabs.push({ id: "events", label: `Events (${detail.events.length})` });
    if (isPod) tabs.push({ id: "logs", label: "Logs" });
    if (DIAGNOSABLE_KINDS.has(kind)) tabs.push({ id: "diagnose", label: "Diagnose" });
  }

  return (
    <>
    <PanelShell
      fill={store.detailTab === "logs" && isPod}
      title={summary.name}
      subtitle={`${kind}${summary.namespace ? ` · ${summary.namespace}` : " · cluster-scoped"}`}
      headerExtra={
        <button
          className="btn btn-small"
          onClick={() => void store.refreshDetail()}
          disabled={store.detailLoading || store.detailRefreshing}
          title="Reload this resource from the cluster"
        >
          {store.detailRefreshing ? "⟳ Refreshing…" : "⟳ Refresh"}
        </button>
      }
    >
      {store.detailLoading ? <LoadingState label="Loading resource details…" /> : null}
      {store.detailError && !store.detailLoading ? (
        <ErrorState
          message={store.detailError}
          onRetry={() => {
            if (store.selectedSummary && store.selectedKindQuery) {
              void store.openSummary(store.selectedSummary, store.selectedKindQuery);
            }
          }}
        />
      ) : null}
      {detail && !store.detailLoading ? (
        <>
          <div className="summary-strip">
            <Badge tone={statusTone(summary.status)}>{summary.status || "—"}</Badge>
            {summary.ready ? <span>ready {summary.ready}</span> : null}
            {summary.restarts != null ? <span>restarts {summary.restarts}</span> : null}
            <span>age {summary.age}</span>
            <span className="mono" title={summary.uid ?? ""}>
              {shortId(summary.uid, 12)}
            </span>
          </div>

          <div className="action-bar" aria-label="Change actions">
            {isPod && (
              <button
                className="btn btn-primary"
                title="Open an interactive shell in this pod (auto-detects the shell)"
                onClick={() =>
                  desk.open({
                    type: "terminal",
                    item: summary,
                    title: summary.name,
                    containers: store.detailContainers,
                  })
                }
              >
                Shell
              </button>
            )}
            {(isPod || kind === "Service") && (
              <button
                className="btn"
                onClick={() =>
                  desk.open({ type: "forwards", item: summary, title: "Forward · " + summary.name })
                }
              >
                Forward
              </button>
            )}
            {kind !== "Secret" && desk.prefs.assistant && (
              <button
                className="btn"
                onClick={() => {
                  runInAction(() => {
                    desk.assistantItem = summary;
                  });
                  store.setView("assistant");
                }}
              >
                Ask assistant
              </button>
            )}
            {canScale ? (
              <button className="btn" onClick={() => store.requestScale(detail.summary, plural, kind)}>
                Scale…
              </button>
            ) : null}
            {canRestart ? (
              <button className="btn" onClick={() => store.requestRestart(detail.summary, plural, kind)}>
                Restart…
              </button>
            ) : null}
            {isPod ? (
              <>
                <button
                  className="btn"
                  onClick={() => store.requestDebug(detail.summary, store.detailContainers)}
                >
                  Debug pod…
                </button>
                <button
                  className="btn"
                  title="Run one non-interactive command with approval"
                  onClick={() => store.requestExec(detail.summary, store.detailContainers)}
                >
                  Run command…
                </button>
              </>
            ) : null}
            {isNode ? (
              <button className="btn" onClick={() => store.requestCordon(detail.summary, nodeUnschedulable)}>
                {nodeUnschedulable ? "Uncordon…" : "Cordon…"}
              </button>
            ) : null}
            {isNode ? (
              <button className="btn" onClick={() => store.requestDrain(detail.summary)}>
                Drain…
              </button>
            ) : null}
            {isNode ? (
              <button
                className="btn"
                title="Approval-gated privileged debug Pod shell on this node (Linux only)"
                onClick={() => setNodeShellOpen(true)}
              >
                Node shell…
              </button>
            ) : null}
            <button
              className="btn btn-danger"
              onClick={() => store.requestDelete(detail.summary, plural, kind)}
            >
              Delete…
            </button>
          </div>

          <div className="tabs" role="tablist">
            {tabs.map((tab) => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={store.detailTab === tab.id}
                className={`tab ${store.detailTab === tab.id ? "active" : ""}`}
                onClick={() => store.setDetailTab(tab.id)}
              >
                {tab.label}
              </button>
            ))}
          </div>

          {store.detailTab === "overview" && <Inspect detail={detail} />}
          {store.detailTab === "pods" && isNode ? <NodePods nodeName={summary.name} /> : null}
          {store.detailTab === "metrics" && <Metrics detail={detail} />}
          {kind !== "Secret" && store.detailTab === "yaml" ? (
            <div className="tab-body">
              <div className="hint-line">
                Redacted by freelens-core: Secret data/stringData are removed and sensitive env values /
                metadata are stripped.
              </div>
              <button
                className="btn"
                onClick={() => desk.open({ type: "yaml", title: summary.name + ".yaml", text: detail.yaml })}
              >
                Edit in dock
              </button>
              <Editor value={detail.yaml} />
            </div>
          ) : null}

          {kind !== "Secret" && store.detailTab === "json" ? (
            <div className="tab-body">
              <div className="hint-line">Redacted JSON object returned by the core.</div>
              <pre className="code-block">{JSON.stringify(detail.object, null, 2)}</pre>
            </div>
          ) : null}

          {store.detailTab === "events" ? (
            <div className="tab-body">
              {detail.events_warning ? (
                <div className="alert alert-warn">
                  Some events could not be listed: {detail.events_warning}
                </div>
              ) : null}
              {detail.events.length === 0 ? (
                <div className="hint-line">No events found for this {kind.toLowerCase()}.</div>
              ) : (
                <CompactEventTable items={detail.events} clickable />
              )}
            </div>
          ) : null}

          {store.detailTab === "logs" && isPod ? (
            <div className="tab-body detail-logs">
              <button
                className="btn detail-logs-move"
                onClick={() => {
                  desk.open({
                    type: "logs",
                    item: summary,
                    containers: store.detailContainers,
                    title: "Logs · " + summary.name,
                  });
                  store.clearSelection();
                }}
              >
                Move to dock
              </button>
              <Logs item={summary} containers={store.detailContainers} />
            </div>
          ) : null}

          {store.detailTab === "diagnose" && DIAGNOSABLE_KINDS.has(kind) ? (
            <div className="tab-body diagnose">
              {store.diagnoseLoading ? <LoadingState label="Diagnosing workload…" /> : null}
              {store.diagnoseError && !store.diagnoseLoading ? (
                <ErrorState message={store.diagnoseError} onRetry={() => void store.runDiagnose()} />
              ) : null}
              {store.diagnosis && !store.diagnoseLoading ? (
                <>
                  <div className="diagnose-head">
                    <h3>Findings ({store.diagnosis.findings.length})</h3>
                    <button
                      className="btn btn-small"
                      onClick={() => void store.runDiagnose()}
                      disabled={store.diagnoseLoading}
                    >
                      ⟳ Re-run
                    </button>
                  </div>
                  {store.diagnosis.findings.length === 0 ? (
                    <div className="hint-line">No problems detected by the core diagnosis.</div>
                  ) : (
                    <ul className="finding-list">
                      {store.diagnosis.findings.map((finding, index) => (
                        <li
                          key={`${finding.code}:${index}`}
                          className={`finding finding-${finding.severity}`}
                        >
                          <Badge tone={severityTone(finding.severity)}>{finding.severity}</Badge>
                          <div>
                            <strong>{finding.code}</strong>
                            <div>{finding.message}</div>
                          </div>
                        </li>
                      ))}
                    </ul>
                  )}
                  {store.diagnosis.next.length > 0 ? (
                    <>
                      <h3>Next steps</h3>
                      <ol className="next-list">
                        {store.diagnosis.next.map((step, index) => (
                          <li key={index}>{step}</li>
                        ))}
                      </ol>
                    </>
                  ) : null}
                  {store.diagnosis.logs_excerpt ? (
                    <>
                      <h3>
                        Log excerpt
                        {store.diagnosis.logs_pod ? ` · ${store.diagnosis.logs_pod}` : ""}
                      </h3>
                      <pre className="code-block log-block">{store.diagnosis.logs_excerpt}</pre>
                    </>
                  ) : null}
                  {store.diagnosis.pods.length > 0 ? (
                    <>
                      <h3>Pods ({store.diagnosis.pods.length})</h3>
                      <CompactSummaryTable items={store.diagnosis.pods} />
                    </>
                  ) : null}
                  {store.diagnosis.events.length > 0 ? (
                    <>
                      <h3>Events ({store.diagnosis.events.length})</h3>
                      <CompactEventTable items={store.diagnosis.events} />
                    </>
                  ) : null}
                  <h3>Coverage</h3>
                  <div className="coverage-chips">
                    {Object.entries(store.diagnosis.coverage).map(([key, ok]) => (
                      <Badge key={key} tone={ok ? "ok" : "warn"}>
                        {key}: {ok ? "collected" : "unavailable"}
                      </Badge>
                    ))}
                  </div>
                </>
              ) : null}
              {!store.diagnosis && !store.diagnoseLoading && !store.diagnoseError ? (
                <button className="btn" onClick={() => void store.runDiagnose()}>
                  Run diagnosis
                </button>
              ) : null}
            </div>
          ) : null}
        </>
      ) : null}
    </PanelShell>
    {isNode && nodeShellOpen ? (
      <NodeShellDialog
        node={summary.name}
        defaultNamespace={store.namespace || "default"}
        onClose={() => setNodeShellOpen(false)}
      />
    ) : null}
    </>
  );
});

const ReleaseDetail = observer(function ReleaseDetail() {
  const rel = store.selectedRelease;
  if (!rel) return null;
  const name = helmField(rel, ["name"]);
  const ns = helmField(rel, ["namespace"]);
  const status = helmField(rel, ["status"]);
  return (
    <PanelShell title={name || "Helm release"} subtitle={`Helm release${ns ? ` · ${ns}` : ""}`}>
      <div className="summary-strip">
        <Badge tone={statusTone(status)}>{status || "unknown"}</Badge>
        <span>revision {helmField(rel, ["revision"]) || "—"}</span>
        <span>chart {helmField(rel, ["chart"]) || "—"}</span>
      </div>
      <div className="action-bar" aria-label="Helm actions">
        <button className="btn" onClick={() => store.requestHelm("upgrade", rel)}>
          Upgrade…
        </button>
        <button className="btn" onClick={() => store.requestHelm("rollback", rel)}>
          Rollback…
        </button>
        <button className="btn btn-danger" onClick={() => store.requestHelm("uninstall", rel)}>
          Uninstall…
        </button>
      </div>
      <div className="tab-body">
        <h3>Release</h3>
        <dl className="kv-grid">
          <dt>Name</dt>
          <dd>{name || "—"}</dd>
          <dt>Namespace</dt>
          <dd>{ns || "—"}</dd>
          <dt>Revision</dt>
          <dd>{helmField(rel, ["revision"]) || "—"}</dd>
          <dt>Updated</dt>
          <dd>{helmField(rel, ["updated"]) || "—"}</dd>
          <dt>Status</dt>
          <dd>{status || "—"}</dd>
          <dt>Chart</dt>
          <dd>{helmField(rel, ["chart"]) || "—"}</dd>
          <dt>App version</dt>
          <dd>{helmField(rel, ["app_version", "appVersion"]) || "—"}</dd>
        </dl>
        <ReleaseFiles release={name} namespace={ns} />
        <div className="hint-line">
          Every Helm action creates a change plan first; nothing runs until you approve it in the approval
          dialog.
        </div>
      </div>
    </PanelShell>
  );
});

const PlanDetail = observer(function PlanDetail() {
  const plan = store.selectedPlan;
  if (!plan) return null;
  const expired = planExpired(plan);
  const status = expired ? "expired" : plan.status;
  return (
    <PanelShell title="Change plan" subtitle={plan.plan_id}>
      <div className="summary-strip">
        <Badge tone={planStatusTone(status)}>{status}</Badge>
        <Badge tone={riskTone(plan.risk)}>risk: {plan.risk}</Badge>
        <span>{planAction(plan)}</span>
        <span>{formatTimestamp(plan.created_at)}</span>
      </div>
      <button
        className="btn"
        onClick={() => {
          desk.open({ type: "plan", title: plan.summary, plan });
          store.clearSelection();
        }}
      >
        Open in dock
      </button>
      {plan.status === "pending" && !expired ? (
        <div className="action-bar">
          <button className="btn btn-primary" onClick={() => store.openApprovalModal(plan)}>
            Review &amp; approve…
          </button>
        </div>
      ) : null}
      {plan.status === "pending" && expired ? (
        <div className="notice-bar warn">
          This plan has expired. Deny it from the Approvals view and create a new plan.
        </div>
      ) : null}
      <div className="tab-body">
        <p className="plan-summary">{plan.summary}</p>
        <dl className="kv-grid">
          <dt>Plan ID</dt>
          <dd className="mono">{plan.plan_id}</dd>
          <dt>Plan hash</dt>
          <dd className="mono" title={plan.plan_hash}>
            {plan.plan_hash}
          </dd>
          <dt>Context</dt>
          <dd>
            {plan.context.context} @ {plan.context.server}
          </dd>
          <dt>Targets</dt>
          <dd>{planTargets(plan)}</dd>
          <dt>Risk</dt>
          <dd>{plan.risk}</dd>
          <dt>Status</dt>
          <dd>{status}</dd>
          <dt>Created</dt>
          <dd>{formatTimestamp(plan.created_at)}</dd>
          <dt>Expires</dt>
          <dd>{formatTimestamp(plan.expires_at)}</dd>
          {plan.decided_at ? (
            <>
              <dt>Decided</dt>
              <dd>
                {formatTimestamp(plan.decided_at)}
                {plan.decided_by ? ` by ${plan.decided_by}` : ""}
              </dd>
            </>
          ) : null}
          {plan.executed_at ? (
            <>
              <dt>Executed</dt>
              <dd>{formatTimestamp(plan.executed_at)}</dd>
            </>
          ) : null}
          {plan.approval_id ? (
            <>
              <dt>Approval</dt>
              <dd className="mono">{plan.approval_id}</dd>
            </>
          ) : null}
        </dl>
        {plan.error ? <div className="alert alert-error">{plan.error}</div> : null}
        <h3>Unified diff</h3>
        <DiffView diff={plan.diff} />
        {plan.result !== undefined && plan.result !== null ? (
          <>
            <h3>Result</h3>
            <pre className="code-block">{JSON.stringify(plan.result, null, 2)}</pre>
          </>
        ) : null}
        <h3>Request</h3>
        <pre className="code-block">{JSON.stringify(plan.request, null, 2)}</pre>
      </div>
    </PanelShell>
  );
});

const AuditDetail = observer(function AuditDetail() {
  const event = store.selectedAudit;
  if (!event) return null;
  return (
    <PanelShell title={event.event} subtitle={`Audit event · ${formatTimestamp(event.ts)}`}>
      <div className="summary-strip">
        <Badge tone={event.outcome === "executed" ? "ok" : event.outcome ? "warn" : "muted"}>
          {event.outcome ?? event.decision ?? "recorded"}
        </Badge>
        {event.action ? <span>action {event.action}</span> : null}
        {event.risk_class ? <Badge tone={riskTone(event.risk_class)}>{event.risk_class}</Badge> : null}
        {event.client ? <span>client {event.client}</span> : null}
      </div>
      <div className="tab-body">
        <dl className="kv-grid">
          <dt>Timestamp</dt>
          <dd>{event.ts}</dd>
          {event.context ? (
            <>
              <dt>Context</dt>
              <dd>{event.context}</dd>
            </>
          ) : null}
          {event.principal ? (
            <>
              <dt>Principal</dt>
              <dd>{event.principal}</dd>
            </>
          ) : null}
          {event.plan_id ? (
            <>
              <dt>Plan ID</dt>
              <dd className="mono">{event.plan_id}</dd>
            </>
          ) : null}
          {event.approval_id ? (
            <>
              <dt>Approval ID</dt>
              <dd className="mono">{event.approval_id}</dd>
            </>
          ) : null}
          {event.targets && event.targets.length > 0 ? (
            <>
              <dt>Targets</dt>
              <dd>{event.targets.join(", ")}</dd>
            </>
          ) : null}
          {event.detail ? (
            <>
              <dt>Detail</dt>
              <dd>{event.detail}</dd>
            </>
          ) : null}
        </dl>
        <h3>Raw event</h3>
        <pre className="code-block">{JSON.stringify(event, null, 2)}</pre>
      </div>
    </PanelShell>
  );
});

export const DetailPanel = observer(function DetailPanel() {
  return (
    <aside className="detail-panel" aria-label="Details">
      {store.selectedRelease ? (
        <ReleaseDetail />
      ) : store.selectedPlan ? (
        <PlanDetail />
      ) : store.selectedAudit ? (
        <AuditDetail />
      ) : (
        <ResourceDetail />
      )}
    </aside>
  );
});
