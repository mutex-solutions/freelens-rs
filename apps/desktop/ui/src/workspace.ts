/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { makeAutoObservable, runInAction, toJS } from "mobx";
import { invoke, errorMessage, type ActionPlan, type ResourceSummary } from "./api";
import { RESOURCE_VIEWS, type ViewId } from "./views";

export const groups: [string, ViewId[]][] = [
  ["Cluster", ["overview", "nodes", "namespaces", "events"]],
  [
    "Workloads",
    [
      "pods",
      "deployments",
      "statefulsets",
      "daemonsets",
      "replicasets",
      "replicationcontrollers",
      "jobs",
      "cronjobs",
    ],
  ],
  [
    "Config",
    [
      "configmaps",
      "secrets",
      "resourcequotas",
      "limitranges",
      "horizontalpodautoscalers",
      "poddisruptionbudgets",
      "priorityclasses",
      "runtimeclasses",
      "leases",
      "mutatingwebhookconfigurations",
      "validatingwebhookconfigurations",
    ],
  ],
  [
    "Network",
    [
      "services",
      "endpoints",
      "endpointslices",
      "ingresses",
      "ingressclasses",
      "networkpolicies",
      "gateway",
      "forwards",
    ],
  ],
  ["Storage", ["persistentvolumeclaims", "persistentvolumes", "storageclasses", "volumeattachments"]],
  [
    "Access",
    [
      "serviceaccounts",
      "roles",
      "rolebindings",
      "clusterroles",
      "clusterrolebindings",
      "certificatesigningrequests",
    ],
  ],
  ["Custom resources", ["customresourcedefinitions", "allkinds"]],
  ["Delivery", ["helm", "gitops"]],
  ["Insights", ["security", "cost", "assistant"]],
  ["Governance", ["approvals", "audit"]],
  ["Workspace", ["templates", "extensions", "plugins", "terminal", "catalog", "preferences"]],
];
export const routes = groups.flatMap(([, ids]) => ids);
const names: Partial<Record<ViewId, string>> = {
  catalog: "Cluster catalog",
  allkinds: "All kinds",
  forwards: "Port forwards",
  templates: "Create resource",
  gitops: "GitOps",
  helm: "Helm",
  gateway: "Gateway API",
  cost: "Cost estimate",
  horizontalpodautoscalers: "Autoscalers",
  secrets: "Secrets",
  persistentvolumeclaims: "Volume claims",
  audit: "Audit log",
  customresourcedefinitions: "CRDs",
};
export const label = (id: ViewId) =>
  names[id] ?? RESOURCE_VIEWS[id]?.title ?? id.charAt(0).toUpperCase() + id.slice(1);
