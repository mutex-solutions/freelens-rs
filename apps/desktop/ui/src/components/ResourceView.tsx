/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useState } from "react";
import { observer } from "mobx-react";
import { runInAction as act } from "mobx";
import { ArrowDown, ArrowUp, ChevronLeft, ChevronRight, Columns3, Ellipsis, Search } from "lucide-react";
import {
  apiListResources,
  apiTopNodes,
  apiTopPods,
  errorMessage,
  isAuthError,
  type ResourceSummary as Row,
  type ResourceListResult,
} from "../api";
import { store as s } from "../store";
import { desk as d, label } from "../workspace";
import { copy, stream, useQuery } from "../live";
import { RESOURCE_VIEWS, descriptorQuery, type ViewId } from "../views";
import { matchesSummary, statusTone } from "../format";
import { Badge } from "./Badge";
import { EmptyState, ErrorState, LoadingState } from "./StateViews";
const uid = (r: Row) => r.uid ?? `${r.namespace}/${r.name}`;
type Watch = { event: string; items?: Row[]; item?: Row; error?: string };
function useWatch(kind: string, ready: boolean) {
  const context = s.selectedContext,
    namespace = s.namespace || null,
    allNamespaces = s.allNamespaces,
    enabled = s.autoRefresh;
  const podNodeFilter = kind === "pods" ? s.podNodeFilter : "";
  const fieldSelector = podNodeFilter ? `spec.nodeName=${podNodeFilter}` : null;
  useEffect(() => {
    if (!enabled || !context || !kind || !ready) return;
    const state = (value: string) =>
      act(() => {
        d.watch = value;
      });
    state("Starting…");
    const fallback = () => state("Polling · 5s");
    const timer = setTimeout(fallback, 5000);
    const stop = stream<Watch>(
      "watch-event",
      "watch_start",
      "watch_stop",
      "watchId",
      { context, kind, namespace, allNamespaces, labelSelector: null, fieldSelector },
      (msg) => {
        clearTimeout(timer);
        const list = s.resource;
        if (
          !list ||
          s.selectedContext !== context ||
          s.namespace !== (namespace ?? "") ||
          s.allNamespaces !== allNamespaces ||
          (s.view === "allkinds" ? s.allKindsQuery : s.view) !== kind ||
          (kind === "pods" ? s.podNodeFilter : "") !== podNodeFilter
        )
          return;
        if (msg.error || msg.event === "error") {
          const message = msg.error || "Watch failed";
          if (isAuthError(message)) {
            clearTimeout(timer);
            s.markWatchAuthFailure(message);
            return;
          }
          fallback();
          return;
        }
        act(() => {
          if (msg.event === "snapshot" && msg.items) list.items = msg.items;
          else if (msg.item) {
            const item = msg.item;
            const index = list.items.findIndex((x) => uid(x) === uid(item));
            if (msg.event === "deleted") {
              if (index >= 0) list.items.splice(index, 1);
            } else if (index >= 0) list.items[index] = item;
            else list.items.unshift(item);
          } else {
            fallback();
            return;
          }
          list.count = list.items.length;
          d.watch = "Watching";
        });
      },
      (e) => {
        if (isAuthError(e)) {
          clearTimeout(timer);
          s.markWatchAuthFailure(errorMessage(e));
        } else {
          fallback();
        }
      },
    );
    return () => {
      clearTimeout(timer);
      stop();
      state("");
    };
  }, [context, kind, namespace, allNamespaces, enabled, ready, podNodeFilter, fieldSelector]);
}
export const ResourceView = observer(function ResourceView() {
  const kind = s.view === "allkinds" ? s.allKindsQuery : s.view;
  useWatch(kind, !!s.resource && !s.resourceLoading);
  return (
    <Grid
      key={[s.selectedContext, kind, s.namespace, s.allNamespaces].join(":")}
      kind={kind}
      data={s.resource}
      loading={s.resourceLoading}
      error={s.resourceError}
      retry={s.refresh}
    />
  );
});
export const SplitView = observer(function SplitView() {
  const id = d.split!;
  const { data, error, busy, reload } = useQuery(
    () => apiListResources(s.selectedContext, id, s.namespace || null, s.allNamespaces),
    [id, s.selectedContext, s.namespace, s.allNamespaces, d.refresh],
  );
  return (
    <div className="content-pane split">
      <div className="row inset">
        <select
          aria-label="Second view"
          value={id}
          onChange={(e) =>
            act(() => {
              d.split = e.target.value as ViewId;
            })
          }
        >
          {(Object.keys(RESOURCE_VIEWS) as ViewId[]).map((x) => (
            <option key={x} value={x}>
              {label(x)}
            </option>
          ))}
        </select>
        <button
          onClick={() =>
            act(() => {
              d.split = null;
            })
          }
        >
          Close split
        </button>
      </div>
      <Grid
        key={id}
        kind={id}
        data={busy ? null : (data ?? null)}
        error={error}
        loading={busy}
        retry={reload}
        split
      />
    </div>
  );
});
const Grid = observer(function Grid({
  kind,
  data,
  loading,
  error,
  retry,
  split,
}: {
  kind: string;
  data: ResourceListResult | null;
  loading: boolean;
  error: string | null;
  retry: () => void;
  split?: boolean;
}) {
  const [q, query] = useState("");
  const search = split ? q : s.search;
  const [phase, setPhase] = useState("");
  const [splitNode, setSplitNode] = useState("");
  const [sort, setSort] = useState("");
  const [asc, order] = useState(true);
  const [hidden, hide] = useState<string[]>([]);
  const [page, setPage] = useState(0);
  const [checked, select] = useState<string[]>([]);
  const [menu, show] = useState<{ row: Row; x: number; y: number; opener?: HTMLButtonElement }>();
  const resource = data?.descriptor;
  const secret = resource?.kind === "Secret";
  const rows = data?.items ?? [];
  const def = RESOURCE_VIEWS[kind as ViewId];
  const ctx = s.selectedContext;
  const isPods = kind === "pods" || resource?.kind === "Pod";
  const activeNodeFilter = isPods ? (split ? splitNode : s.podNodeFilter) : "";
  const nodeOptions = [
    ...new Set([
      ...rows.map((row) => String(row.columns?.node ?? "")).filter(Boolean),
      ...(activeNodeFilter ? [activeNodeFilter] : []),
    ]),
  ].sort();
  const namespaceOptions = [
    ...new Set([
      ...rows.map((row) => row.namespace).filter(Boolean) as string[],
      ...d.namespaces,
      ...(s.namespace ? [s.namespace] : []),
    ]),
  ]
    .filter(Boolean)
    .sort();
  const metricsReady = Boolean(data && !error && data.context.context === ctx);
  const metrics = useQuery(async () => {
    if (!metricsReady) return new Map();
    const result =
      kind === "pods"
        ? await apiTopPods(ctx, s.namespace || null, s.allNamespaces)
        : kind === "nodes"
          ? await apiTopNodes(ctx)
          : null;
    return new Map(result?.items.map((m) => [`${m.namespace || ""}/${m.name}`, m]));
  }, [kind, ctx, s.namespace, s.allNamespaces, d.refresh, metricsReady]);
  const custom = secret ? [] : [...new Set(rows.flatMap((x) => Object.keys(x.columns ?? {})))];
  const columns = [
    ...new Set([
      "name",
      ...(resource?.namespaced && s.allNamespaces ? ["namespace"] : []),
      "status",
      ...(rows.some((x) => x.ready != null) ? ["ready"] : []),
      ...(rows.some((x) => x.restarts != null) ? ["restarts"] : []),
      ...(metrics.data?.size ? ["cpu", "memory"] : []),
      ...custom,
      "age",
    ]),
  ];
  const visible = columns.filter((c) => !hidden.includes(c));
  const value = (x: Row, key: string) =>
    String(
      (["name", "namespace", "ready", "restarts", "status", "age"].includes(key)
        ? x[key as keyof Row]
        : (metrics.data?.get(`${x.namespace || ""}/${x.name}`)?.[key] ?? x.columns[key])) ?? "—",
    );
  const filtered = rows.filter(
    (x) =>
      (!resource?.namespaced ||
        s.allNamespaces ||
        !s.namespace ||
        x.namespace === s.namespace) &&
      (!phase || x.status === phase) &&
      (!activeNodeFilter || String(x.columns?.node ?? "") === activeNodeFilter) &&
      matchesSummary(secret ? { ...x, columns: {} } : x, search),
  );
  if (sort)
    filtered.sort((a, b) => {
      const val = (r: Row) => (sort === "age" && r.created_at ? r.created_at : value(r, sort));
      return (asc ? 1 : -1) * val(a).localeCompare(val(b), undefined, { numeric: true });
    });
  const start = Math.min(page, Math.max(0, Math.ceil(filtered.length / 50) - 1)) * 50;
  const slice = filtered.slice(start, start + 50);
  const selected = filtered.filter((x) => checked.includes(uid(x)));
  const toggle = (ids: string[]) =>
    select(
      ids.every((id) => checked.includes(id))
        ? checked.filter((id) => !ids.includes(id))
        : [...new Set([...checked, ...ids])],
    );
  const open = (r: Row) => s.openSummary(r, resource ? descriptorQuery(resource) : kind);
  useEffect(() => {
    setPage(0);
  }, [search, phase, activeNodeFilter, s.namespace, s.allNamespaces]);
  useEffect(() => {
    const esc = (e: KeyboardEvent) => {
      if (e.key === "Escape") show(undefined);
    };
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, []);
  const title = def?.title ?? resource?.kind ?? kind;
  return (
    <section className="view resource">
      <div className="view-header">
        <div className="view-title-row">
          <h1>{title}</h1>
          <span className="count-pill">{filtered.length}</span>
          <small>
            {resource?.api_version} ·{" "}
            {resource?.namespaced ? (s.allNamespaces ? "All namespaces" : s.namespace) : "Cluster scope"}
          </small>
        </div>
        <div className="view-tools">
          {resource?.namespaced && !split ? (
            <select
              className="filter-select"
              aria-label="Filter by namespace"
              value={s.allNamespaces ? "" : s.namespace}
              onChange={(e) => s.filterNamespace(e.target.value === "" ? null : e.target.value)}
            >
              <option value="">All namespaces</option>
              {namespaceOptions.map((ns) => (
                <option key={ns}>{ns}</option>
              ))}
            </select>
          ) : null}
          {isPods ? (
            <select
              className="filter-select"
              aria-label="Filter pods by node"
              value={activeNodeFilter}
              onChange={(e) =>
                split ? setSplitNode(e.target.value) : s.setPodNodeFilter(e.target.value)
              }
            >
              <option value="">All nodes</option>
              {nodeOptions.map((node) => (
                <option key={node}>{node}</option>
              ))}
            </select>
          ) : null}
          <label className="searchbox">
            <Search />
            <input
              type="search"
              aria-label="Search resources"
              placeholder="Filter resources…"
              value={search}
              onChange={(e) => (split ? query(e.target.value) : s.setSearch(e.target.value))}
            />
            <kbd>/</kbd>
          </label>
          {[...new Set(rows.map((x) => x.status).filter(Boolean))].slice(0, 5).map((x) => (
            <button
              className={"chip " + (phase === x ? "current" : "")}
              key={x}
              onClick={() => setPhase(phase === x ? "" : x)}
            >
              {x} <b>{rows.filter((r) => r.status === x).length}</b>
            </button>
          ))}
          {search || phase || activeNodeFilter || (resource?.namespaced && !s.allNamespaces) ? (
            <button
              className="link"
              onClick={() => {
                if (split) query("");
                else s.setSearch("");
                setPhase("");
                if (isPods) {
                  if (split) setSplitNode("");
                  else s.setPodNodeFilter("");
                }
                if (resource?.namespaced && !s.allNamespaces && !split) s.filterNamespace(null);
              }}
            >
              Clear filters
            </button>
          ) : null}
          <div className="flex-spacer" />
          <details className="colmenu">
            <summary className="btn">
              <Columns3 /> Columns
            </summary>
            <div className="panel">
              {columns.slice(1).map((c) => (
                <label key={c}>
                  <input
                    type="checkbox"
                    checked={!hidden.includes(c)}
                    onChange={() => hide(hidden.includes(c) ? hidden.filter((x) => x !== c) : [...hidden, c])}
                  />
                  {c}
                </label>
              ))}
            </div>
          </details>
        </div>
        {selected.length > 0 && (
          <div className="row">
            {selected.length} selected
            <button
              className="link"
              onClick={() =>
                copy(selected.map((r) => [r.namespace, r.name].filter(Boolean).join("/")).join("\n"))
              }
            >
              Copy names
            </button>
            <button onClick={() => select([])}>Clear</button>
          </div>
        )}
        {data?.truncated && (
          <p className="alert alert-warn">The server limited this list. Select a narrower namespace.</p>
        )}
      </div>
      {error ? (
        <ErrorState message={error} onRetry={retry} />
      ) : loading ? (
        <LoadingState label={`Listing ${title}…`} />
      ) : !slice.length ? (
        <EmptyState
          title={rows.length ? "No matching resources" : `No ${title} found`}
          hint="Change filters or try a different namespace."
        />
      ) : (
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>
                  <input
                    type="checkbox"
                    aria-label="Select page"
                    checked={slice.every((x) => checked.includes(uid(x)))}
                    onChange={() => toggle(slice.map(uid))}
                  />
                </th>
                {visible.map((key) => (
                  <th key={key}>
                    <button
                      onClick={() => {
                        order(sort !== key || !asc);
                        setSort(key);
                      }}
                    >
                      {key.replaceAll("_", " ")}
                      {sort === key && (asc ? <ArrowUp /> : <ArrowDown />)}
                    </button>
                  </th>
                ))}
                <th />
              </tr>
            </thead>
            <tbody>
              {slice.map((x) => (
                <tr
                  key={uid(x)}
                  onClick={() => open(x)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    show({ row: x, x: e.clientX, y: e.clientY });
                  }}
                  className={
                    checked.includes(uid(x)) || (s.selectedSummary && uid(s.selectedSummary) === uid(x))
                      ? "selected"
                      : ""
                  }
                >
                  <td onClick={(e) => e.stopPropagation()}>
                    <input
                      type="checkbox"
                      aria-label={"Select " + x.name}
                      checked={checked.includes(uid(x))}
                      onChange={() => toggle([uid(x)])}
                    />
                  </td>
                  {visible.map((key) => (
                    <td key={key} title={value(x, key)}>
                      {key === "name" ? (
                        <button className="cell-name">{x.name}</button>
                      ) : key === "status" ? (
                        <Badge tone={statusTone(x.status)}>{x.status || "—"}</Badge>
                      ) : (
                        value(x, key)
                      )}
                    </td>
                  ))}
                  <td>
                    <button
                      title="Resource actions"
                      onClick={(e) => {
                        e.stopPropagation();
                        const opener = e.currentTarget;
                        const r = opener.getBoundingClientRect();
                        show({ row: x, x: r.left, y: r.bottom, opener });
                      }}
                    >
                      <Ellipsis />
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {filtered.length > 0 && (
        <div className="pagination">
          <small>
            {start + 1}–{start + slice.length} of {filtered.length}
          </small>
          <button title="Previous page" disabled={!start} onClick={() => setPage(start / 50 - 1)}>
            <ChevronLeft />
          </button>
          <button
            title="Next page"
            disabled={start + 50 >= filtered.length}
            onClick={() => setPage(start / 50 + 1)}
          >
            <ChevronRight />
          </button>
        </div>
      )}
      {menu && (
        <div
          className="veil clear"
          onClick={(e) => {
            // The menu item disappears; let the modal capture the persistent button.
            if (e.detail === 0 && s.actionDialog && menu.opener?.isConnected) {
              menu.opener.focus({ preventScroll: true });
            }
            show(undefined);
          }}
        >
          <div
            className="panel contextmenu"
            style={{
              left: Math.max(0, Math.min(innerWidth - 210, menu.x)),
              top: Math.max(0, Math.min(innerHeight - 420, menu.y)),
            }}
          >
            <Actions item={menu.row} kind={resource ? descriptorQuery(resource) : kind} />
          </div>
        </div>
      )}
    </section>
  );
});
function Actions({ item: r, kind }: { item: Row; kind: string }) {
  const pod = r.kind === "Pod";
  const view = () => s.openSummary(r, kind);
  return (
    <>
      <button onClick={view}>View details</button>
      {r.kind !== "Secret" && (
        <button
          onClick={() => {
            void view();
            s.setDetailTab("yaml");
          }}
        >
          View YAML
        </button>
      )}
      {pod && (
        <>
          <button onClick={() => d.open({ type: "logs", item: r, title: "Logs · " + r.name })}>Logs</button>
          <button onClick={() => s.requestExec(r, [])}>Exec command</button>
          <button onClick={() => d.open({ type: "terminal", item: r, title: r.name })}>Pod shell</button>
          <button onClick={() => s.requestDebug(r, [])}>Debug</button>
        </>
      )}
      {(pod || r.kind === "Service") && (
        <button onClick={() => d.open({ type: "forwards", item: r, title: "Port forward" })}>
          Port forward
        </button>
      )}
      {["Deployment", "StatefulSet", "ReplicaSet", "ReplicationController"].includes(r.kind) && (
        <button onClick={() => s.requestScale(r, kind, r.kind)}>Scale</button>
      )}
      {["Deployment", "StatefulSet", "DaemonSet"].includes(r.kind) && (
        <button onClick={() => s.requestRestart(r, kind, r.kind)}>Restart</button>
      )}
      {r.kind === "Node" && (
        <>
          <button onClick={() => s.requestCordon(r, false)}>Cordon</button>
          <button onClick={() => s.requestCordon(r, true)}>Uncordon</button>
          <button onClick={() => s.requestDrain(r)}>Drain</button>
        </>
      )}
      <button onClick={() => copy(r.name)}>Copy name</button>
      <button className="danger" onClick={() => s.requestDelete(r, kind, r.kind)}>
        Delete…
      </button>
    </>
  );
}
