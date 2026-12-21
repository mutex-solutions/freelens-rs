import { useState } from "react";
import { observer } from "mobx-react";
import type { ActionPlan } from "../api";
import { store } from "../store";
import {
  formatTimestamp,
  matchesText,
  planAction,
  planExpired,
  planStatusTone,
  planTargets,
  riskTone,
  shortId,
} from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";

const STATUSES = ["all", "pending", "approved", "executed", "denied", "failed", "expired", "conflict"];

function displayStatus(plan: ActionPlan): string {
  return planExpired(plan) ? "expired" : plan.status;
}

export const ApprovalsView = observer(function ApprovalsView() {
  const [statusFilter, setStatusFilter] = useState("all");
  const plans = store.plans;
  const filtered = plans.filter((plan) => {
    const status = displayStatus(plan);
    if (statusFilter !== "all" && status !== statusFilter) return false;
    return matchesText(
      [
        plan.summary,
        plan.plan_id,
        plan.plan_hash,
        planAction(plan),
        displayStatus(plan),
        plan.risk,
        plan.context.context,
        plan.context.server,
        planTargets(plan),
        plan.decided_by ?? "",
        plan.error ?? "",
      ],
      store.search,
    );
  });

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Approvals</h1>
          <span className="count-pill">
            {filtered.length}
            {filtered.length !== plans.length ? ` / ${plans.length}` : ""}
          </span>
          <span className="scope-note">
            Every change is planned first and executes only after approval here.
          </span>
          {store.plansLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(e) => store.setSearch(e.target.value)}
            placeholder="Search plans…"
            aria-label="Search plans"
          />
          <select
            className="filter-select"
            value={statusFilter}
            onChange={(e) => setStatusFilter(e.target.value)}
            aria-label="Filter by status"
          >
            {STATUSES.map((status) => (
              <option key={status} value={status}>
                {status === "all" ? "All statuses" : status}
              </option>
            ))}
          </select>
          <button
            className="btn"
            onClick={() => void store.loadPlans()}
            disabled={store.plansLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>
      {store.plansError && !store.plansLoading ? (
        <ErrorState message={store.plansError} onRetry={() => void store.loadPlans()} />
      ) : null}
      {store.plansLoading && plans.length === 0 ? <LoadingState label="Loading plans…" /> : null}
      {!store.plansLoading && !store.plansError && plans.length === 0 ? (
        <EmptyState
          title="No change plans yet"
          hint="Use Delete, Scale, Restart, Drain, Debug or Helm actions in resource views; each creates a plan that must be approved here."
        />
      ) : null}
      {!store.plansLoading && !store.plansError && plans.length > 0 && filtered.length === 0 ? (
        <EmptyState title="No matching plans" hint="Adjust the search or status filter." />
      ) : null}
      {!store.plansError && filtered.length > 0 ? (
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: "12%" }}>Created</th>
                <th style={{ width: "95px" }}>Status</th>
                <th style={{ width: "90px" }}>Risk</th>
                <th style={{ width: "10%" }}>Action</th>
                <th>Summary</th>
                <th style={{ width: "15%" }}>Targets</th>
                <th style={{ width: "10%" }}>Context</th>
                <th style={{ width: "12%" }}>Expires</th>
                <th style={{ width: "110px" }}>Plan ID</th>
                <th style={{ width: "80px" }} />
              </tr>
            </thead>
            <tbody>
              {filtered.map((plan) => {
                const status = displayStatus(plan);
                const selected = store.selectedPlan?.plan_id === plan.plan_id;
                return (
                  <tr
                    key={plan.plan_id}
                    className={selected ? "selected" : ""}
                    onClick={() => store.selectPlan(plan)}
                  >
                    <td title={plan.created_at}>{formatTimestamp(plan.created_at)}</td>
                    <td>
                      <Badge tone={planStatusTone(status)}>{status}</Badge>
                    </td>
                    <td>
                      <Badge tone={riskTone(plan.risk)}>{plan.risk}</Badge>
                    </td>
                    <td>{planAction(plan)}</td>
                    <td className="cell-name" title={plan.summary}>
                      {plan.summary}
                    </td>
                    <td title={planTargets(plan)}>{planTargets(plan)}</td>
                    <td>{plan.context.context}</td>
                    <td title={plan.expires_at}>{formatTimestamp(plan.expires_at)}</td>
                    <td className="mono" title={plan.plan_id}>
                      {shortId(plan.plan_id, 14)}
                    </td>
                    <td>
                      {status === "pending" ? (
                        <button
                          className="btn btn-small btn-primary"
                          onClick={(e) => {
                            e.stopPropagation();
                            store.selectPlan(plan);
                            store.openApprovalModal(plan);
                          }}
                        >
                          Review…
                        </button>
                      ) : null}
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
