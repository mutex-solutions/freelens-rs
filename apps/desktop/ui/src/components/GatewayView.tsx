import { observer } from "mobx-react";
import type { GatewayRoute, GatewaySummary, ResourceSummary } from "../api";
import { store } from "../store";
import { matchesText } from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";


const ROUTE_PLURALS: Record<string, string> = {
  HTTPRoute: "httproutes",
  GRPCRoute: "grpcroutes",
  TLSRoute: "tlsroutes",
  TCPRoute: "tcproutes",
  UDPRoute: "udproutes",
};

function openGateway(gateway: GatewaySummary) {
  const summary: ResourceSummary = {
    api_version: "",
    kind: "Gateway",
    name: gateway.name,
    namespace: gateway.namespace ?? null,
    status: gateway.programmed ? "Programmed" : gateway.accepted ? "Accepted" : "Not accepted",
    age: "—",
    columns: {
      gatewayClass: gateway.gateway_class ?? "",
      addresses: gateway.addresses.join(", "),
      listeners: String(gateway.listeners),
    },
  };
  void store.openSummary(summary, "gateways.gateway.networking.k8s.io");
}

function openRoute(route: GatewayRoute) {
  const plural = ROUTE_PLURALS[route.kind] ?? `${route.kind.toLowerCase()}s`;
  const summary: ResourceSummary = {
    api_version: "",
    kind: route.kind,
    name: route.name,
    namespace: route.namespace ?? null,
    status: route.accepted ? "Accepted" : "Not accepted",
    age: "—",
    columns: {
      gatewayRefs: route.gateway_refs.join(", "),
      hostnames: route.hostnames.join(", "),
      status: route.status,
    },
  };
  void store.openSummary(summary, `${plural}.gateway.networking.k8s.io`);
}

export const GatewayView = observer(function GatewayView() {
  const status = store.gatewayStatus;
  const gateways = (status?.gateways ?? []).filter((gateway) =>
    matchesText(
      [
        gateway.name,
        gateway.namespace ?? "",
        gateway.gateway_class ?? "",
        ...gateway.addresses,
      ],
      store.search,
    ),
  );
  const routes = (status?.routes ?? []).filter((route) =>
    matchesText(
      [
        route.kind,
        route.name,
        route.namespace ?? "",
        ...route.gateway_refs,
        ...route.hostnames,
        route.status,
      ],
      store.search,
    ),
  );

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Gateway API</h1>
          <span className="count-pill">
            {gateways.length + routes.length}
          </span>
          <span className="scope-note">gateway.networking.k8s.io gateways and routes</span>
          {store.gatewayLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(event) => store.setSearch(event.target.value)}
            placeholder="Search gateways and routes…"
            aria-label="Search Gateway API resources"
          />
          <button className="btn" onClick={() => store.setView("customresourcedefinitions")}>
            CRDs
          </button>
          <button
            className="btn"
            onClick={() => void store.refreshCurrentView()}
            disabled={store.gatewayLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>

      {store.gatewayError && !store.gatewayLoading ? (
        <ErrorState
          message={store.gatewayError}
          onRetry={() => void store.refreshCurrentView()}
        />
      ) : null}
      {store.gatewayLoading && !status ? <LoadingState label="Discovering Gateway API resources…" /> : null}
      {status && !store.gatewayLoading ? (
        <div className="insight-scroll">
          {(status.warnings.length > 0 || !status.available) ? (
            <div className="alert alert-warn">
              <strong>Gateway API:</strong>{" "}
              {status.warnings.length > 0
                ? status.warnings.join(" · ")
                : "Gateway CRDs are not installed."}
            </div>
          ) : null}

          <div className="section-card">
            <div className="section-card-header">
              <span>Gateways ({gateways.length})</span>
            </div>
            <div className="section-card-body">
              {gateways.length === 0 ? (
                <div className="hint-line">No gateways found in the cluster.</div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th style={{ width: "14%" }}>Namespace</th>
                        <th style={{ width: "20%" }}>Name</th>
                        <th style={{ width: "14%" }}>Class</th>
                        <th>Addresses</th>
                        <th style={{ width: "90px" }}>Accepted</th>
                        <th style={{ width: "100px" }}>Programmed</th>
                        <th style={{ width: "80px" }}>Listeners</th>
                      </tr>
                    </thead>
                    <tbody>
                      {gateways.map((gateway, index) => (
                        <tr
                          key={`${gateway.namespace ?? ""}:${gateway.name}:${index}`}
                          className="clickable"
                          title={`Open Gateway ${gateway.name}`}
                          onClick={() => openGateway(gateway)}
                        >
                          <td>{gateway.namespace ?? "—"}</td>
                          <td className="cell-name">
                            <button
                              className="link"
                              onClick={(event) => {
                                event.stopPropagation();
                                openGateway(gateway);
                              }}
                            >
                              {gateway.name || "—"}
                            </button>
                          </td>
                          <td>{gateway.gateway_class ?? "—"}</td>
                          <td>{gateway.addresses.length > 0 ? gateway.addresses.join(", ") : "—"}</td>
                          <td>
                            <Badge tone={gateway.accepted ? "ok" : "bad"}>
                              {gateway.accepted ? "Accepted" : "Not accepted"}
                            </Badge>
                          </td>
                          <td>
                            <Badge tone={gateway.programmed ? "ok" : "warn"}>
                              {gateway.programmed ? "Programmed" : "Pending"}
                            </Badge>
                          </td>
                          <td>{gateway.listeners}</td>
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
              <span>Routes ({routes.length})</span>
            </div>
            <div className="section-card-body">
              {routes.length === 0 ? (
                <div className="hint-line">No Gateway API routes found in the cluster.</div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th style={{ width: "11%" }}>Kind</th>
                        <th style={{ width: "12%" }}>Namespace</th>
                        <th style={{ width: "17%" }}>Name</th>
                        <th style={{ width: "18%" }}>Gateway refs</th>
                        <th>Hostnames</th>
                        <th style={{ width: "95px" }}>Accepted</th>
                        <th style={{ width: "80px" }}>Status</th>
                      </tr>
                    </thead>
                    <tbody>
                      {routes.map((route, index) => (
                        <tr
                          key={`${route.kind}:${route.namespace ?? ""}:${route.name}:${index}`}
                          className="clickable"
                          title={`Open ${route.kind} ${route.name}`}
                          onClick={() => openRoute(route)}
                        >
                          <td>{route.kind}</td>
                          <td>{route.namespace ?? "—"}</td>
                          <td className="cell-name">
                            <button
                              className="link"
                              onClick={(event) => {
                                event.stopPropagation();
                                openRoute(route);
                              }}
                            >
                              {route.name || "—"}
                            </button>
                          </td>
                          <td>{route.gateway_refs.length > 0 ? route.gateway_refs.join(", ") : "—"}</td>
                          <td>{route.hostnames.length > 0 ? route.hostnames.join(", ") : "—"}</td>
                          <td>
                            <Badge tone={route.accepted ? "ok" : "bad"}>
                              {route.accepted ? "Accepted" : "Not accepted"}
                            </Badge>
                          </td>
                          <td>{route.status}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>

          {status.gateways.length === 0 && status.routes.length === 0 ? (
            <EmptyState
              title="No Gateway API resources"
              hint="Install the Gateway API CRDs (gateway.networking.k8s.io) and create Gateways/Routes to see them here."
            />
          ) : null}
        </div>
      ) : null}
    </section>
  );
});
