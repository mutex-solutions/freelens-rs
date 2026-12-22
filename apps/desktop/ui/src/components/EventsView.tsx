import { observer } from "mobx-react";
import { store } from "../store";
import { matchesSummary, statusTone } from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";

export const EventsView = observer(function EventsView() {
  const allItems = store.eventsResult?.items ?? [];
  const items = allItems.filter((item) => matchesSummary(item.summary, store.search));
  const allNamespaces = store.eventsResult ? store.allNamespaces : false;

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Events</h1>
          <span className="count-pill">
            {items.length}
            {items.length !== allItems.length ? ` / ${allItems.length}` : ""}
          </span>
          <span className="scope-note">
            {allNamespaces
              ? "All namespaces"
              : `Namespace: ${store.namespace || store.identity?.namespace || "default"}`}
          </span>
          {store.resourceLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(e) => store.setSearch(e.target.value)}
            placeholder="Search events…"
            aria-label="Search events"
          />
          <label className="toggle" title="Show only Warning events">
            <input
              type="checkbox"
              checked={store.eventsWarningOnly}
              onChange={(e) => store.setEventsWarningOnly(e.target.checked)}
            />
            <span>Warnings only</span>
          </label>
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
        <ErrorState
          message={store.resourceError}
          onRetry={() => void store.refreshCurrentView()}
        />
      ) : null}
      {store.resourceLoading ? <LoadingState label="Loading events…" /> : null}
      {!store.resourceLoading && !store.resourceError && allItems.length === 0 ? (
        <EmptyState
          title="No events found"
          hint={
            store.eventsWarningOnly
              ? "No warning events in this scope. Clear the warnings-only filter or widen the namespace scope."
              : 'Try another namespace or enable "All namespaces".'
          }
        />
      ) : null}
      {!store.resourceLoading &&
      !store.resourceError &&
      allItems.length > 0 &&
      items.length === 0 ? (
        <EmptyState title="No matches" hint={`No events match "${store.search}".`} />
      ) : null}
      {!store.resourceLoading && !store.resourceError && items.length > 0 ? (
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: "90px" }}>Last seen</th>
                <th style={{ width: "90px" }}>Type</th>
                <th style={{ width: "16%" }}>Reason</th>
                {allNamespaces ? <th style={{ width: "12%" }}>Namespace</th> : null}
                <th style={{ width: "18%" }}>Object</th>
                <th>Message</th>
                <th style={{ width: "70px" }}>Count</th>
              </tr>
            </thead>
            <tbody>
              {items.map((item, index) => {
                const s = item.summary;
                const reason = s.columns["reason"] ?? "—";
                const selected =
                  store.selectedSummary?.name === s.name &&
                  store.selectedSummary?.kind === "Event" &&
                  (store.selectedSummary?.namespace ?? null) === (s.namespace ?? null) &&
                  (store.selectedSummary?.uid ?? null) === (s.uid ?? null);
                return (
                  <tr
                    key={`${s.uid ?? s.name}:${index}`}
                    className={selected ? "selected" : ""}
                    onClick={() => void store.openSummary(s, "events")}
                  >
                    <td>{s.columns["last_seen"] ?? s.age}</td>
                    <td>
                      <Badge tone={statusTone(s.status)}>{s.status || "—"}</Badge>
                    </td>
                    <td>
                      <button
                        type="button"
                        className="cell-name"
                        aria-label={`${reason}: view event ${s.namespace ? `${s.namespace}/` : ""}${s.name}`}
                      >
                        {reason}
                      </button>
                    </td>
                    {allNamespaces ? <td>{s.namespace ?? "—"}</td> : null}
                    <td>{s.columns["object"] ?? "—"}</td>
                    <td className="wrap-cell" title={s.columns["message"] ?? ""}>
                      {s.columns["message"] ?? "—"}
                    </td>
                    <td>{s.columns["count"] ?? "1"}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : null}
    </section>
  );
});
