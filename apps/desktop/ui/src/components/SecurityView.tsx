import { observer } from "mobx-react";
import { store } from "../store";
import { matchesText, severityTone } from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";

export const SecurityView = observer(function SecurityView() {
  const summary = store.securitySummary;
  const findings = (summary?.findings ?? []).filter((finding) =>
    matchesText(
      [finding.severity, finding.code, finding.resource, finding.message],
      store.search,
    ),
  );

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Security</h1>
          <span className="count-pill">{findings.length}</span>
          <span className="scope-note">Trivy Operator reports + pod security posture</span>
          {store.securityLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(event) => store.setSearch(event.target.value)}
            placeholder="Search findings…"
            aria-label="Search security findings"
          />
          <button
            className="btn"
            onClick={() => void store.refreshCurrentView()}
            disabled={store.securityLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>

      {store.securityError && !store.securityLoading ? (
        <ErrorState
          message={store.securityError}
          onRetry={() => void store.refreshCurrentView()}
        />
      ) : null}
      {store.securityLoading && !summary ? <LoadingState label="Summarizing security posture…" /> : null}
      {summary && !store.securityLoading ? (
        <div className="insight-scroll">
          <div className="card-grid">
            <div className="stat-card">
              <span className="stat-label">Trivy Operator</span>
              <span className="stat-value">{summary.trivy_available ? "Available" : "Not detected"}</span>
              <span className="stat-sub">{summary.vulnerability_reports} VulnerabilityReports</span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Critical / High</span>
              <span className="stat-value">
                {summary.critical} / {summary.high}
              </span>
              <span className="stat-sub">
                Medium {summary.medium} · Low {summary.low} · Unknown {summary.unknown}
              </span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Pods scanned</span>
              <span className="stat-value">{summary.pods_scanned}</span>
              <span className="stat-sub">pods inspected for security posture</span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Privileged containers</span>
              <span className="stat-value">{summary.privileged_containers}</span>
              <span className="stat-sub">
                Host namespaces: {summary.host_namespace_pods} pods
              </span>
            </div>
            <div className="stat-card">
              <span className="stat-label">Latest / untagged images</span>
              <span className="stat-value">{summary.latest_tag_containers}</span>
              <span className="stat-sub">containers without a pinned tag or digest</span>
            </div>
          </div>

          {summary.warnings.length > 0 ? (
            <div className="alert alert-warn">
              <strong>Warnings:</strong> {summary.warnings.join(" · ")}
            </div>
          ) : null}

          <div className="section-card">
            <div className="section-card-header">
              <span>Findings ({findings.length})</span>
            </div>
            <div className="section-card-body">
              {summary.findings.length === 0 ? (
                <div className="hint-line">No findings reported (no critical/high Trivy reports or posture issues).</div>
              ) : findings.length === 0 ? (
                <div className="hint-line">No findings match "{store.search}".</div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th style={{ width: "95px" }}>Severity</th>
                        <th style={{ width: "18%" }}>Code</th>
                        <th style={{ width: "22%" }}>Resource</th>
                        <th>Message</th>
                      </tr>
                    </thead>
                    <tbody>
                      {findings.map((finding, index) => (
                        <tr key={`${finding.code}:${finding.resource}:${index}`}>
                          <td>
                            <Badge tone={severityTone(finding.severity)}>{finding.severity}</Badge>
                          </td>
                          <td>{finding.code}</td>
                          <td className="cell-name" title={finding.resource}>
                            {finding.resource || "—"}
                          </td>
                          <td className="wrap-cell">{finding.message}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>

          <div className="section-card">
            <div className="section-card-header">
              <span>Pod posture</span>
            </div>
            <div className="section-card-body">
              <dl className="kv-grid">
                <dt>Pods scanned</dt>
                <dd>{summary.pods_scanned}</dd>
                <dt>Privileged containers</dt>
                <dd>{summary.privileged_containers}</dd>
                <dt>Pods using host namespaces</dt>
                <dd>{summary.host_namespace_pods}</dd>
                <dt>Latest / untagged images</dt>
                <dd>{summary.latest_tag_containers}</dd>
                <dt>Trivy VulnerabilityReports</dt>
                <dd>{summary.vulnerability_reports}</dd>
              </dl>
              <div className="hint-line">
                Trivy counts come from aquasecurity.github.io VulnerabilityReport CRDs; pod posture is
                derived from pod specs (hostNetwork/hostPID/hostIPC, privileged containers, unpinned
                images).
              </div>
            </div>
          </div>
        </div>
      ) : null}
      {!store.securityLoading && !store.securityError && !summary ? (
        <EmptyState title="No security summary available" />
      ) : null}
    </section>
  );
});
