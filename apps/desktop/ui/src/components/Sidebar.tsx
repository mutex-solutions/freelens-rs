/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useState } from "react";
import { observer } from "mobx-react";
import {
  Activity,
  Bot,
  Box,
  Boxes,
  ChartNoAxesCombined,
  ChevronRight,
  CircleCheckBig,
  ClipboardList,
  Cloud,
  Container,
  Database,
  FilePlus2,
  GitBranch,
  HardDrive,
  Layers3,
  LayoutDashboard,
  Network,
  Package,
  PanelsTopLeft,
  Plug,
  Puzzle,
  RadioTower,
  Server,
  Settings2,
  ShieldCheck,
  SquareTerminal,
  Star,
  Waypoints,
  type LucideIcon,
} from "lucide-react";
import { store as s } from "../store";
import { desk as d, groups, label } from "../workspace";
import type { ViewId } from "../views";
import { runInAction } from "mobx";
const icons: Partial<Record<ViewId, LucideIcon>> = {
  overview: LayoutDashboard,
  nodes: Server,
  namespaces: Boxes,
  events: Activity,
  pods: Box,
  deployments: Layers3,
  configmaps: Settings2,
  services: Network,
  persistentvolumeclaims: HardDrive,
  serviceaccounts: ShieldCheck,
  customresourcedefinitions: Database,
  helm: Package,
  gitops: GitBranch,
  security: ShieldCheck,
  cost: ChartNoAxesCombined,
  assistant: Bot,
  approvals: CircleCheckBig,
  audit: ClipboardList,
  extensions: Puzzle,
  plugins: Plug,
  terminal: SquareTerminal,
  preferences: Settings2,
  catalog: Cloud,
  allkinds: PanelsTopLeft,
  templates: FilePlus2,
  forwards: RadioTower,
  gateway: Waypoints,
};
export const icon = (id: ViewId) => icons[id] ?? Container;
export const Sidebar = observer(function Sidebar() {
  const [expanded, set] = useState<string[]>(["Workloads", "Custom resources"]);
  const item = (id: ViewId, indent = false) => {
    const Icon = icon(id);
    const favorite = d.prefs.favorites.includes(id);
    return (
      <div key={id} className={"navline " + (id === s.view ? "current " : "") + (indent ? "indent" : "")}>
        <button
          title={label(id)}
          aria-current={id === s.view ? "page" : undefined}
          onClick={() => {
            s.setView(id);
            d.visit(id);
          }}
        >
          {!indent && <Icon />}
          <span>{label(id)}</span>
          {id === "approvals" && s.pendingPlanCount > 0 && <b>{s.pendingPlanCount}</b>}
        </button>
        <button
          className={"pin " + (favorite ? "pinned" : "")}
          title={favorite ? "Remove favorite" : "Add favorite"}
          onClick={() => d.toggle("favorites", id)}
        >
          <Star fill={favorite ? "currentColor" : "none"} />
        </button>
      </div>
    );
  };
  return (
    <>
      {d.navOpen && (
        <div
          className="navveil"
          onClick={() =>
            runInAction(() => {
              d.navOpen = false;
            })
          }
        />
      )}
      <aside className={"navigator " + (d.navOpen ? "expanded" : "collapsed")}>
        <nav aria-label="Cluster navigation">
          {item("catalog")}
          {(() => {
            const pinned = d.prefs.starred.filter((name) => s.contexts.some((c) => c.name === name));
            return pinned.length > 0 ? (
              <>
                <h4>Pinned contexts</h4>
                {pinned.map((name) => (
                  <div
                    className={"navline context-shortcut " + (name === s.selectedContext ? "current " : "")}
                    key={name}
                  >
                    <button
                      title={`Open context ${s.contextLabel(name)}`}
                      onClick={() => {
                        s.openContext(name);
                        if (window.matchMedia("(max-width: 850px)").matches)
                          runInAction(() => {
                            d.navOpen = false;
                          });
                      }}
                    >
                      <Cloud />
                      <span>{s.contextLabel(name)}</span>
                      {name === s.selectedContext && <i className={"lamp " + s.connection} />}
                    </button>
                  </div>
                ))}
              </>
            ) : null;
          })()}
          {d.prefs.favorites.length > 0 && (
            <>
              <h4>Favorite views</h4>
              {d.prefs.favorites.map((id) => item(id))}
            </>
          )}
          <h4>Cluster</h4>
          {groups[0][1].map((id) => item(id))}
          <h4>Resources</h4>
          {groups.slice(1, 7).map(([title, ids]) => {
            const open = expanded.includes(title);
            const Icon = icon(ids[0]);
            return (
              <div key={title}>
                <button
                  className={"group-toggle " + (!open && ids.includes(s.view) ? "current" : "")}
                  aria-expanded={open}
                  onClick={() => set(open ? expanded.filter((x) => x !== title) : [...expanded, title])}
                >
                  <Icon />
                  {title}
                  <ChevronRight className={open ? "down" : ""} />
                </button>
                {open && <div className="tree">{ids.map((id) => item(id, true))}</div>}
              </div>
            );
          })}
          {groups.slice(7, 10).map(([title, ids]) => (
            <div key={title}>
              <h4>{title}</h4>
              {ids.map((id) => item(id))}
            </div>
          ))}
          <h4>Tools</h4>
          {(["templates", "forwards", "extensions", "plugins"] as const).map((id) => item(id))}
        </nav>
        <footer>
          {item("terminal")}
          {item("preferences")}
        </footer>
      </aside>
    </>
  );
});