export const palette: Record<string, [string, string, string, string]> = {
  freelens: ["Freelens", "#0e121a", "#171d28", "#83a4ff"],
  ayu: ["Ayu", "#0b0e14", "#121923", "#ffb454"],
  "ayu-mirage": ["Ayu Mirage", "#191e2a", "#232a38", "#ffcc7b"],
  dracula: ["Dracula", "#20212c", "#2a2b39", "#bd93f9"],
  graphite: ["Graphite", "#171819", "#232426", "#b3c3ce"],
  catppuccin: ["Catppuccin", "#181825", "#232338", "#f5c2e7"],
  solarized: ["Solarized", "#002b36", "#073642", "#51c5b8"],
  "high-contrast": ["High Contrast", "#000000", "#080808", "#ffe651"],
};
export type Theme = {
  name: string;
  title: string;
  dark: boolean;
  colors: Record<string, string>;
  raw_yaml?: string;
};
const defaults = {
  theme: "freelens",
  variant: "dark",
  accent: "",
  zoom: 100,
  editorFont: "monospace",
  editorSize: 14,
  minimap: false,
  tabSize: 2,
  wordWrap: true,
  lineNumbers: true,
  terminalFont: "monospace",
  terminalSize: 14,
  copyOnSelect: false,
  shell: "",
  logWrap: true,
  logTimestamps: true,
  logTail: 200,
  autoHide: false,
  persistentSearch: false,
  proxy: "",
  allowUntrustedCAs: false,
  catalogPath: "",
  assistant: true,
  assistantMode: "local" as "local" | "openai",
  assistantEndpoint: "",
  assistantModel: "",
  assistantAllowInsecureHttp: false,
  autoRefresh: true,
  showExtensionUI: true,
  hotbar: ["pods", "deployments", "services", "events", "nodes", "helm", "templates", "terminal"] as ViewId[],
  favorites: [] as ViewId[],
  recent: [] as string[],
  starred: [] as string[],
};
export type Preferences = typeof defaults;
const fields: Partial<Record<keyof Preferences, string>> = {
  variant: "themeVariant",
  accent: "accentColor",
  editorFont: "editor.fontFamily",
  editorSize: "editor.fontSize",
  lineNumbers: "editor.lineNumbers",
  wordWrap: "editor.wordWrap",
  tabSize: "editor.tabSize",
  minimap: "editor.minimap",
  terminalFont: "terminal.fontFamily",
  terminalSize: "terminal.fontSize",
  shell: "terminal.shell",
  copyOnSelect: "terminal.copyOnSelect",
  logWrap: "logViewer.wrapLines",
  logTimestamps: "logViewer.timestamps",
  logTail: "logViewer.tailLines",
  autoHide: "hotbarAutoHide",
  proxy: "httpsProxy",
  catalogPath: "marketplaceIndexUrl",
  assistantMode: "ai.mode",
  assistantEndpoint: "ai.endpoint",
  assistantModel: "ai.model",
  assistantAllowInsecureHttp: "ai.allowInsecureHttp",
};
function toWire(patch: Partial<Preferences>) {
  const wire: Record<string, unknown> = {};
  for (const k of Object.keys(patch) as (keyof Preferences)[]) {
    const [parent, child] = (fields[k] ?? k).split(".");
    if (child)
      Object.assign((wire[parent] ??= {}), {
        [child]: k === "wordWrap" ? (patch[k] ? "on" : "off") : patch[k],
      });
    else wire[parent] = k === "zoom" ? Number(patch[k]) / 100 : patch[k];
  }
  return wire;
}
export type Tool = {
  type: "terminal" | "logs" | "yaml" | "forwards" | "plan" | "helm";
  title: string;
  item?: ResourceSummary;
  containers?: string[];
  text?: string;
  draft?: string;
  plan?: ActionPlan;
  readonly?: boolean;
  nodeShell?: {
    context: string;
    uid: string;
    node: string;
    namespace: string;
    pod: string;
    container: string;
  };
};
// Monaco makes mixed line endings uniform, so ignore them when comparing.
const lines = (text = "") => text.replace(/\r\n?/g, "\n");
export const edited = (tool: Tool) => tool.draft !== undefined && lines(tool.draft) !== lines(tool.text);
let serial = 0;
let save = Promise.resolve();
class Workspace {
  prefs = { ...defaults };
  themes: Theme[] = [];
  error = "";
  namespaces: string[] = [];
  navOpen = false;
  palette = false;
  prefsSection = "App";
  notices = false;
  notifications: string[] = [];
  tabs: ViewId[] = ["overview"];
  split: ViewId | null = null;
  watch = "";
  refresh = 0;
  tools: (Tool & { id: number })[] = [];
  active = 0;
  closing = 0;
  dockHeight = 340;
  detailDock: "right" | "bottom" = "right";
  detailWidth = 560;
  detailHeight = 340;
  minimized = false;
  assistantItem: ResourceSummary | null = null;
  constructor() {
    makeAutoObservable(this, {}, { autoBind: true });
    try {
      const dock = localStorage.getItem("freelens.detailDock");
      if (dock === "right" || dock === "bottom") this.detailDock = dock;
      const width = Number(localStorage.getItem("freelens.detailWidth"));
      if (Number.isFinite(width) && width >= 340) this.detailWidth = Math.min(width, 1200);
      const height = Number(localStorage.getItem("freelens.detailHeight"));
      if (Number.isFinite(height) && height >= 180) this.detailHeight = Math.min(height, 1000);
    } catch {
      // ignore storage errors
    }
    const narrow = window.matchMedia("(max-width: 850px)");
    this.navOpen = !narrow.matches;
    narrow.addEventListener("change", (event) => {
      runInAction(() => {
        this.navOpen = !event.matches;
      });
    });
  }
  async init() {
    try {
      const data = await invoke<Record<string, unknown>>("preferences_get");
      runInAction(() => {
        const prefs = { ...defaults };
        for (const key of Object.keys(defaults) as (keyof Preferences)[]) {
          const [parent, child] = (fields[key] ?? key).split(".");
          const raw = child ? (data?.[parent] as Record<string, unknown>)?.[child] : data?.[parent];
          const value =
            key === "zoom" && typeof raw === "number"
              ? Math.round(raw * 100)
              : key === "wordWrap" && typeof raw === "string"
                ? raw !== "off"
                : raw;
          if (key === "hotbar" && Array.isArray(value) && !value.length && !data.hotbarConfigured) continue;
          if (Array.isArray(defaults[key])) {
            if (Array.isArray(value))
              Object.assign(prefs, {
                [key]: value.filter(
                  (x) =>
                    typeof x === "string" &&
                    (!["hotbar", "favorites"].includes(key) || routes.includes(x as ViewId)),
                ),
              });
          } else if (typeof defaults[key] === typeof value) Object.assign(prefs, { [key]: value });
        }
        this.prefs = prefs;
      });
    } catch (e) {
      this.report(e);
    }
    await this.loadThemes();
  }
  async loadThemes() {
    try {
      const themes = await invoke<Theme[]>("themes_list");
      runInAction(() => {
        this.themes = themes;
      });
    } catch (e) {
      this.report(e);
    }
  }
  report(e: unknown) {
    this.error = errorMessage(e);
    this.notify(this.error);
  }
  setPrefsSection(section: string) {
    this.prefsSection = section;
  }
  setDetailDock(dock: "right" | "bottom") {
    this.detailDock = dock;
    try {
      localStorage.setItem("freelens.detailDock", dock);
    } catch {
      // localStorage may be unavailable in restricted webviews.
    }
  }
  toggleDetailDock() {
    this.setDetailDock(this.detailDock === "right" ? "bottom" : "right");
  }
  setDetailSize(size: number, dock: "right" | "bottom" = this.detailDock) {
    if (dock === "right") {
      this.detailWidth = Math.max(340, Math.min(size, Math.max(340, window.innerWidth - 360)));
      try {
        localStorage.setItem("freelens.detailWidth", String(Math.round(this.detailWidth)));
      } catch {
        // ignore
      }
    } else {
      this.detailHeight = Math.max(180, Math.min(size, Math.max(180, window.innerHeight - 220)));
      try {
        localStorage.setItem("freelens.detailHeight", String(Math.round(this.detailHeight)));
      } catch {
        // ignore
      }
    }
  }

