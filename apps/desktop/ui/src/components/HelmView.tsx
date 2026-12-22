/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import { useState } from "react";
import { Registry } from "./Registry";
import { store } from "../store";
import { helmField, matchesText, sameRelease, statusTone } from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";

export const HelmView = observer(function HelmView() {
  const [browse, setBrowse] = useState(false);
  const releases = store.helmResult?.releases ?? [];
  const filtered = releases.filter((rel) =>
    matchesText(
      [
        helmField(rel, ["name"]),
        helmField(rel, ["namespace"]),
        helmField(rel, ["status"]),
        helmField(rel, ["chart"]),
        helmField(rel, ["app_version", "appVersion"]),
        helmField(rel, ["revision"]),
      ],
      store.search,
    ),
  );
  const scopeLabel = store.allNamespaces
    ? "All namespaces"
    : `Namespace: ${store.namespace || store.identity?.namespace || "default"}`;

  return (
    <section className="view">
      <div className="tools inset">
        <button className={!browse ? "current" : ""} onClick={() => setBrowse(false)}>
          Releases
        </button>
        <button
          className={browse ? "current" : ""}
          onClick={() => {
            store.clearSelection();
            setBrowse(true);
          }}
        >
          Charts & repositories
        </button>
      </div>
      {browse ? (
        <Registry />
      ) : (
        <>
          <div className="view-header">
            <div className="view-title-row">
              <h1>Helm Releases</h1>
              <span className="count-pill">
                {filtered.length}
                {filtered.length !== releases.length ? ` / ${releases.length}` : ""}
              </span>
              <span className="scope-note">{scopeLabel}</span>
              {store.resourceLoading ? <span className="loading-inline">Loading…</span> : null}
            </div>
            <div className="view-tools">
              <input
                className="search-input"
                type="search"
                value={store.search}
                onChange={(e) => store.setSearch(e.target.value)}
                placeholder="Search releases…"
                aria-label="Search Helm releases"
              />
              <button
                className="btn btn-primary"
                onClick={() => store.requestHelm("install", null)}
                disabled={!store.selectedContext}
              >
                + Install release…
              </button>
              <button
                className="btn"
                onClick={() => void store.refreshCurrentView()}
                disabled={store.resourceLoading}
              >
                ⟳ Refresh
              </button>
            </div>
          </div>
          {store.resourceError && !store.resourceLoading ? (
            <ErrorState message={store.resourceError} onRetry={() => void store.refreshCurrentView()} />
          ) : null}
          {store.resourceLoading ? <LoadingState label="Listing Helm releases…" /> : null}
          {!store.resourceLoading && !store.resourceError && releases.length === 0 ? (
            <EmptyState
              title="No Helm releases found"
              hint="Install a release or change the namespace scope. Helm must be installed (HELM_BIN or PATH)."
            />
          ) : null}
          {!store.resourceLoading && !store.resourceError && releases.length > 0 && filtered.length === 0 ? (
            <EmptyState title="No matches" hint={`No Helm releases match "${store.search}".`} />
          ) : null}
          {!store.resourceLoading && !store.resourceError && filtered.length > 0 ? (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th style={{ width: "22%" }}>Name</th>
                    <th style={{ width: "14%" }}>Namespace</th>
                    <th style={{ width: "80px" }}>Revision</th>
                    <th style={{ width: "18%" }}>Updated</th>
                    <th style={{ width: "11%" }}>Status</th>
                    <th>Chart</th>
                    <th style={{ width: "10%" }}>App version</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((rel, index) => {
                    const name = helmField(rel, ["name"]);
                    const namespace = helmField(rel, ["namespace"]);
                    const status = helmField(rel, ["status"]);
                    const selected = sameRelease(store.selectedRelease, rel);
                    return (
                      <tr
                        key={`${namespace}:${name}:${index}`}
                        className={selected ? "selected" : ""}
                        onClick={() => store.selectRelease(rel)}
                      >
                        <td>
                          <button
                            type="button"
                            className="cell-name"
                            aria-label={`${name || "Unnamed"}: view Helm release${namespace ? ` in ${namespace}` : ""}`}
                          >
                            {name || "—"}
                          </button>
                        </td>
                        <td>{namespace || "—"}</td>
                        <td>{helmField(rel, ["revision"]) || "—"}</td>
                        <td title={helmField(rel, ["updated"])}>{helmField(rel, ["updated"]) || "—"}</td>
                        <td>
                          <Badge tone={statusTone(status)}>{status || "—"}</Badge>
                        </td>
                        <td>{helmField(rel, ["chart"]) || "—"}</td>
                        <td>{helmField(rel, ["app_version", "appVersion"]) || "—"}</td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          ) : null}
        </>
      )}
    </section>
  );
});
