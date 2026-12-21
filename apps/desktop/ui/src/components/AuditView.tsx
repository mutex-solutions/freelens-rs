import { observer } from "mobx-react";
import { store } from "../store";
import {
  auditSummary,
  formatTimestamp,
  matchesText,
  riskTone,
  shortId,
} from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";
import type { Tone } from "../format";

function eventTone(event: string): Tone {
  if (event === "action_executed") return "ok";
  if (event === "action_failed" || event === "action_denied") return "bad";
  if (event === "approval_decided") return "info";
  return "muted";
}

export const AuditView = observer(function AuditView() {
  const allEvents = store.audit;
  const events = allEvents.filter((event) => matchesText([auditSummary(event)], store.search));

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Audit Log</h1>
          <span className="count-pill">
            {events.length}
            {events.length !== allEvents.length ? ` / ${allEvents.length}` : ""}
          </span>
          <span className="scope-note">
            Append-only redacted JSONL from the shared state directory.
          </span>
          {store.auditLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(e) => store.setSearch(e.target.value)}
            placeholder="Search audit events…"
            aria-label="Search audit events"
          />
          <button
            className="btn"
            onClick={() => void store.loadAudit()}
            disabled={store.auditLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>
      {store.auditError && !store.auditLoading ? (
        <ErrorState message={store.auditError} onRetry={() => void store.loadAudit()} />
      ) : null}
      {store.auditLoading && allEvents.length === 0 ? (
        <LoadingState label="Loading audit events…" />
      ) : null}
      {!store.auditLoading && !store.auditError && allEvents.length === 0 ? (
        <EmptyState
          title="No audit events yet"
          hint="Planning, approving, denying and executing changes append redacted events here."
        />
      ) : null}
      {!store.auditLoading &&
      !store.auditError &&
      allEvents.length > 0 &&
      events.length === 0 ? (
        <EmptyState title="No matches" hint={`No audit events match "${store.search}".`} />
      ) : null}
      {!store.auditError && events.length > 0 ? (
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: "12%" }}>Time</th>
                <th style={{ width: "11%" }}>Event</th>
                <th style={{ width: "85px" }}>Action</th>
                <th style={{ width: "90px" }}>Decision</th>
                <th style={{ width: "90px" }}>Outcome</th>
                <th style={{ width: "90px" }}>Risk</th>
                <th style={{ width: "9%" }}>Client</th>
                <th style={{ width: "10%" }}>Context</th>
                <th style={{ width: "12%" }}>Principal</th>
                <th style={{ width: "14%" }}>Targets</th>
                <th style={{ width: "110px" }}>Plan ID</th>
                <th>Detail</th>
              </tr>
            </thead>
            <tbody>
              {events.map((event, index) => {
                const selected = store.selectedAudit === event;
                return (
                  <tr
                    key={`${event.ts}:${index}`}
                    className={selected ? "selected" : ""}
                    onClick={() => store.selectAudit(event)}
                  >
                    <td title={event.ts}>{formatTimestamp(event.ts)}</td>
                    <td>
                      <Badge tone={eventTone(event.event)}>{event.event}</Badge>
                    </td>
                    <td>{event.action ?? "—"}</td>
                    <td>{event.decision ?? "—"}</td>
                    <td>{event.outcome ?? "—"}</td>
                    <td>
                      {event.risk_class ? (
                        <Badge tone={riskTone(event.risk_class)}>{event.risk_class}</Badge>
                      ) : (
                        "—"
                      )}
                    </td>
                    <td>{event.client ?? "—"}</td>
                    <td>{event.context ?? "—"}</td>
                    <td title={event.principal ?? ""}>{event.principal ?? "—"}</td>
                    <td title={(event.targets ?? []).join(", ")}>
                      {(event.targets ?? []).join(", ") || "—"}
                    </td>
                    <td className="mono" title={event.plan_id ?? ""}>
                      {shortId(event.plan_id, 14)}
                    </td>
                    <td className="wrap-cell" title={event.detail ?? ""}>
                      {event.detail ?? "—"}
                    </td>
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