  set(patch: Partial<Preferences>) {
    Object.assign(this.prefs, patch);
    const preferences = toWire(toJS(patch));
    if (patch.hotbar) preferences.hotbarConfigured = true;
    save = save
      .then(async () => {
        await invoke("preferences_set", { preferences });
        runInAction(() => {
          this.error = "";
        });
      })
      .catch(this.report);
  }
  toggle(which: "hotbar" | "favorites", id: ViewId) {
    const values = this.prefs[which];
    this.set({ [which]: values.includes(id) ? values.filter((x) => x !== id) : [...values, id] });
  }
  get light() {
    return this.prefs.variant === "light";
  }
  get zoom() {
    return Math.max(0.75, Math.min(1.5, this.prefs.zoom / 100));
  }
  themeToggle() {
    this.set({ variant: this.light ? "dark" : "light" });
  }
  get tokens() {
    const p = this.prefs;
    const [, bg, panel, accent] = palette[p.theme] ?? palette.freelens;
    const custom =
      this.themes.find((t) => t.name === p.theme && !Object.hasOwn(palette, p.theme))?.colors ?? {};
    const valid = (color: string, otherwise: string) => (CSS.supports("color", color) ? color : otherwise);
    const a = valid(p.accent, valid(custom.accent, accent));
    return {
      "--base": valid(custom.background ?? custom.bg, bg),
      "--surface": valid(custom.panel ?? custom.surface, panel),
      "--hue": a,
      "--ink": valid(custom.foreground, "#edf1f8"),
    };
  }
  notify(text: string) {
    this.notifications = [text, ...this.notifications].slice(0, 50);
  }
  visit(id: ViewId) {
    if (!this.tabs.includes(id)) this.tabs.push(id);
    if (window.matchMedia("(max-width: 850px)").matches) this.navOpen = false;
    this.watch = "";
  }
  remember(context: string) {
    if (context && this.prefs.recent[0] !== context)
      this.set({ recent: [context, ...this.prefs.recent.filter((x) => x !== context)].slice(0, 6) });
  }
  open(tool: Tool) {
    this.tools.push({ ...tool, id: ++serial });
    this.active = serial;
    this.minimized = false;
  }
  requestClose(id: number) {
    const tool = this.tools.find((t) => t.id === id);
    if (tool && edited(tool)) this.closing = id;
    else this.close(id);
  }
  close(id: number) {
    this.closing = 0;
    this.tools = this.tools.filter((t) => t.id !== id);
    if (this.active === id) this.active = this.tools.at(-1)?.id ?? 0;
  }
  reset() {
    this.tools = [];
    this.active = 0;
    this.closing = 0;
    this.assistantItem = null;
    this.namespaces = [];
    this.split = null;
  }
}
export const desk = new Workspace();
