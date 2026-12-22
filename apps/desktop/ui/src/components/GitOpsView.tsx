/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import type { GitOpsApp, ResourceSummary } from "../api";
import { store } from "../store";
import { matchesText, statusTone } from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";


function gitopsKindQuery(kind: string): string {
  if (kind === "Application") return "applications.argoproj.io";
  if (kind === "Kustomization") return "kustomizations.kustomize.toolkit.fluxcd.io";
  if (kind === "HelmRelease") return "helmreleases.helm.toolkit.fluxcd.io";
  return `${kind.toLowerCase()}s`;
}

function openGitopsApp(app: GitOpsApp) {
  const summary: ResourceSummary = {
    api_version: "",
    kind: app.kind,
    name: app.name,
    namespace: app.namespace || null,
    status: app.health,
    age: "—",
    columns: {
      engine: app.engine,
      sync: app.sync ?? "",
      revision: app.revision ?? "",
      message: app.message ?? "",
    },
  };
  void store.openSummary(summary, gitopsKindQuery(app.kind));
}

export const GitOpsView = observer(function GitOpsView() {
  const status = store.gitopsStatus;
  const apps = status?.apps ?? [];
  const filtered = apps.filter((app) =>
    matchesText(
      [
        app.engine,
        app.kind,
        app.namespace,
        app.name,
        app.health,
        app.sync ?? "",
        app.revision ?? "",
        app.message ?? "",
      ],
      store.search,
    ),
  );
  const totals = status?.totals ?? {
    total: 0,
    healthy: 0,
    degraded: 0,
    progressing: 0,
    suspended: 0,
    unknown: 0,
  };

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>GitOps</h1>
          <span className="count-pill">
            {filtered.length}
            {filtered.length !== apps.length ? ` / ${apps.length}` : ""}
          </span>
          <span className="scope-note">Flux Kustomizations/HelmReleases and Argo CD Applications</span>
          {store.gitopsLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(event) => store.setSearch(event.target.value)}
            placeholder="Search GitOps apps…"
            aria-label="Search GitOps applications"
          />
          <button className="btn" onClick={() => store.setView("customresourcedefinitions")}>
            CRDs
          </button>
          <button
            className="btn"
            onClick={() => void store.refreshCurrentView()}
            disabled={store.gitopsLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>

      {store.actionError && <div className="alert alert-error">{store.actionError}</div>}
      {store.gitopsError && !store.gitopsLoading ? (
        <ErrorState message={store.gitopsError} onRetry={() => void store.refreshCurrentView()} />
      ) : null}
      {store.gitopsLoading && !status ? <LoadingState label="Discovering GitOps applications…" /> : null}
      {status && !store.gitopsLoading ? (
        <div className="insight-scroll">
          <div className="card-grid">
            <div className="stat-card">
              <span className="stat-label">Total apps</span>
              <span className="stat-value">{totals.total}</span>
              <span className="stat-sub">
                Flux {status.flux_available ? "detected" : "not installed"} · Argo{" "}
                {status.argo_available ? "detected" : "not installed"}
              </span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Healthy</span>
              <span className="stat-value">{totals.healthy}</span>
              <span className="stat-sub">Ready / Synced / Healthy</span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Degraded</span>
              <span className="stat-value">{totals.degraded}</span>
              <span className="stat-sub">Ready=False or Degraded/Missing</span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Progressing</span>
              <span className="stat-value">{totals.progressing}</span>
              <span className="stat-sub">Reconciling or Unknown</span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Suspended / Unknown</span>
              <span className="stat-value">
                {totals.suspended} / {totals.unknown}
              </span>
              <span className="stat-sub">Suspended spec or missing status</span>
            </div>
          </div>

          {status.warnings.length > 0 ? (
            <div className="alert alert-warn">
              <strong>Warnings:</strong> {status.warnings.join(" · ")}
            </div>
          ) : null}
          {status.sources.length > 0 ? (
            <div className="hint-line">Sources: {status.sources.join(", ")}</div>
          ) : null}

          {apps.length === 0 ? (
            <EmptyState
              title="No GitOps applications found"
              hint="Install Flux (Kustomization/HelmRelease) or Argo CD (Application) CRDs and applications to see them here. GitOps reads are discover-driven and read-only."
            />
          ) : filtered.length === 0 ? (
            <EmptyState title="No matches" hint={`No GitOps apps match "${store.search}".`} />
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th style={{ width: "70px" }}>Engine</th>
                    <th style={{ width: "12%" }}>Kind</th>
                    <th style={{ width: "12%" }}>Namespace</th>
                    <th style={{ width: "16%" }}>Name</th>
                    <th style={{ width: "95px" }}>Health</th>
                    <th style={{ width: "95px" }}>Sync</th>
                    <th style={{ width: "14%" }}>Revision</th>
                    <th>Message</th>
                    <th>Action</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((app, index) => (
                    <tr
                      key={`${app.engine}:${app.kind}:${app.namespace}:${app.name}:${index}`}
                      className="clickable"
                      title={`Open ${app.kind} ${app.name}`}
                      onClick={() => openGitopsApp(app)}
                    >
                      <td>{app.engine}</td>
                      <td>{app.kind}</td>
                      <td>{app.namespace || "—"}</td>
                      <td className="cell-name" title={app.name}>
                        <button
                          className="link"
                          onClick={(event) => {
                            event.stopPropagation();
                            openGitopsApp(app);
                          }}
                        >
                          {app.name || "—"}
                        </button>
                      </td>
                      <td>
                        <Badge tone={statusTone(app.health)}>{app.health}</Badge>
                      </td>
                      <td>{app.sync ?? "—"}</td>
                      <td className="mono" title={app.revision ?? ""}>
                        {app.revision ?? "—"}
                      </td>
                      <td className="wrap-cell" title={app.message ?? ""}>
                        {app.message ?? "—"}
                      </td>
                      <td>
                        <button
                          className="btn"
                          disabled={store.actionCreating || app.suspended}
                          onClick={(event) => {
                            event.stopPropagation();
                            const argo = app.kind === "Application";
                            void store.submitAction({
                              action: "patch",
                              kind: argo
                                ? "applications.argoproj.io"
                                : app.kind === "Kustomization"
                                  ? "kustomizations.kustomize.toolkit.fluxcd.io"
                                  : "helmreleases.helm.toolkit.fluxcd.io",
                              name: app.name,
                              namespace: app.namespace,
                              patch_type: "merge",
                              patch: argo
                                ? { operation: { sync: { prune: false } } }
                                : {
                                    metadata: {
                                      annotations: {
                                        "reconcile.fluxcd.io/requestedAt": new Date().toISOString(),
                                      },
                                    },
                                  },
                            });
                          }}
                        >
                          {app.kind === "Application" ? "Plan sync" : "Plan reconcile"}
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      ) : null}
    </section>
  );
});
