import { observer } from "mobx-react";
import { store } from "../store";
import { matchesText } from "../format";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";

function formatCost(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return `$${value.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function formatNumber(value: number, digits = 3): string {
  if (!Number.isFinite(value)) return "—";
  return value.toLocaleString(undefined, { maximumFractionDigits: digits });
}

export const CostView = observer(function CostView() {
  const estimate = store.costEstimate;
  const namespaces = (estimate?.namespaces ?? []).filter((entry) =>
    matchesText([entry.namespace], store.search),
  );

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Cost</h1>
          <span className="count-pill">
            {namespaces.length}
            {estimate && namespaces.length !== estimate.namespaces.length
              ? ` / ${estimate.namespaces.length}`
              : ""}
          </span>
          <span className="scope-note">
            Estimate from declared pod CPU/memory requests (limits fallback)
          </span>
          {store.costLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(event) => store.setSearch(event.target.value)}
            placeholder="Search namespaces…"
            aria-label="Search namespaces"
          />
          <button
            className="btn"
            onClick={() => void store.refreshCurrentView()}
            disabled={store.costLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>

      <div className="cost-form-wrap">
        <div className="form-grid cost-form">
          <label className="form-field">
            <span className="form-label">Namespace (optional)</span>
            <input
              type="text"
              value={store.costNamespace}
              onChange={(event) => store.setCostInput("namespace", event.target.value)}
              placeholder="all namespaces"
            />
          </label>
          <label className="form-field">
            <span className="form-label">Hours per month (optional)</span>
            <input
              type="number"
              min={1}
              step="any"
              value={store.costHours}
              onChange={(event) => store.setCostInput("hours", event.target.value)}
              placeholder="730"
            />
          </label>
          <label className="form-field">
            <span className="form-label">CPU price per core-hour (optional)</span>
            <input
              type="number"
              min={0}
              step="any"
              value={store.costCpuPrice}
              onChange={(event) => store.setCostInput("cpuPrice", event.target.value)}
              placeholder="0.04"
            />
          </label>
          <label className="form-field">
            <span className="form-label">Memory price per GiB-hour (optional)</span>
            <input
              type="number"
              min={0}
              step="any"
              value={store.costMemoryPrice}
              onChange={(event) => store.setCostInput("memoryPrice", event.target.value)}
              placeholder="0.005"
            />
          </label>
          <div className="span-2 cost-form-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void store.loadCost()}
              disabled={store.costLoading}
            >
              {store.costLoading ? "Estimating…" : "Estimate cost"}
            </button>
            <span className="form-hint">
              Leave fields blank for core defaults (730 h, $0.04/core-hour, $0.005/GiB-hour).
              Namespace blank means all namespaces.
            </span>
          </div>
        </div>
      </div>

      {store.costError && !store.costLoading ? (
        <ErrorState message={store.costError} onRetry={() => void store.loadCost()} />
      ) : null}
      {store.costLoading && !estimate ? <LoadingState label="Estimating namespace costs…" /> : null}
      {estimate && !store.costLoading ? (
        <div className="insight-scroll">
          <div className="card-grid">
            <div className="stat-card">
              <span className="stat-label">Total monthly cost</span>
              <span className="stat-value">{formatCost(estimate.total_cost)}</span>
              <span className="stat-sub">
                {formatNumber(estimate.hours, 0)} h @ ${estimate.cpu_core_hour_price}/core-h · $
                {estimate.memory_gib_hour_price}/GiB-h
              </span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Pods</span>
              <span className="stat-value">{estimate.pods}</span>
              <span className="stat-sub">in {estimate.namespaces.length} namespace(s)</span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Total CPU requested</span>
              <span className="stat-value">{formatNumber(estimate.total_cpu_cores)}</span>
              <span className="stat-sub">cores</span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Total memory requested</span>
              <span className="stat-value">{formatNumber(estimate.total_memory_gib, 2)}</span>
              <span className="stat-sub">GiB</span>
            </div>
          </div>

          <div className="alert alert-info">{estimate.note}</div>
          {estimate.warnings.length > 0 ? (
            <div className="alert alert-warn">
              <strong>Warnings ({estimate.warnings.length}):</strong>{" "}
              {estimate.warnings.slice(0, 5).join(" · ")}
              {estimate.warnings.length > 5
                ? ` · …and ${estimate.warnings.length - 5} more`
                : ""}
            </div>
          ) : null}

          {estimate.namespaces.length === 0 ? (
            <EmptyState
              title="No pods found"
              hint="No pods matched the selected namespace scope, or pods declare no requests/limits."
            />
          ) : namespaces.length === 0 ? (
            <EmptyState title="No matches" hint={`No namespaces match "${store.search}".`} />
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th style={{ width: "30%" }}>Namespace</th>
                    <th>Pods</th>
                    <th>CPU cores</th>
                    <th>Memory GiB</th>
                    <th>Monthly cost</th>
                  </tr>
                </thead>
                <tbody>
                  {namespaces.map((entry) => (
                    <tr key={entry.namespace}>
                      <td className="cell-name">{entry.namespace}</td>
                      <td>{entry.pods}</td>
                      <td>{formatNumber(entry.cpu_cores)}</td>
                      <td>{formatNumber(entry.memory_gib, 2)}</td>
                      <td>{formatCost(entry.monthly_cost)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      ) : null}
      {!store.costLoading && !store.costError && !estimate ? (
        <EmptyState
          title="No cost estimate yet"
          hint="Click Estimate cost to calculate monthly cost from pod CPU/memory requests."
        />
      ) : null}
    </section>
  );
});
