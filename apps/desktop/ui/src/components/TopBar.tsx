/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useState, useRef } from "react";
import { observer } from "mobx-react";
import { runInAction as act } from "mobx";
import {
  Bell,
  CheckCheck,
  ChevronsUpDown,
  Columns2,
  Command,
  Layers,
  Menu,
  Moon,
  PanelLeft,
  Pause,
  Play,
  Plus,
  Radio,
  RefreshCw,
  Search,
  SquareTerminal,
  Star,
  Sun,
  X,
} from "lucide-react";
import { apiListResources, isTauriRuntime } from "../api";
import { store as s } from "../store";
import { desk as d, label, routes } from "../workspace";
import { icon } from "./Sidebar";
import { isResourceView, type ViewId } from "../views";
import markUrl from "../assets/mark.svg";

function scope(namespace: string) {
  act(() => {
    s.allNamespaces = !namespace;
    s.namespace = namespace;
    s.clearSelection();
    s.resource = null;
    void s.refreshCurrentView();
  });
}
function openPalette() {
  act(() => {
    d.notices = false;
    d.palette = true;
  });
}
function toggleLive() {
  s.setAutoRefresh(!s.autoRefresh);
  d.set({ autoRefresh: s.autoRefresh });
}
export const newYaml = () => d.open({ type: "yaml", title: "New manifest" });
const terminal = () => d.open({ type: "terminal", title: "Terminal" });
function go(id: ViewId) {
  s.setView(id);
  d.visit(id);
}
export const TopBar = observer(function TopBar() {
  const context = s.selectedContext;
  useEffect(() => {
    // Gate the namespace query on an established identity so switching to a
    // failing/SSO context does not launch a second concurrent auth/command.
    if (!context || s.connection !== "connected" || s.selectedContext !== context) return;
    let alive = true;
    apiListResources(context, "namespaces", null, true)
      .then((x) => {
        if (alive)
          act(() => {
            d.namespaces = x.items.map((i) => i.name).sort();
          });
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [context, d.refresh, s.connection, s.selectedContext]);
  useEffect(() => {
    let enterStartedInDialog = false;
    const resetEnter = () => {
      enterStartedInDialog = false;
    };
    const releaseKey = (e: KeyboardEvent) => {
      if (e.key === "Enter") resetEnter();
    };
    const keys = (e: KeyboardEvent) => {
      if (s.updateExitBusy) {
        e.preventDefault();
        return;
      }
      if (d.closing) return;
      const input = (e.target as HTMLElement)?.closest(
        "input,select,textarea,[contenteditable],.xterm,.monaco-editor",
      );
      if (e.key === "Enter") {
        const target = e.target as HTMLElement;
        if (!e.repeat) {
          enterStartedInDialog = !(target instanceof HTMLTextAreaElement) && !!target?.closest(".change-dialog");
        } else if (enterStartedInDialog) {
          // Keep the same press from reaching the opener after dialog dismissal.
          e.preventDefault();
          return;
        }
      }
      if (e.key === "Escape") {
        // Escape belongs to the topmost native dialog while a change is open.
        if (s.approvalPlan || s.actionDialog) return;
        if (d.palette || d.notices)
          act(() => {
            d.palette = false;
            d.notices = false;
          });
        else if (s.selectedSummary || s.selectedPlan || s.selectedRelease || s.selectedAudit)
          s.clearSelection();
        else
          act(() => {
            d.minimized = true;
            if (window.matchMedia("(max-width: 850px)").matches) d.navOpen = false;
          });
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        if (s.approvalPlan) {
          e.preventDefault();
          return;
        }
        const form =
          document.querySelector<HTMLFormElement>(".action-modal") ??
          (!d.palette
            ? document.querySelector<HTMLFormElement>(".toolpage:not([hidden]) form.plan")
            : null);
        if (form) {
          e.preventDefault();
          if (!e.repeat) form.requestSubmit();
        }
        return;
      }
      if (s.approvalPlan || s.actionDialog || d.palette) return;
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        openPalette();
        return;
      }
      if (input) return;
      if (e.key === "/") {
        e.preventDefault();
        const field = document.querySelector<HTMLInputElement>(".content-pane input[type=search]");
        if (field) field.focus();
        else openPalette();
      }
      if (e.key === "F5") {
        e.preventDefault();
        void s.refresh();
        return;
      }
      if (/^F([1-9]|1[012])$/.test(e.key)) {
        const index = Number(e.key.slice(1));
        const id = d.prefs.hotbar[index > 5 ? index - 2 : index - 1];
        if (id) {
          e.preventDefault();
          go(id);
        }
      }
    };
    window.addEventListener("keydown", keys, true);
    window.addEventListener("keyup", releaseKey, true);
    window.addEventListener("blur", resetEnter);
    return () => {
      window.removeEventListener("keydown", keys, true);
      window.removeEventListener("keyup", releaseKey, true);
      window.removeEventListener("blur", resetEnter);
    };
  }, []);
  const ns = s.allNamespaces ? "" : s.namespace || "default";
  return (
    <>
      <header className="mast" inert={d.palette}>
        <div className="wordmark">
          <button className="home" title="Cluster catalog" onClick={() => go("catalog")}>
            <img className="brand-mark" src={markUrl} alt="" />
            <strong>Freelens Rust</strong>
          </button>
          <button
            title="Toggle navigation"
            onClick={() =>
              act(() => {
                d.navOpen = !d.navOpen;
              })
            }
          >
            {d.navOpen ? <PanelLeft /> : <Menu />}
          </button>
        </div>
        <label
          className="picker"
          title={[s.identity?.server, s.identity?.user, s.identity?.server_version]
            .filter(Boolean)
            .join(" · ")}
        >
          <i className={"lamp " + s.connection} />
          <select aria-label="Context" value={context} onChange={(e) => s.openContext(e.target.value)}>
            {!context && <option value="">No context</option>}
            {(() => {
              const pinned = d.prefs.starred.filter((n) => s.contexts.some((c) => c.name === n));
              const recent = d.prefs.recent.filter(
                (n) => n !== s.selectedContext && !pinned.includes(n) && s.contexts.some((c) => c.name === n),
              );
              const others = s.contexts
                .map((c) => c.name)
                .filter((n) => !pinned.includes(n) && !recent.includes(n));
              return (
                <>
                  {pinned.length > 0 && (
                    <optgroup label="Pinned contexts">
                      {pinned.map((n) => (
                        <option key={n} value={n}>{s.contextOptionLabel(n)}</option>
                      ))}
                    </optgroup>
                  )}
                  {recent.length > 0 && (
                    <optgroup label="Recent">
                      {recent.map((n) => (
                        <option key={n} value={n}>{s.contextOptionLabel(n)}</option>
                      ))}
                    </optgroup>
                  )}
                  {others.length > 0 && (
                    <optgroup label={pinned.length || recent.length ? "All contexts" : "Contexts"}>
                      {others.map((n) => (
                        <option key={n} value={n}>{s.contextOptionLabel(n)}</option>
                      ))}
                    </optgroup>
                  )}
                </>
              );
            })()}
          </select>
          <ChevronsUpDown />
        </label>
        <label className="picker namespace">
          <Layers />
          <select aria-label="Namespace" value={ns} onChange={(e) => scope(e.target.value)}>
            <option value="">All namespaces</option>
            {[...new Set([...d.namespaces, "default", ns].filter(Boolean))].map((n) => (
              <option key={n}>{n}</option>
            ))}
          </select>
          <ChevronsUpDown />
        </label>
        <button className="quick" title="Command palette (Ctrl / ⌘ K)" onClick={openPalette}>
          <Search />
          <span>Find resources or run commands…</span>
          <kbd>
            <Command /> K
          </kbd>
        </button>
        <button
          className={"bridge " + (s.bridgeStatus?.running ? "online" : "")}
          title={"Bridge · " + s.bridgeLabel}
          onClick={() => go("approvals")}
        >
          <Radio />
          <span>Bridge</span>
          {s.pendingPlanCount > 0 && <b>{s.pendingPlanCount}</b>}
        </button>
        <button
          className="wide"
          title={s.autoRefresh ? "Pause refresh" : "Resume refresh"}
          onClick={toggleLive}
        >
          {s.autoRefresh ? <Pause /> : <Play />}
        </button>
        <button className="wide" title="Toggle light / dark" onClick={d.themeToggle}>
          {d.light ? <Moon /> : <Sun />}
        </button>
        {s.updateInfo?.version &&
          ["available", "downloading", "verifying", "downloaded", "installing", "installed", "restarting"].includes(
            s.updateState,
          ) && (
            <button
              className="btn btn-small update-chip"
              title={`Show update ${s.updateInfo.version}`}
              aria-label={`Show update ${s.updateChipLabel}`}
              onClick={() => s.revealUpdateCard()}
            >
              {s.updateChipLabel}
            </button>
          )}
        <button
          className="bell"
          title="Notifications"
          onClick={() =>
            act(() => {
              d.notices = !d.notices;
            })
          }
        >
          <Bell />
          {d.notifications.length > 0 && <i />}
        </button>
        <button className="btn btn-primary" title="Apply YAML" onClick={newYaml}>
          <Plus />
          <span>Apply YAML</span>
        </button>
      </header>
      {d.notices && (
        <div
          className="veil"
          onMouseDown={() =>
            act(() => {
              d.notices = false;
            })
          }
        >
          <section className="noticebox panel" onMouseDown={(e) => e.stopPropagation()}>
            <div className="row">
              <h2>Notifications</h2>
              <button
                title="Clear notifications"
                onClick={() =>
                  act(() => {
                    d.notifications = [];
                  })
                }
              >
                <CheckCheck />
              </button>
            </div>
            <button
              className="link"
              onClick={() => {
                go("approvals");
                act(() => {
                  d.notices = false;
                });
              }}
            >
              {s.pendingPlanCount} pending approvals
            </button>
            {d.notifications.map((n, i) => (
              <p key={i}>{n}</p>
            ))}
          </section>
        </div>
      )}
      {d.palette && <Palette />}
    </>
  );
});
export const TabStrip = observer(function TabStrip() {
  return (
    <div className="tabstrip">
      <div className="navtabs">
        {d.tabs.map((id) => {
          const Icon = icon(id);
          return (
            <div key={id} className={s.view === id ? "selected" : ""}>
              <button onClick={() => go(id)}>
                <Icon />
                {label(id)}
              </button>
              {d.tabs.length > 1 && (
                <button
                  title={"Close " + label(id)}
                  onClick={() =>
                    act(() => {
                      d.tabs = d.tabs.filter((x) => x !== id);
                      if (s.view === id) go(d.tabs.at(-1)!);
                    })
                  }
                >
                  <X />
                </button>
              )}
            </div>
          );
        })}
        <button title="Open view" onClick={openPalette}>
          <Plus />
        </button>
      </div>
      <div className={"hotbar " + (d.prefs.autoHide ? "autohide" : "")}>
        {d.prefs.hotbar.slice(0, 11).map((id, i) => {
          const Icon = icon(id);
          return (
            <button key={id} title={`${label(id)} · F${i < 4 ? i + 1 : i + 2}`} onClick={() => go(id)}>
              <Icon />
            </button>
          );
        })}
      </div>
      <button title="Toggle favorite" onClick={() => d.toggle("favorites", s.view)}>
        <Star fill={d.prefs.favorites.includes(s.view) ? "currentColor" : "none"} />
      </button>
      <button
        className="split-toggle"
        title="Split resource view"
        onClick={() =>
          act(() => {
            d.split = d.split ? null : isResourceView(s.view) ? s.view : "pods";
          })
        }
      >
        <Columns2 />
      </button>
      <button title="Refresh · F5" onClick={() => void s.refresh()}>
        <RefreshCw />
      </button>
    </div>
  );
});
export const StatusBar = observer(function StatusBar() {
  const hasUpdateAction =
    Boolean(s.updateInfo?.version) &&
    ["available", "downloading", "verifying", "downloaded", "installing", "installed", "restarting"].includes(
      s.updateState,
    );
  return (
    <footer className="statusbar">
      {!isTauriRuntime() && <strong>DEMO</strong>}
      <i className={"lamp " + s.connection} />
      <span>{s.selectedContext || s.connectionLabel}</span>
      <span>{s.allNamespaces ? "All namespaces" : s.namespace || "default"}</span>
      <span>{s.identity?.server_version}</span>
      <div className="flex-spacer" />
      {s.resource && <span>{s.resource.items.length} items</span>}
      <button onClick={toggleLive}>{s.autoRefresh ? d.watch || "Auto · 5s" : "Paused"}</button>
      <button onClick={() => go("approvals")}>Bridge · {s.bridgeLabel}</button>
      <button
        title={hasUpdateAction ? `Show update ${s.updateChipLabel}` : "Software updates"}
        aria-label={hasUpdateAction ? `Show update ${s.updateChipLabel}` : "Software updates"}
        onClick={() => {
          if (hasUpdateAction) {
            s.revealUpdateCard();
            return;
          }
          d.setPrefsSection("Updates");
          s.setView("preferences");
          if (s.updateState !== "checking" && s.updateState !== "current") {
            void s.checkForUpdates();
          }
        }}
      >
        {hasUpdateAction
          ? s.updateChipLabel
          : `v${s.appVersion || s.updateInfo?.current_version || "…"} · Check updates`}
      </button>
      <button title="Open terminal" onClick={terminal}>
        <SquareTerminal />
      </button>
    </footer>
  );
});
function score(text: string, query: string) {
  const hay = text.toLowerCase();
  const pos = hay.indexOf(query);
  if (pos >= 0) return pos;
  let p = -1;
  for (const ch of query) {
    p = hay.indexOf(ch, p + 1);
    if (p < 0) return Infinity;
  }
  return 100 + p;
}
const Palette = observer(function Palette() {
  const [q, setQ] = useState("");
  const [i, setI] = useState(0);
  const ref = useRef<HTMLDivElement>(null);
  const close = () =>
    act(() => {
      d.palette = false;
    });
  const actions: [string, () => void][] = [
    ["Apply YAML", newYaml],
    ["New terminal", terminal],
    ["Toggle light / dark", d.themeToggle],
    ["Refresh", s.refresh],
    ["Pause / resume refresh", toggleLive],
    ["All namespaces", () => scope("")],
    ["Pin / remove current view in hotbar", () => d.toggle("hotbar", s.view)],
    ["Toggle favorite", () => d.toggle("favorites", s.view)],
    [
      "Check for updates",
      () => {
        d.setPrefsSection("Updates");
        go("preferences");
        void s.checkForUpdates();
      },
    ],
  ];
  const entries = [
    ...routes.map((id) => ({ title: label(id), group: "View", run: () => go(id) })),
    ...actions.map(([title, run]) => ({ title, group: "Command", run })),
    ...s.contexts.map((c) => ({
      title: s.contextOptionLabel(c.name),
      group: d.prefs.starred.includes(c.name) ? "Pinned context" : "Context",
      run: () => s.openContext(c.name),
    })),
    ...d.namespaces.map((n) => ({ title: n, group: "Namespace", run: () => scope(n) })),
    ...s.extensions
      .filter((e) => e.enabled && e.has_ui)
      .map((e) => ({
        title: e.name,
        group: "Extension",
        run: () => {
          go("extensions");
          void s.openExtensionUi(e.name);
        },
      })),
    ...(s.resource?.items ?? []).map((x) => ({
      title: x.name,
      group: x.namespace || x.kind,
      run: () => s.openSummary(x, s.view === "allkinds" ? s.allKindsQuery : s.view),
    })),
  ]
    .map((x) => ({ ...x, rank: score(x.title + " " + x.group, q.toLowerCase()) }))
    .filter((x) => Number.isFinite(x.rank))
    .sort((a, b) => a.rank - b.rank)
    .slice(0, 75);
  useEffect(() => {
    ref.current?.querySelector(".current")?.scrollIntoView({ block: "nearest" });
  }, [i]);
  const select = (n: number) => {
    if (entries[n]) {
      close();
      entries[n].run();
    }
  };
  return (
    <div className="veil" onMouseDown={close}>
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Commands"
        className="palette panel"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <label>
          <Search />
          <input
            autoFocus
            placeholder="Search views, contexts, namespaces and loaded resources"
            value={q}
            onChange={(e) => {
              setQ(e.target.value);
              setI(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") select(i);
              if (["ArrowDown", "ArrowUp"].includes(e.key)) {
                e.preventDefault();
                setI((i + (e.key === "ArrowDown" ? 1 : -1) + entries.length) % (entries.length || 1));
              }
            }}
          />
          <kbd>Esc</kbd>
        </label>
        <div ref={ref}>
          {entries.map((x, n) => (
            <button className={i === n ? "current" : ""} key={n} onClick={() => select(n)}>
              {x.title}
              <small>{x.group}</small>
            </button>
          ))}
          {!entries.length && <p>No matches</p>}
        </div>
      </div>
    </div>
  );
});
