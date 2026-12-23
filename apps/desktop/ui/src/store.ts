/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { makeAutoObservable, runInAction } from "mobx";
import { listen } from "@tauri-apps/api/event";
import { desk, edited } from "./workspace";
import { updateDisruptiveBlockReason } from "./update";
import * as api from "./api";
import { errorMessage } from "./api";
import type {
  ActionExecution,
  ActionPlan,
  AuditEvent,
  BridgeEvent,
  BridgeStatus,
  ClusterIdentity,
  ClusterOverviewResult,
  ContextInfo,
  CostEstimate,
  Diagnosis,
  EventsResult,
  GatewayStatus,
  GitOpsStatus,
  HelmReleasesResult,
  InstalledExtension,
  PlanApproval,
  PluginManifest,
  PluginRunResult,
  ResourceDetailResult,
  ResourceDescriptor,
  ResourceListResult,
  ResourceSummary,
  SecuritySummary,
} from "./api";
import { asRecord, helmField } from "./format";
import { DIAGNOSABLE_KINDS, descriptorQuery, isResourceView, type ViewId } from "./views";

export type ConnectionState = "idle" | "connecting" | "connected" | "error";

export type DetailTab =
  | "overview"
  | "pods"
  | "metrics"
  | "yaml"
  | "json"
  | "events"
  | "logs"
  | "diagnose";

export type ActionKind =
  | "delete"
  | "scale"
  | "restart"
  | "cordon"
  | "uncordon"
  | "drain"
  | "debug"
  | "exec"
  | "helm-install"
  | "helm-upgrade"
  | "helm-rollback"
  | "helm-uninstall";

export type HelmActionOperation = "install" | "upgrade" | "rollback" | "uninstall";

export interface ActionDialogState {
  kind: ActionKind;
  title: string;
  /** Plural resource query sent to the core (e.g. "deployments"); "helm" for Helm actions. */
  resourceKind: string;
  /** Display label for the resource kind (e.g. "Deployment"). */
  resourceLabel: string;
  targetName: string;
  namespace?: string | null;
  replicas?: number | null;
  podContainers?: string[];
  release?: Record<string, unknown> | null;
  defaultNamespace?: string | null;
  defaultRevision?: number | null;
}

export type ApprovalStage = "review" | "approving" | "executing" | "denying" | "done" | "error";

export interface ToastMessage {
  id: number;
  kind: "info" | "success" | "error";
  text: string;
}

export interface BrokerActivity {
  id: number;
  ts: string;
  extension: string;
  method: string;
  ok: boolean;
  duration_ms: number;
  error?: string;
}

function extractContainerNames(object: unknown): string[] {
  const spec = asRecord(asRecord(object).spec);
  const names: string[] = [];
  for (const key of ["containers", "initContainers"]) {
    const list = spec[key];
    if (Array.isArray(list)) {
      for (const entry of list) {
        const name = asRecord(entry).name;
        if (typeof name === "string" && name !== "" && !names.includes(name)) names.push(name);
      }
    }
  }
  return names;
}

function parseDesiredReplicas(ready: string | null | undefined): number | null {
  if (!ready) return null;
  const parts = ready.split("/");
  const desired = Number(parts[parts.length - 1]);
  return Number.isInteger(desired) && desired >= 0 ? desired : null;
}

function sameAuditEvent(a: AuditEvent, b: AuditEvent): boolean {
  return (
    a.ts === b.ts &&
    a.event === b.event &&
    (a.plan_id ?? "") === (b.plan_id ?? "") &&
    (a.approval_id ?? "") === (b.approval_id ?? "") &&
    (a.outcome ?? "") === (b.outcome ?? "")
  );
}

const CLUSTER_VIEW_IDS = new Set<ViewId>([
  "overview",
  "events",
  "helm",
  "allkinds",
  "gitops",
  "gateway",
  "security",
  "cost",
]);

function isClusterScopedView(view: ViewId): boolean {
  return isResourceView(view) || CLUSTER_VIEW_IDS.has(view);
}


function nodeDebugPlanTarget(
  plan: ActionPlan | null,
): { context: string; node: string; namespace: string; pod: string } | null {
  const request = plan?.request as { action?: string; manifest?: Record<string, unknown> } | undefined;
  if (!plan || request?.action !== "apply") return null;
  const manifest = request.manifest as
    | {
        metadata?: { name?: string; namespace?: string; labels?: Record<string, string> };
        spec?: { nodeName?: string };
      }
    | undefined;
  if (manifest?.metadata?.labels?.["freelens.dev/node-debug"] !== "true") return null;
  return {
    context: plan.context.context,
    node: manifest.spec?.nodeName ?? "",
    namespace: manifest.metadata.namespace ?? "default",
    pod: manifest.metadata.name ?? "",
  };
}

export class AppStore {
  // ---- connection / scope -------------------------------------------------
  contexts: ContextInfo[] = [];
  selectedContext = "";
  namespace = "";
  allNamespaces = true;
  connection: ConnectionState = "idle";
  identity: ClusterIdentity | null = null;

  // ---- app / updates -------------------------------------------------------
  appVersion = "";
  llmKeyConfigured: boolean | null = null;

  // ---- auth / connection failure -------------------------------------------
  authFailure: { context: string; message: string } | null = null;

  // ---- updates -------------------------------------------------------------
  updateState:
    | "idle"
    | "checking"
    | "available"
    | "downloading"
    | "verifying"
    | "downloaded"
    | "installing"
    | "installed"
    | "restarting"
    | "current"
    | "error" = "idle";
  updateInfo: api.UpdateInfo | null = null;
  updateError: string | null = null;
  updateProgress: {
    phase: "downloading" | "verifying" | "installing";
    downloaded: number;
    total: number | null;
    percent: number | null;
  } | null = null;
  updateCardDismissed = false;
  updateDismissedVersion: string | null = null;
  updateOfferChanged = false;
  updateCardRevealSeq = 0;
  updateRevealPending = false;
  updateReturnFocus: HTMLElement | null = null;
  updateAttemptSeq = 0;

  // ---- bridge daemon / background refresh ----------------------------------
  bridgeStatus: BridgeStatus | null = null;
  autoRefresh = false;
  lastBridgeEvent: BridgeEvent | null = null;
  bridgeEventCount = 0;

  // ---- navigation ----------------------------------------------------------
  view: ViewId = "overview";
  search = "";
  eventsWarningOnly = false;

  // ---- data ----------------------------------------------------------------
  overview: ClusterOverviewResult | null = null;
  overviewLoading = false;
  overviewError: string | null = null;

  resource: ResourceListResult | null = null;
  resourceLoading = false;
  resourceError: string | null = null;

  eventsResult: EventsResult | null = null;
  helmResult: HelmReleasesResult | null = null;

  resourceKinds: ResourceDescriptor[] = [];
  resourceKindsLoading = false;
  resourceKindsError: string | null = null;
  allKindsQuery = "";

  // ---- insights ------------------------------------------------------------
  gitopsStatus: GitOpsStatus | null = null;
  gitopsLoading = false;
  gitopsError: string | null = null;

  gatewayStatus: GatewayStatus | null = null;
  gatewayLoading = false;
  gatewayError: string | null = null;

  securitySummary: SecuritySummary | null = null;
  securityLoading = false;
  securityError: string | null = null;

  costEstimate: CostEstimate | null = null;
  costLoading = false;
  costError: string | null = null;
  costNamespace = "";
  costHours = "";
  costCpuPrice = "";
  costMemoryPrice = "";

  // ---- extensions ----------------------------------------------------------
  extensions: InstalledExtension[] = [];
  extensionsLoading = false;
  extensionsError: string | null = null;
  extensionInstallPath = "";
  extensionActionBusy: string | null = null;
  extensionUiName: string | null = null;
  extensionUiHtml: string | null = null;
  extensionUiLoading = false;
  extensionUiError: string | null = null;
  brokerLogs: BrokerActivity[] = [];

  // ---- plugins -------------------------------------------------------------
  plugins: PluginManifest[] = [];
  pluginsLoading = false;
  pluginsError: string | null = null;
  pluginRunning = false;
  pluginError: string | null = null;
  pluginResult: PluginRunResult | null = null;
  pluginResultName: string | null = null;

  plans: ActionPlan[] = [];
  plansLoading = false;
  plansError: string | null = null;

  audit: AuditEvent[] = [];
  auditLoading = false;
  auditError: string | null = null;

  // ---- detail panel --------------------------------------------------------
  selectedSummary: ResourceSummary | null = null;
  selectedKindQuery: string | null = null;
  selectedRelease: Record<string, unknown> | null = null;
  selectedPlan: ActionPlan | null = null;
  selectedAudit: AuditEvent | null = null;

  detail: ResourceDetailResult | null = null;
  detailLoading = false;
  detailError: string | null = null;
  detailRefreshing = false;
  detailTab: DetailTab = "yaml";

  // ---- diagnosis -----------------------------------------------------------
  diagnosis: Diagnosis | null = null;
  diagnoseLoading = false;
  diagnoseError: string | null = null;

  nodeShellPending: string | null = null;
  nodeShellCleanupPending = 0;
  podNodeFilter = "";

  // ---- approval modal ------------------------------------------------------
  approvalPlan: ActionPlan | null = null;
  approvalStage: ApprovalStage = "review";
  approvalError: string | null = null;
  approvalExecution: ActionExecution | null = null;
  approvalResultPlan: ActionPlan | null = null;

  // ---- action (plan creation) dialog ---------------------------------------
  actionDialog: ActionDialogState | null = null;
  actionCreating = false;
  actionError: string | null = null;

  // ---- toast ---------------------------------------------------------------
  toast: ToastMessage | null = null;

  // ---- non-observable internals --------------------------------------------
  approvalReturnFocus: HTMLElement | null = null;
  refreshSeq = 0;
  detailSeq = 0;
  diagSeq = 0;
  toastSeq = 0;
  toastTimer: ReturnType<typeof setTimeout> | null = null;
  initStarted = false;
  autoRefreshTimer: ReturnType<typeof setInterval> | null = null;
  autoRefreshBusy = false;
  bridgeListenStarted = false;
  brokerSeq = 0;
  extensionUiSeq = 0;

  constructor() {
    makeAutoObservable(
      this,
      {
        approvalReturnFocus: false,
        refreshSeq: false,
        detailSeq: false,
        diagSeq: false,
        toastSeq: false,
        toastTimer: false,
        initStarted: false,
        autoRefreshTimer: false,
        autoRefreshBusy: false,
        bridgeListenStarted: false,
        brokerSeq: false,
        extensionUiSeq: false,
        updateReturnFocus: false,
        updateAttemptSeq: false,
      } as never,
      { autoBind: true },
    );
  }

  // ---- computed ------------------------------------------------------------

  get pendingPlanCount(): number {
    return this.plans.filter((p) => p.status === "pending").length;
  }

  get isPod(): boolean {
    return (this.detail?.descriptor.kind ?? this.selectedSummary?.kind) === "Pod";
  }

  get canDiagnose(): boolean {
    const kind = this.detail?.descriptor.kind ?? this.selectedSummary?.kind ?? "";
    return DIAGNOSABLE_KINDS.has(kind);
  }

  get detailContainers(): string[] {
    return extractContainerNames(this.detail?.object);
  }

  get connectionLabel(): string {
    switch (this.connection) {
      case "connected":
        return this.identity ? `Connected · ${this.identity.context}` : "Connected";
      case "connecting":
        return "Connecting…";
      case "error":
        return "Disconnected";
      default:
        return "Idle";
    }
  }

  get bridgeLabel(): string {
    if (this.bridgeStatus?.running) {
      return this.bridgeStatus.external ? "External" : "Listening";
    }
    return "Offline";
  }

  // ---- lifecycle -----------------------------------------------------------

  async init(): Promise<void> {
    if (this.initStarted) return;
    this.initStarted = true;
    await desk.init();
    void this.refreshLlmKeyStatus(
      desk.prefs.assistantEndpoint || null,
      desk.prefs.assistantAllowInsecureHttp,
    );
    void api
      .apiAppVersion()
      .then((version) =>
        runInAction(() => {
          this.appVersion = version;
        }),
      )
      .catch(() => undefined);
    this.setAutoRefresh(desk.prefs.autoRefresh);
    void this.initBridgeEvents();
    void this.refreshBridgeStatus();
    void this.loadPlans();
    void this.loadAudit();
    void this.checkForUpdates(true);
    runInAction(() => {
      this.connection = "connecting";
      this.overviewError = null;
    });
    try {
      await this.refreshContexts(false);
    } catch (err) {
      runInAction(() => {
        this.connection = "error";
        this.overviewError = errorMessage(err);
        this.setView("catalog");
      });
      return;
    }
    if (!this.selectedContext) {
      if (this.contexts.length > 0) {
        runInAction(() => {
          this.connection = "idle";
          this.overviewError = null;
        });
        this.setView("catalog");
        return;
      }
      runInAction(() => {
        this.connection = "error";
        this.overviewError = "No kubeconfig contexts found. Check KUBECONFIG or ~/.kube/config.";
      });
      this.setView("catalog");
      return;
    }
    desk.remember(this.selectedContext);
    await this.refreshCurrentView();
  }

  // ---- bridge daemon / background refresh ---------------------------------

  async refreshBridgeStatus(): Promise<void> {
    try {
      const status = await api.apiBridgeStatus();
      runInAction(() => {
        this.bridgeStatus = status;
      });
    } catch {
      runInAction(() => {
        this.bridgeStatus = null;
      });
    }
  }

  async initBridgeEvents(): Promise<void> {
    if (this.bridgeListenStarted || !api.isTauriRuntime()) return;
    this.bridgeListenStarted = true;
    try {
      await listen<BridgeEvent>("bridge-event", (event) => {
        this.handleBridgeEvent(event.payload);
      });
    } catch {
      runInAction(() => {
        this.bridgeListenStarted = false;
      });
    }
  }

  handleBridgeEvent(event: BridgeEvent): void {
    this.lastBridgeEvent = event;
    this.bridgeEventCount += 1;
    if (event.kind === "client.connected" || event.kind === "client.disconnected") return;
    desk.notify(`Bridge · ${event.kind}`);
    void this.loadPlans(true);
    void this.loadAudit(true);
    // Never probe bridge_status from here: the health request itself opens a bridge
    // connection, which broadcasts client.connected and re-enters this handler.
    // Status is refreshed by init, the periodic auto-refresh tick, and explicit refresh().
  }

  setAutoRefresh(value: boolean): void {
    if (this.autoRefresh === value) return;
    this.autoRefresh = value;
    if (this.autoRefreshTimer) {
      clearInterval(this.autoRefreshTimer);
      this.autoRefreshTimer = null;
    }
    if (value) {
      this.autoRefreshTimer = setInterval(() => {
        void this.autoRefreshTick();
      }, 5000);
    }
  }

  currentViewFailed(): boolean {
    if (this.authFailure) return true;
    if (this.view === "overview") return Boolean(this.overviewError);
    if (this.view === "events" || this.view === "helm") return Boolean(this.resourceError);
    if (this.view === "allkinds") return Boolean(this.resourceKindsError || this.resourceError);
    if (this.view === "gitops") return Boolean(this.gitopsError);
    if (this.view === "gateway") return Boolean(this.gatewayError);
    if (this.view === "security") return Boolean(this.securityError);
    if (this.view === "cost") return Boolean(this.costError);
    return isResourceView(this.view) && Boolean(this.resourceError);
  }

  async autoRefreshTick(): Promise<void> {
    if (!this.autoRefresh || this.autoRefreshBusy) return;
    this.autoRefreshBusy = true;
    try {
      const pending: Promise<unknown>[] = [];
      if (
        desk.watch !== "Watching" &&
        !this.resourceLoading &&
        !this.overviewLoading &&
        !this.currentViewFailed()
      )
        pending.push(this.refreshCurrentView({ silent: true }));
      if (this.view !== "approvals") pending.push(this.loadPlans(true));
      if (this.view !== "audit") pending.push(this.loadAudit(true));
      pending.push(this.refreshBridgeStatus());
      await Promise.all(pending);
    } finally {
      this.autoRefreshBusy = false;
    }
  }

  async refreshContexts(preserveSelection: boolean): Promise<void> {
    const contexts = await api.apiListContexts();
    runInAction(() => {
      this.contexts = contexts;
      const stillValid = preserveSelection && contexts.some((c) => c.name === this.selectedContext);
      if (!stillValid) {
        // Never auto-connect attached managed kubeconfigs; only default
        // kubeconfig contexts participate in boot/fallback selection.
        const selectable = contexts.filter((c) => !c.managed);
        const current = selectable.find((c) => c.current) ?? selectable[0];
        if (preserveSelection && this.selectedContext !== current?.name) {
          desk.reset();
          this.clearSelection();
          this.identity = null;
          this.actionDialog = null;
          if (this.view !== "catalog") this.setView("catalog");
        }
        this.selectedContext = current?.name ?? "";
        this.namespace = current?.namespace ?? "";
        if (!preserveSelection) this.allNamespaces = true;
      }
    });
  }

  contextShortId(name: string): string {
    const match = /^fl-managed-([0-9a-f]{12})-/.exec(name);
    return match ? match[1].slice(0, 6) : "";
  }

  contextLabel(name: string): string {
    const context = this.contexts.find((c) => c.name === name);
    const base = context?.display_name?.trim() || name;
    if (!context?.managed) return base;
    const short = this.contextShortId(name);
    return short ? `${base} [${short}]` : base;
  }

  contextOptionLabel(name: string): string {
    const context = this.contexts.find((c) => c.name === name);
    const base = context?.display_name?.trim() || name;
    if (!context?.managed) return base;
    const short = this.contextShortId(name);
    return `${base} · ${context.source || "attached"}${short ? ` [${short}]` : ""}`;
  }

  async removeManagedKubeconfig(id: string, removedAliases: string[]): Promise<boolean> {
    let aliases = removedAliases;
    let refreshFailed = false;
    try {
      const result = await api.apiKubeconfigRemove(id);
      if (result.contexts?.length) aliases = result.contexts;
    } catch (err) {
      this.showToast(errorMessage(err), "error");
      return false;
    }
    try {
      await api.apiClearClusterSessions();
    } catch {
      // Host may be older; continue cleanup.
    }
    try {
      const forwards = await api.invoke<Array<{ id: string; context?: string | null }>>(
        "port_forward_list",
      );
      for (const forward of forwards) {
        if (forward.context && aliases.includes(forward.context)) {
          await api.invoke("port_forward_stop", { id: forward.id }).catch(() => undefined);
        }
      }
    } catch {
      // Forward cleanup is best-effort.
    }
    const removedActive = aliases.includes(this.selectedContext);
    const removedApproval = Boolean(
      this.approvalPlan && aliases.includes(this.approvalPlan.context.context),
    );
    const removedPlan = Boolean(
      this.selectedPlan && aliases.includes(this.selectedPlan.context.context),
    );
    runInAction(() => {
      const nextPrefs: Partial<typeof desk.prefs> = {};
      const starred = desk.prefs.starred.filter((name) => !aliases.includes(name));
      if (starred.length !== desk.prefs.starred.length) nextPrefs.starred = starred;
      const recent = desk.prefs.recent.filter((name) => !aliases.includes(name));
      if (recent.length !== desk.prefs.recent.length) nextPrefs.recent = recent;
      if (Object.keys(nextPrefs).length > 0) desk.set(nextPrefs);
      this.contexts = this.contexts.filter((c) => !aliases.includes(c.name));
      if (removedActive) {
        desk.reset();
        this.clearSelection();
        this.identity = null;
        this.actionDialog = null;
        this.selectedContext = "";
        this.namespace = "";
      }
      if (removedApproval) this.forceResetApproval();
      if (removedPlan) this.selectedPlan = null;
    });
    try {
      await this.refreshContexts(true);
    } catch {
      refreshFailed = true;
    }
    runInAction(() => {
      this.contexts = this.contexts.filter((c) => !aliases.includes(c.name));
      if (aliases.includes(this.selectedContext)) {
        desk.reset();
        this.clearSelection();
        this.identity = null;
        this.actionDialog = null;
        this.selectedContext = "";
        this.namespace = "";
      }
      if (this.contexts.length === 0) {
        this.selectedContext = "";
        this.namespace = "";
        this.identity = null;
        this.overview = null;
        this.connection = "idle";
        this.overviewError =
          "No kubeconfig contexts found. Check KUBECONFIG or ~/.kube/config.";
      } else if (refreshFailed) {
        this.showToast("Removed attached kubeconfig, but could not refresh contexts.", "error");
      }
    });
    if (!this.selectedContext) {
      if (this.view !== "catalog") this.setView("catalog");
    } else if (!removedActive) {
      void this.refreshCurrentView();
    }
    return true;
  }

  async refresh(): Promise<void> {
    desk.refresh++;
    runInAction(() => {
      this.authFailure = null;
    });
    try {
      await api.apiClearClusterSessions();
    } catch {
      // Browser demo and older hosts may not have the command.
    }
    try {
      await this.refreshContexts(true);
    } catch (err) {
      const message = errorMessage(err);
      runInAction(() => {
        if (this.view === "overview") this.overviewError = message;
        if (!this.identity) this.connection = "error";
        this.showToast(message, "error");
      });
    }
    await this.refreshCurrentView();
    if (this.selectedSummary) await this.refreshDetail();
    void this.loadPlans();
    void this.refreshBridgeStatus();
  }

  recordAuthFailure(err: unknown, context: string | null): boolean {
    if (!api.isAuthError(err)) return false;
    runInAction(() => {
      this.authFailure = {
        context: context ?? this.selectedContext,
        message: errorMessage(err),
      };
    });
    return true;
  }

  markWatchAuthFailure(message: string): void {
    runInAction(() => {
      this.authFailure = { context: this.selectedContext, message };
      this.resourceError = message;
      this.resource = null;
      this.resourceLoading = false;
      this.connection = "error";
    });
  }

  async retryContext(): Promise<void> {
    runInAction(() => {
      this.authFailure = null;
      this.overviewError = null;
      this.resourceError = null;
      this.resourceKindsError = null;
      this.gitopsError = null;
      this.gatewayError = null;
      this.securityError = null;
      this.costError = null;
      this.connection = "connecting";
    });
    try {
      await api.apiClearClusterSessions();
    } catch {
      // Browser demo and older hosts may not have the command.
    }
    await this.refreshCurrentView();
  }

  async refreshCurrentView(options: { silent?: boolean } = {}): Promise<void> {
    const silent = options.silent ?? false;
    const seq = ++this.refreshSeq;
    const view = this.view;
    const context = this.selectedContext || null;
    if (!silent) {
      runInAction(() => {
        this.authFailure = null;
      });
    }

    if (view === "overview") {
      if (!silent) {
        this.overviewLoading = true;
        this.overviewError = null;
        this.overview = null;
      }
      if (!this.identity) this.connection = "connecting";
      try {
        const overview = await api.apiClusterOverview(context, null);
        if (seq !== this.refreshSeq) return;
        runInAction(() => {
          this.overview = overview;
          this.identity = overview.identity;
          this.contexts = overview.contexts;
          this.connection = "connected";
          this.overviewLoading = false;
          this.overviewError = null;
        });
      } catch (err) {
        if (seq !== this.refreshSeq) return;
        const auth = this.recordAuthFailure(err, context);
        const message = errorMessage(err);
        runInAction(() => {
          this.overviewLoading = false;
          if (auth || !silent || !this.overview) this.overviewError = message;
          if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
        });
      }
      return;
    }

    if (view === "approvals") {
      await this.loadPlans(silent);
      return;
    }

    if (view === "audit") {
      await this.loadAudit(silent);
      return;
    }

    if (view === "allkinds") {
      await this.loadAllKinds(silent);
      return;
    }

    if (view === "gitops") {
      await this.loadGitops(silent);
      return;
    }

    if (view === "gateway") {
      await this.loadGateway(silent);
      return;
    }

    if (view === "security") {
      await this.loadSecurity(silent);
      return;
    }

    if (view === "cost") {
      await this.loadCost(silent);
      return;
    }

    if (view === "extensions") {
      await this.loadExtensions(silent);
      return;
    }

    if (view === "plugins") {
      await this.loadPlugins(silent);
      return;
    }

    if (view === "helm") {
      if (!silent) {
        this.resourceLoading = true;
        this.resourceError = null;
        this.helmResult = null;
      }
      if (!this.identity) this.connection = "connecting";
      try {
        const result = await api.apiListHelmReleases(context, this.namespace || null, this.allNamespaces);
        if (seq !== this.refreshSeq) return;
        runInAction(() => {
          this.helmResult = result;
          this.identity = result.context;
          this.connection = "connected";
          this.resourceLoading = false;
          this.resourceError = null;
        });
      } catch (err) {
        if (seq !== this.refreshSeq) return;
        const auth = this.recordAuthFailure(err, context);
        const message = errorMessage(err);
        runInAction(() => {
          if (auth || !silent || !this.helmResult) this.resourceError = message;
          this.resourceLoading = false;
          if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
        });
      }
      return;
    }

    if (view === "events") {
      if (!silent) {
        this.resourceLoading = true;
        this.resourceError = null;
        this.eventsResult = null;
      }
      if (!this.identity) this.connection = "connecting";
      try {
        const result = await api.apiListEvents(
          context,
          this.namespace || null,
          this.allNamespaces,
          this.eventsWarningOnly,
        );
        if (seq !== this.refreshSeq) return;
        runInAction(() => {
          this.eventsResult = result;
          this.identity = result.context;
          this.connection = "connected";
          this.resourceLoading = false;
          this.resourceError = null;
        });
      } catch (err) {
        if (seq !== this.refreshSeq) return;
        const auth = this.recordAuthFailure(err, context);
        const message = errorMessage(err);
        runInAction(() => {
          if (auth || !silent || !this.eventsResult) this.resourceError = message;
          this.resourceLoading = false;
          if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
        });
      }
      return;
    }

    // Generic resource kind view (pods, deployments, nodes, ...).
    if (!isResourceView(view)) return;
    const kind = view;
    if (!silent) {
      this.resourceLoading = true;
      this.resourceError = null;
      this.resource = null;
      this.eventsResult = null;
      this.helmResult = null;
    }
    if (!this.identity) this.connection = "connecting";
    try {
      const result = await api.apiListResources(
        context,
        kind,
        this.namespace || null,
        this.allNamespaces,
        this.podFieldSelector(kind),
      );
      if (seq !== this.refreshSeq) return;
      runInAction(() => {
        this.resource = result;
        this.identity = result.context;
        this.connection = "connected";
        this.resourceLoading = false;
        this.resourceError = null;
      });
    } catch (err) {
      if (seq !== this.refreshSeq) return;
      const auth = this.recordAuthFailure(err, context);
      const message = errorMessage(err);
      runInAction(() => {
        if (auth || !silent || !this.resource) this.resourceError = message;
        this.resourceLoading = false;
        if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
      });
    }
  }

  async loadPlans(silent = false): Promise<void> {
    if (!silent) {
      this.plansLoading = true;
      this.plansError = null;
    }
    try {
      const plans = await api.apiListPlans();
      runInAction(() => {
        this.plans = plans;
        this.plansLoading = false;
        this.plansError = null;
        if (this.selectedPlan) {
          const id = this.selectedPlan.plan_id;
          this.selectedPlan = plans.find((p) => p.plan_id === id) ?? this.selectedPlan;
        }
      });
    } catch (err) {
      runInAction(() => {
        if (!silent || this.plans.length === 0) this.plansError = errorMessage(err);
        this.plansLoading = false;
      });
    }
  }

  async loadAudit(silent = false): Promise<void> {
    if (!silent) {
      this.auditLoading = true;
      this.auditError = null;
    }
    try {
      const audit = await api.apiAuditTail(300);
      runInAction(() => {
        this.audit = audit;
        this.auditLoading = false;
        this.auditError = null;
        if (this.selectedAudit) {
          const current = this.selectedAudit;
          this.selectedAudit = audit.find((e) => sameAuditEvent(e, current)) ?? null;
        }
      });
    } catch (err) {
      runInAction(() => {
        if (!silent || this.audit.length === 0) this.auditError = errorMessage(err);
        this.auditLoading = false;
      });
    }
  }

  // ---- all kinds / CRDs ----------------------------------------------------

  setAllKindsQuery(query: string): void {
    if (this.allKindsQuery === query) return;
    this.allKindsQuery = query;
    this.clearSelection();
    void this.refreshCurrentView();
  }

  async loadAllKinds(silent = false): Promise<void> {
    const seq = this.refreshSeq;
    const context = this.selectedContext || null;
    if (!silent) {
      this.resourceKindsLoading = true;
      this.resourceKindsError = null;
    }
    if (!this.identity) this.connection = "connecting";
    try {
      const kinds = await api.apiListResourceKinds(context);
      if (seq !== this.refreshSeq) return;
      const listable = kinds.filter((kind) => kind.verbs.includes("list"));
      const matches = kinds.some((kind) => descriptorQuery(kind) === this.allKindsQuery);
      let query = this.allKindsQuery;
      if (!matches) {
        const preferred = listable.find((kind) => kind.group !== "") ?? listable[0] ?? kinds[0] ?? null;
        query = preferred ? descriptorQuery(preferred) : "";
      }
      runInAction(() => {
        this.resourceKinds = kinds;
        this.resourceKindsLoading = false;
        this.resourceKindsError = null;
        this.allKindsQuery = query;
        if (!query) {
          this.resource = null;
          this.resourceLoading = false;
          this.resourceError = null;
        } else if (!silent) {
          this.resourceLoading = true;
          this.resourceError = null;
          this.resource = null;
        }
      });
      if (!query) return;
      try {
        const result = await api.apiListResources(
          context,
          query,
          this.namespace || null,
          this.allNamespaces,
          this.podFieldSelector(query),
        );
        if (seq !== this.refreshSeq) return;
        runInAction(() => {
          this.resource = result;
          this.identity = result.context;
          this.connection = "connected";
          this.resourceLoading = false;
          this.resourceError = null;
        });
      } catch (err) {
        if (seq !== this.refreshSeq) return;
        const auth = this.recordAuthFailure(err, context);
        const message = errorMessage(err);
        runInAction(() => {
          if (auth || !silent || !this.resource) this.resourceError = message;
          this.resourceLoading = false;
          if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
        });
      }
    } catch (err) {
      if (seq !== this.refreshSeq) return;
      const auth = this.recordAuthFailure(err, context);
      const message = errorMessage(err);
      runInAction(() => {
        this.resourceKindsLoading = false;
        if (auth || !silent || this.resourceKinds.length === 0) {
          this.resourceKindsError = message;
        }
        if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
      });
    }
  }

  // ---- Insights ----------------------------------------------------

  async loadGitops(silent = false): Promise<void> {
    const seq = this.refreshSeq;
    if (!silent) {
      this.gitopsLoading = true;
      this.gitopsError = null;
      this.gitopsStatus = null;
    }
    if (!this.identity) this.connection = "connecting";
    try {
      const status = await api.apiGitopsStatus(this.selectedContext || null);
      if (seq !== this.refreshSeq) return;
      runInAction(() => {
        this.gitopsStatus = status;
        this.gitopsLoading = false;
        this.gitopsError = null;
        this.connection = "connected";
      });
    } catch (err) {
      if (seq !== this.refreshSeq) return;
      const auth = this.recordAuthFailure(err, this.selectedContext || null);
      const message = errorMessage(err);
      runInAction(() => {
        this.gitopsLoading = false;
        if (auth || !silent || !this.gitopsStatus) this.gitopsError = message;
        if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
      });
    }
  }

  async loadGateway(silent = false): Promise<void> {
    const seq = this.refreshSeq;
    if (!silent) {
      this.gatewayLoading = true;
      this.gatewayError = null;
      this.gatewayStatus = null;
    }
    if (!this.identity) this.connection = "connecting";
    try {
      const status = await api.apiGatewayStatus(this.selectedContext || null);
      if (seq !== this.refreshSeq) return;
      runInAction(() => {
        this.gatewayStatus = status;
        this.gatewayLoading = false;
        this.gatewayError = null;
        this.connection = "connected";
      });
    } catch (err) {
      if (seq !== this.refreshSeq) return;
      const auth = this.recordAuthFailure(err, this.selectedContext || null);
      const message = errorMessage(err);
      runInAction(() => {
        this.gatewayLoading = false;
        if (auth || !silent || !this.gatewayStatus) this.gatewayError = message;
        if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
      });
    }
  }

  async loadSecurity(silent = false): Promise<void> {
    const seq = this.refreshSeq;
    if (!silent) {
      this.securityLoading = true;
      this.securityError = null;
      this.securitySummary = null;
    }
    if (!this.identity) this.connection = "connecting";
    try {
      const summary = await api.apiSecuritySummary(this.selectedContext || null);
      if (seq !== this.refreshSeq) return;
      runInAction(() => {
        this.securitySummary = summary;
        this.securityLoading = false;
        this.securityError = null;
        this.connection = "connected";
      });
    } catch (err) {
      if (seq !== this.refreshSeq) return;
      const auth = this.recordAuthFailure(err, this.selectedContext || null);
      const message = errorMessage(err);
      runInAction(() => {
        this.securityLoading = false;
        if (auth || !silent || !this.securitySummary) this.securityError = message;
        if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
      });
    }
  }

  setCostInput(field: "namespace" | "hours" | "cpuPrice" | "memoryPrice", value: string): void {
    switch (field) {
      case "namespace":
        this.costNamespace = value;
        break;
      case "hours":
        this.costHours = value;
        break;
      case "cpuPrice":
        this.costCpuPrice = value;
        break;
      case "memoryPrice":
        this.costMemoryPrice = value;
        break;
    }
  }

  async loadCost(silent = false): Promise<void> {
    const seq = this.refreshSeq;
    if (!silent) {
      this.costLoading = true;
      this.costError = null;
    }
    const parseNumber = (raw: string, positive: boolean): { value: number | null; ok: boolean } => {
      const trimmed = raw.trim();
      if (trimmed === "") return { value: null, ok: true };
      const value = Number(trimmed);
      if (!Number.isFinite(value) || (positive ? value <= 0 : value < 0)) {
        return { value: null, ok: false };
      }
      return { value, ok: true };
    };
    const hours = parseNumber(this.costHours, true);
    const cpu = parseNumber(this.costCpuPrice, false);
    const memory = parseNumber(this.costMemoryPrice, false);
    if (!hours.ok || !cpu.ok || !memory.ok) {
      this.costLoading = false;
      this.costError = !hours.ok
        ? "Hours must be a positive number."
        : !cpu.ok
          ? "CPU price must be a non-negative number."
          : "Memory price must be a non-negative number.";
      return;
    }
    if (!this.identity) this.connection = "connecting";
    try {
      const estimate = await api.apiCostEstimate(
        this.selectedContext || null,
        this.costNamespace.trim() || null,
        hours.value,
        cpu.value,
        memory.value,
      );
      if (seq !== this.refreshSeq) return;
      runInAction(() => {
        this.costEstimate = estimate;
        this.costLoading = false;
        this.costError = null;
        this.connection = "connected";
      });
    } catch (err) {
      if (seq !== this.refreshSeq) return;
      const auth = this.recordAuthFailure(err, this.selectedContext || null);
      const message = errorMessage(err);
      runInAction(() => {
        this.costLoading = false;
        if (auth || !silent || !this.costEstimate) this.costError = message;
        if (auth || this.identity?.context !== this.selectedContext) this.connection = "error";
      });
    }
  }

  // ---- extensions ----------------------------------------------------------

  async loadExtensions(silent = false): Promise<void> {
    if (!silent) {
      this.extensionsLoading = true;
      this.extensionsError = null;
    }
    try {
      const list = await api.apiExtensionList();
      runInAction(() => {
        this.extensions = list;
        this.extensionsLoading = false;
        this.extensionsError = null;
        if (this.extensionUiName) {
          const active = list.find((ext) => ext.name === this.extensionUiName);
          if (!active || !active.enabled) {
            this.extensionUiSeq += 1;
            this.extensionUiName = null;
            this.extensionUiHtml = null;
            this.extensionUiError = null;
            this.extensionUiLoading = false;
          }
        }
      });
    } catch (err) {
      runInAction(() => {
        this.extensionsLoading = false;
        if (!silent || this.extensions.length === 0) {
          this.extensionsError = errorMessage(err);
        }
      });
    }
  }

  setExtensionInstallPath(value: string): void {
    this.extensionInstallPath = value;
  }

  async installExtension(): Promise<void> {
    const path = this.extensionInstallPath.trim();
    if (!path || this.extensionActionBusy) return;
    this.extensionActionBusy = "install";
    this.extensionsError = null;
    try {
      const installed = await api.apiExtensionInstall(path);
      runInAction(() => {
        this.extensionInstallPath = "";
        this.showToast(`Installed extension ${installed.name} ${installed.version}`, "success");
      });
      await this.loadExtensions();
    } catch (err) {
      runInAction(() => {
        const message = errorMessage(err);
        this.extensionsError = message;
        this.showToast(message, "error");
      });
    } finally {
      runInAction(() => {
        this.extensionActionBusy = null;
      });
    }
  }

  async setExtensionEnabled(name: string, enabled: boolean): Promise<void> {
    if (this.extensionActionBusy) return;
    this.extensionActionBusy = name;
    this.extensionsError = null;
    try {
      const updated = await api.apiExtensionSetEnabled(name, enabled);
      runInAction(() => {
        this.extensions = this.extensions.map((ext) => (ext.name === name ? updated : ext));
        if (!enabled && this.extensionUiName === name) {
          this.extensionUiSeq += 1;
          this.extensionUiName = null;
          this.extensionUiHtml = null;
          this.extensionUiError = null;
          this.extensionUiLoading = false;
        }
        this.showToast(`Extension ${name} ${enabled ? "enabled" : "disabled"}`, "success");
      });
    } catch (err) {
      runInAction(() => {
        const message = errorMessage(err);
        this.extensionsError = message;
        this.showToast(message, "error");
      });
    } finally {
      runInAction(() => {
        this.extensionActionBusy = null;
      });
    }
  }

  async removeExtension(name: string): Promise<void> {
    if (this.extensionActionBusy) return;
    this.extensionActionBusy = name;
    this.extensionsError = null;
    try {
      await api.apiExtensionRemove(name);
      runInAction(() => {
        this.extensions = this.extensions.filter((ext) => ext.name !== name);
        if (this.extensionUiName === name) {
          this.extensionUiSeq += 1;
          this.extensionUiName = null;
          this.extensionUiHtml = null;
          this.extensionUiError = null;
          this.extensionUiLoading = false;
        }
        this.showToast(`Removed extension ${name}`, "info");
      });
    } catch (err) {
      runInAction(() => {
        const message = errorMessage(err);
        this.extensionsError = message;
        this.showToast(message, "error");
      });
    } finally {
      runInAction(() => {
        this.extensionActionBusy = null;
      });
    }
  }

  async openExtensionUi(name: string): Promise<void> {
    if (this.extensionUiLoading) return;
    const seq = ++this.extensionUiSeq;
    this.extensionUiName = name;
    this.extensionUiHtml = null;
    this.extensionUiError = null;
    this.extensionUiLoading = true;
    try {
      const html = await api.apiExtensionReadUi(name);
      if (seq !== this.extensionUiSeq) return;
      runInAction(() => {
        this.extensionUiHtml = html;
        this.extensionUiLoading = false;
      });
    } catch (err) {
      if (seq !== this.extensionUiSeq) return;
      runInAction(() => {
        this.extensionUiError = errorMessage(err);
        this.extensionUiLoading = false;
        this.extensionUiHtml = null;
      });
    }
  }

  closeExtensionUi(): void {
    this.extensionUiSeq += 1;
    this.extensionUiName = null;
    this.extensionUiHtml = null;
    this.extensionUiError = null;
    this.extensionUiLoading = false;
  }

  recordBrokerActivity(entry: Omit<BrokerActivity, "id" | "ts">): void {
    this.brokerSeq += 1;
    const full: BrokerActivity = {
      id: this.brokerSeq,
      ts: new Date().toISOString(),
      ...entry,
    };
    this.brokerLogs = [full, ...this.brokerLogs].slice(0, 100);
  }

  // ---- plugins -------------------------------------------------------------

  async loadPlugins(silent = false): Promise<void> {
    if (!silent) {
      this.pluginsLoading = true;
      this.pluginsError = null;
    }
    try {
      const plugins = await api.apiPluginList();
      runInAction(() => {
        this.plugins = plugins;
        this.pluginsLoading = false;
        this.pluginsError = null;
      });
    } catch (err) {
      runInAction(() => {
        this.pluginsLoading = false;
        if (!silent || this.plugins.length === 0) this.pluginsError = errorMessage(err);
      });
    }
  }

  async runPlugin(name: string, args: Record<string, string>, confirm: boolean): Promise<void> {
    if (this.pluginRunning) return;
    this.pluginRunning = true;
    this.pluginError = null;
    this.pluginResult = null;
    this.pluginResultName = name;
    try {
      const result = await api.apiPluginRun(name, args, confirm);
      runInAction(() => {
        this.pluginResult = result;
        this.pluginRunning = false;
      });
    } catch (err) {
      runInAction(() => {
        this.pluginError = errorMessage(err);
        this.pluginRunning = false;
      });
    }
  }

  clearPluginResult(): void {
    this.pluginResult = null;
    this.pluginError = null;
    this.pluginResultName = null;
  }

  // ---- navigation / scope --------------------------------------------------

  setView(view: ViewId): void {
    if (this.view === view) return;
    this.view = view;
    desk.visit(view);
    if (!desk.prefs.persistentSearch) this.search = "";
    this.resourceLoading = false;
    this.overviewLoading = false;
    this.resource = null;
    this.clearSelection();
    this.actionDialog = null;
    this.actionError = null;
    void this.refreshCurrentView();
  }

  setSearch(value: string): void {
    this.search = value;
  }

  selectContext(name: string): void {
    if (name === this.selectedContext) return;
    desk.reset();
    desk.remember(name);
    this.actionDialog = null;
    this.resourceKinds = [];
    const ctx = this.contexts.find((c) => c.name === name);
    this.selectedContext = name;
    this.namespace = ctx?.namespace ?? "";
    this.identity = null;
    this.connection = "connecting";
    this.podNodeFilter = "";
    this.authFailure = null;
    this.overviewError = null;
    this.resourceError = null;
    this.resourceKindsError = null;
    this.gitopsError = null;
    this.gatewayError = null;
    this.securityError = null;
    this.costError = null;
    this.overview = null;
    this.resource = null;
    this.eventsResult = null;
    this.helmResult = null;
    this.gitopsStatus = null;
    this.gatewayStatus = null;
    this.securitySummary = null;
    this.costEstimate = null;
    this.clearSelection();
    this.forceResetApproval();
    if (isClusterScopedView(this.view)) {
      void this.refreshCurrentView();
    } else {
      this.setView("overview");
    }
  }

  openContext(name: string): void {
    if (this.approvalPlan || this.actionDialog) {
      this.showToast("Finish or cancel the current dialog before switching contexts.", "error");
      return;
    }
    if (name !== this.selectedContext) {
      if (desk.tools.length > 0) {
        const shells = desk.tools.filter((tool) => tool.type === "terminal").length;
        const drafts = desk.tools.filter((tool) => tool.type === "yaml" || tool.type === "helm").length;
        const detailed = [
          shells ? `${shells} shell${shells > 1 ? "s" : ""}` : "",
          drafts ? `${drafts} draft${drafts > 1 ? "s" : ""}` : "",
        ].filter(Boolean);
        const lost = detailed.length
          ? `Closes ${detailed.join(" and ")}.`
          : `Closes ${desk.tools.length} open dock tool${desk.tools.length > 1 ? "s" : ""}.`;
        if (
          !window.confirm(
            `Switch from ${this.selectedContext || "current context"} to ${name}? ${lost} Running port forwards keep running.`,
          )
        )
          return;
      }
      this.selectContext(name);
      return;
    }
    if (!isClusterScopedView(this.view)) this.setView("overview");
  }

  podFieldSelector(kind: string | null = null): string | null {
    const effective = kind ?? this.view;
    if ((effective === "pods" || effective === "Pod") && this.podNodeFilter) {
      return `spec.nodeName=${this.podNodeFilter}`;
    }
    return null;
  }

  setPodNodeFilter(node: string): void {
    if (this.podNodeFilter === node) return;
    this.podNodeFilter = node;
    this.clearSelection();
    if (this.view === "pods" || (this.view === "allkinds" && this.allKindsQuery === "pods")) {
      void this.refreshCurrentView();
    }
  }

  showPodsForNode(node: string): void {
    this.podNodeFilter = node;
    this.namespace = "";
    this.allNamespaces = true;
    this.clearSelection();
    if (this.view === "pods") void this.refreshCurrentView();
    else this.setView("pods");
  }

  filterNamespace(namespace: string | null): void {
    const next = namespace ?? "";
    const all = namespace === null;
    if (this.namespace === next && this.allNamespaces === all) return;
    this.namespace = next;
    this.allNamespaces = all;
    this.clearSelection();
    void this.refreshCurrentView();
  }

  applyNamespace(namespace: string): void {
    const next = namespace.trim();
    if (next === this.namespace) return;
    this.namespace = next;
    this.clearSelection();
    void this.refreshCurrentView();
  }

  setAllNamespaces(value: boolean): void {
    if (this.allNamespaces === value) return;
    this.allNamespaces = value;
    this.clearSelection();
    void this.refreshCurrentView();
  }

  setEventsWarningOnly(value: boolean): void {
    if (this.eventsWarningOnly === value) return;
    this.eventsWarningOnly = value;
    this.clearSelection();
    void this.refreshCurrentView();
  }

  // ---- selection / detail --------------------------------------------------

  clearSelection(): void {
    this.detailSeq += 1;
    this.diagSeq += 1;
    this.selectedSummary = null;
    this.selectedKindQuery = null;
    this.selectedRelease = null;
    this.selectedPlan = null;
    this.selectedAudit = null;
    this.detail = null;
    this.detailLoading = false;
    this.detailError = null;
    this.detailRefreshing = false;
    this.detailTab = "overview";
    this.diagnosis = null;
    this.diagnoseLoading = false;
    this.diagnoseError = null;
  }

  async openSummary(item: ResourceSummary, kindQuery: string): Promise<void> {
    this.clearSelection();
    const seq = ++this.detailSeq;
    this.selectedSummary = item;
    this.selectedKindQuery = kindQuery;
    this.selectedRelease = null;
    this.selectedPlan = null;
    this.selectedAudit = null;
    this.detail = null;
    this.detailLoading = true;
    this.detailError = null;
    this.detailTab = "overview";
    this.diagnosis = null;
    this.diagnoseLoading = false;
    this.diagnoseError = null;
    if (item.kind === "Secret") {
      this.detail = {
        summary: item,
        descriptor: {
          kind: "Secret",
          plural: "secrets",
          namespaced: true,
          group: "",
          api_version: item.api_version,
          version: "v1",
          verbs: [],
          short_names: [],
        },
        context: this.identity!,
        object: {},
        yaml: "",
        events: [],
      };
      this.detailLoading = false;
      return;
    }
    try {
      const detail = await api.apiGetResource(
        this.selectedContext || null,
        kindQuery,
        item.name,
        item.namespace ?? null,
      );
      if (seq !== this.detailSeq) return;
      runInAction(() => {
        this.detail = detail;
        this.detailLoading = false;
      });
    } catch (err) {
      if (seq !== this.detailSeq) return;
      runInAction(() => {
        this.detailError = errorMessage(err);
        this.detailLoading = false;
      });
    }
  }

  async refreshDetail(): Promise<void> {
    const selected = this.selectedSummary;
    const kindQuery = this.selectedKindQuery;
    if (!selected || !kindQuery || selected.kind === "Secret") return;
    const seq = this.detailSeq;
    this.detailRefreshing = true;
    try {
      const detail = await api.apiGetResource(
        this.selectedContext || null,
        kindQuery,
        selected.name,
        selected.namespace ?? null,
      );
      if (seq !== this.detailSeq) return;
      runInAction(() => {
        if (
          this.selectedSummary?.name === selected.name &&
          (this.selectedSummary?.namespace ?? null) === (selected.namespace ?? null)
        ) {
          this.detail = detail;
          this.detailError = null;
        }
      });
    } catch {
      if (seq !== this.detailSeq) return;
      runInAction(() => {
        // Most likely the object was deleted (or is no longer readable).
        if (this.selectedSummary?.name === selected.name) this.clearSelection();
      });
    } finally {
      runInAction(() => {
        if (seq === this.detailSeq) this.detailRefreshing = false;
      });
    }
  }

  selectRelease(release: Record<string, unknown>): void {
    this.clearSelection();
    this.selectedRelease = release;
  }

  selectPlan(plan: ActionPlan): void {
    const same = this.selectedPlan?.plan_id === plan.plan_id;
    if (same) return;
    this.clearSelection();
    this.selectedPlan = plan;
  }

  selectAudit(event: AuditEvent): void {
    this.clearSelection();
    this.selectedAudit = event;
  }

  setDetailTab(tab: DetailTab): void {
    if (this.detailTab === tab) return;
    this.detailTab = tab;
    if (tab === "diagnose" && this.canDiagnose && !this.diagnosis && !this.diagnoseLoading) {
      void this.runDiagnose();
    }
  }

  // ---- logs / diagnose -----------------------------------------------------

  async runDiagnose(): Promise<void> {
    const detail = this.detail;
    if (!detail) return;
    const seq = ++this.diagSeq;
    this.diagnoseLoading = true;
    this.diagnoseError = null;
    try {
      const diagnosis = await api.apiDiagnoseWorkload(
        this.selectedContext || null,
        detail.descriptor.plural,
        detail.summary.name,
        detail.summary.namespace ?? null,
      );
      if (seq !== this.diagSeq) return;
      runInAction(() => {
        this.diagnosis = diagnosis;
        this.diagnoseLoading = false;
      });
    } catch (err) {
      if (seq !== this.diagSeq) return;
      runInAction(() => {
        this.diagnoseError = errorMessage(err);
        this.diagnoseLoading = false;
      });
    }
  }

  // ---- action dialogs ------------------------------------------------------

  openActionDialog(state: ActionDialogState): void {
    this.actionDialog = state;
    this.actionError = null;
    this.actionCreating = false;
  }

  closeActionDialog(): void {
    if (this.actionCreating) return;
    this.actionDialog = null;
    this.actionError = null;
  }

  requestDelete(item: ResourceSummary, kindQuery: string, kindLabel: string): void {
    this.openActionDialog({
      kind: "delete",
      title: `Delete ${kindLabel}`,
      resourceKind: kindQuery,
      resourceLabel: kindLabel,
      targetName: item.name,
      namespace: item.namespace ?? null,
    });
  }

  requestScale(item: ResourceSummary, kindQuery: string, kindLabel: string): void {
    this.openActionDialog({
      kind: "scale",
      title: `Scale ${kindLabel}`,
      resourceKind: kindQuery,
      resourceLabel: kindLabel,
      targetName: item.name,
      namespace: item.namespace ?? null,
      replicas: parseDesiredReplicas(item.ready),
    });
  }

  requestRestart(item: ResourceSummary, kindQuery: string, kindLabel: string): void {
    this.openActionDialog({
      kind: "restart",
      title: `Restart ${kindLabel}`,
      resourceKind: kindQuery,
      resourceLabel: kindLabel,
      targetName: item.name,
      namespace: item.namespace ?? null,
    });
  }

  requestCordon(item: ResourceSummary, currentlyUnschedulable: boolean): void {
    this.openActionDialog({
      kind: currentlyUnschedulable ? "uncordon" : "cordon",
      title: currentlyUnschedulable ? "Uncordon node" : "Cordon node",
      resourceKind: "nodes",
      resourceLabel: "Node",
      targetName: item.name,
      namespace: null,
    });
  }

  requestDrain(item: ResourceSummary): void {
    this.openActionDialog({
      kind: "drain",
      title: "Drain node",
      resourceKind: "nodes",
      resourceLabel: "Node",
      targetName: item.name,
      namespace: null,
    });
  }

  requestDebug(item: ResourceSummary, containers: string[]): void {
    this.openActionDialog({
      kind: "debug",
      title: "Debug pod",
      resourceKind: "pods",
      resourceLabel: "Pod",
      targetName: item.name,
      namespace: item.namespace ?? null,
      podContainers: containers,
    });
  }

  requestExec(item: ResourceSummary, containers: string[]): void {
    this.openActionDialog({
      kind: "exec",
      title: "Run command in pod",
      resourceKind: "pods",
      resourceLabel: "Pod",
      targetName: item.name,
      namespace: item.namespace ?? null,
      podContainers: containers,
    });
  }

  requestHelm(operation: HelmActionOperation, release?: Record<string, unknown> | null): void {
    const rel = release ?? null;
    const releaseName = rel ? helmField(rel, ["name"]) : "";
    const ns =
      (rel ? helmField(rel, ["namespace"]) : "") || this.namespace || this.identity?.namespace || "default";
    const revRaw = rel ? rel["revision"] : undefined;
    const revision =
      typeof revRaw === "number"
        ? revRaw
        : typeof revRaw === "string"
          ? Number.parseInt(revRaw, 10)
          : Number.NaN;
    const titles: Record<HelmActionOperation, string> = {
      install: "Install Helm release",
      upgrade: "Upgrade Helm release",
      rollback: "Rollback Helm release",
      uninstall: "Uninstall Helm release",
    };
    this.openActionDialog({
      kind: `helm-${operation}` as ActionKind,
      title: titles[operation],
      resourceKind: "helm",
      resourceLabel: "HelmRelease",
      targetName: releaseName,
      namespace: ns,
      release: rel,
      defaultNamespace: ns,
      defaultRevision: Number.isFinite(revision) ? revision : null,
    });
  }

  async submitAction(request: Record<string, unknown>): Promise<void> {
    if (this.actionCreating) return;
    this.actionCreating = true;
    this.actionError = null;
    try {
      const plan = await api.apiPlanChange(this.selectedContext || null, request);
      runInAction(() => {
        this.actionCreating = false;
        this.actionDialog = null;
        this.approvalPlan = plan;
        this.approvalStage = "review";
        this.approvalError = null;
        this.approvalExecution = null;
        this.approvalResultPlan = null;
      });
      void this.loadPlans();
    } catch (err) {
      runInAction(() => {
        this.actionCreating = false;
        this.actionError = errorMessage(err);
      });
    }
  }

  async submitApplyYaml(yaml: string): Promise<void> {
    if (this.actionCreating) return;
    // A focused submit button loses focus as soon as planning disables it.
    const opener = document.activeElement;
    this.actionCreating = true;
    this.actionError = null;
    try {
      const plan = await api.apiPlanApplyYaml(this.selectedContext || null, yaml);
      runInAction(() => {
        this.actionCreating = false;
        this.actionDialog = null;
        this.openApprovalModal(plan, opener instanceof HTMLElement ? opener : null);
      });
      void this.loadPlans();
    } catch (err) {
      runInAction(() => {
        this.actionCreating = false;
        this.actionError = errorMessage(err);
      });
    }
  }

  beginNodeShellCleanup(): void {
    this.nodeShellCleanupPending += 1;
  }

  endNodeShellCleanup(): void {
    this.nodeShellCleanupPending = Math.max(0, this.nodeShellCleanupPending - 1);
  }

  async cleanupNodeDebugPod(
    context: string,
    namespace: string,
    pod: string,
    uid: string,
    node: string,
  ): Promise<void> {
    this.beginNodeShellCleanup();
    try {
      await api.apiNodeDebugCleanup(context, namespace, pod, uid, node);
    } catch (err) {
      this.showToast(`Node debug Pod cleanup failed: ${errorMessage(err)}`, "error");
    } finally {
      runInAction(() => {
        this.endNodeShellCleanup();
      });
    }
  }

  async openNodeHostShell(
    context: string,
    namespace: string,
    pod: string,
    uid: string,
    node: string,
  ): Promise<void> {
    if (this.nodeShellPending) return;
    this.nodeShellPending = `${context}|${namespace}|${pod}`;
    try {
      await api.apiNodeDebugReady(context, namespace, pod, uid, node);
      desk.open({
        type: "terminal",
        title: `Node shell · ${node}`,
        nodeShell: { context, uid, node, namespace, pod, container: "debug" },
      });
      this.forceResetApproval();
      this.showToast(`Node debug pod ${namespace}/${pod} is ready. Closing the shell deletes it.`, "info");
    } catch (err) {
      let cleanupFailure = "";
      try {
        await api.apiNodeDebugCleanup(context, namespace, pod, uid, node);
      } catch (cleanupErr) {
        cleanupFailure = ` · cleanup failed: ${errorMessage(cleanupErr)}`;
      }
      this.showToast(`Node shell not ready: ${errorMessage(err)}${cleanupFailure}`, "error");
      this.forceResetApproval();
    } finally {
      this.nodeShellPending = null;
    }
  }

  // ---- approval modal ------------------------------------------------------

  openApprovalModal(plan: ActionPlan, returnFocus: HTMLElement | null = null): void {
    this.approvalReturnFocus = returnFocus;
    this.approvalPlan = plan;
    this.approvalStage = "review";
    this.approvalError = null;
    this.approvalExecution = null;
    this.approvalResultPlan = null;
  }

  closeApprovalModal(): void {
    if (
      this.approvalStage === "approving" ||
      this.approvalStage === "executing" ||
      this.approvalStage === "denying" ||
      this.nodeShellPending
    ) {
      return;
    }
    const target =
      this.approvalStage === "done" ? nodeDebugPlanTarget(this.approvalPlan) : null;
    const uid = this.executedNodeDebugUid();
    this.forceResetApproval();
    if (target && uid) {
      void this.cleanupNodeDebugPod(
        target.context,
        target.namespace,
        target.pod,
        uid,
        target.node,
      );
    }
  }

  executedNodeDebugUid(): string | null {
    const result = this.approvalExecution?.result as
      | { updated?: { metadata?: { uid?: string } } }
      | undefined;
    return typeof result?.updated?.metadata?.uid === "string"
      ? result.updated.metadata.uid
      : null;
  }

  forceResetApproval(): void {
    this.approvalReturnFocus = null;
    this.approvalPlan = null;
    this.approvalStage = "review";
    this.approvalError = null;
    this.approvalExecution = null;
    this.approvalResultPlan = null;
  }

  async approvePending(): Promise<void> {
    if (!this.approvalPlan) return;
    if (
      this.approvalStage === "approving" ||
      this.approvalStage === "executing" ||
      this.approvalStage === "denying"
    ) {
      return;
    }
    const planId = this.approvalPlan.plan_id;
    this.approvalStage = "approving";
    this.approvalError = null;
    this.approvalExecution = null;

    let approval: PlanApproval;
    try {
      approval = await api.apiApprovePlan(planId);
    } catch (err) {
      runInAction(() => {
        this.approvalStage = "error";
        this.approvalError = errorMessage(err);
      });
      await this.refreshAfterMutation(planId);
      return;
    }

    runInAction(() => {
      this.approvalStage = "executing";
    });
    try {
      const execution = await api.apiExecutePlan(planId, approval.approval_id);
      runInAction(() => {
        this.approvalExecution = execution;
        this.approvalStage = "done";
        this.showToast(`Executed: ${this.approvalPlan?.summary ?? planId}`, "success");
      });
    } catch (err) {
      runInAction(() => {
        this.approvalStage = "error";
        this.approvalError = errorMessage(err);
      });
    }
    await this.refreshAfterMutation(planId);
  }

  async denyPending(reason: string): Promise<void> {
    if (!this.approvalPlan) return;
    if (
      this.approvalStage === "approving" ||
      this.approvalStage === "executing" ||
      this.approvalStage === "denying"
    ) {
      return;
    }
    const planId = this.approvalPlan.plan_id;
    this.approvalStage = "denying";
    this.approvalError = null;
    try {
      await api.apiDenyPlan(planId, reason.trim() || null);
      runInAction(() => {
        this.showToast(`Denied plan ${planId}`, "info");
      });
      await this.refreshAfterMutation(planId);
      runInAction(() => {
        this.forceResetApproval();
      });
    } catch (err) {
      runInAction(() => {
        this.approvalStage = "error";
        this.approvalError = errorMessage(err);
      });
      await this.refreshAfterMutation(planId);
    }
  }

  async refreshAfterMutation(planId: string): Promise<void> {
    try {
      const plans = await api.apiListPlans();
      runInAction(() => {
        this.plans = plans;
        this.plansError = null;
        const updated = plans.find((p) => p.plan_id === planId) ?? null;
        if (updated) {
          this.approvalResultPlan = updated;
          if (this.selectedPlan?.plan_id === planId) this.selectedPlan = updated;
        }
      });
    } catch (err) {
      runInAction(() => {
        this.plansError = errorMessage(err);
      });
    }
    try {
      const audit = await api.apiAuditTail(300);
      runInAction(() => {
        this.audit = audit;
        this.auditError = null;
        if (this.selectedAudit) {
          const current = this.selectedAudit;
          this.selectedAudit = audit.find((e) => sameAuditEvent(e, current)) ?? this.selectedAudit;
        }
      });
    } catch {
      // Audit reload is best-effort here; the Audit view has its own retry.
    }
    if (this.view !== "approvals" && this.view !== "audit") {
      await this.refreshCurrentView();
      if (this.selectedSummary) await this.refreshDetail();
    }
  }

  // ---- updates -------------------------------------------------------------

  async refreshLlmKeyStatus(
    endpoint: string | null,
    allowInsecureHttp: boolean = desk.prefs.assistantAllowInsecureHttp,
  ): Promise<void> {
    try {
      const result = await api.apiAssistantLlmKeyStatus(endpoint, allowInsecureHttp);
      runInAction(() => {
        this.llmKeyConfigured = result.configured;
      });
    } catch {
      runInAction(() => {
        this.llmKeyConfigured = false;
      });
    }
  }

  async setLlmKey(
    key: string | null,
    endpoint: string | null,
    allowInsecureHttp: boolean = desk.prefs.assistantAllowInsecureHttp,
  ): Promise<void> {
    const result = await api.apiAssistantSetLlmKey(key, endpoint, allowInsecureHttp);
    runInAction(() => {
      this.llmKeyConfigured = result.configured;
    });
  }

  get updateCardVisible(): boolean {
    if (!this.updateInfo?.version || this.updateCardDismissed) return false;
    return [
      "available",
      "downloading",
      "verifying",
      "downloaded",
      "installing",
      "installed",
      "restarting",
    ].includes(this.updateState);
  }

  get updateExitBusy(): boolean {
    return this.updateState === "installing" && Boolean(this.updateInfo?.install_restarts_app);
  }

  get updateChipLabel(): string {
    const version = this.updateInfo?.version;
    if (!version) return "";
    switch (this.updateState) {
      case "downloading":
        return this.updateProgress?.percent != null
          ? `Update ${this.updateProgress.percent}%`
          : "Downloading update…";
      case "verifying":
        return "Verifying update…";
      case "downloaded":
        return "Ready to install";
      case "installing":
        return "Installing update…";
      case "installed":
        return "Restart to update";
      case "restarting":
        return "Restarting…";
      default:
        return `Update v${version}`;
    }
  }

  updateDisruptiveBlock(action: "install" | "restart"): string | null {
    return updateDisruptiveBlockReason(action, {
      hasOpenDialog: Boolean(
        this.actionDialog || this.approvalPlan || this.actionCreating || desk.closing,
      ),
      editedYamlDrafts: desk.tools.filter((tool) => tool.type === "yaml" && edited(tool)).length,
      nodeShells:
        desk.tools.filter((tool) => Boolean(tool.nodeShell)).length +
        (this.nodeShellPending ? 1 : 0) +
        this.nodeShellCleanupPending,
    });
  }

  revealUpdateCard(): void {
    this.updateReturnFocus =
      typeof document !== "undefined" && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
    this.updateCardDismissed = false;
    this.updateRevealPending = true;
    this.updateCardRevealSeq += 1;
  }

  consumeUpdateRevealFocus(): boolean {
    if (!this.updateRevealPending) return false;
    this.updateRevealPending = false;
    return true;
  }

  dismissUpdateCard(): void {
    this.updateCardDismissed = true;
    this.updateDismissedVersion = this.updateInfo?.version ?? null;
  }

  async checkForUpdates(silent = false): Promise<void> {
    if (
      [
        "checking",
        "downloading",
        "verifying",
        "downloaded",
        "installing",
        "installed",
        "restarting",
      ].includes(this.updateState)
    ) {
      return;
    }
    const previousState = this.updateState;
    const previousInfo = this.updateInfo;
    const previousError = this.updateError;
    runInAction(() => {
      this.updateState = "checking";
      this.updateError = null;
    });
    try {
      const info = await api.apiUpdateCheck();
      runInAction(() => {
        this.updateInfo = info;
        if (info.current_version) this.appVersion = info.current_version;
        this.updateProgress = null;
        this.updateOfferChanged = false;
        this.updateError = null;
        if (info.available && info.version) {
          this.updateState = "available";
          if (!silent || this.updateDismissedVersion !== info.version) {
            // A fresh explicit check or a newly offered version resurfaces
            // the update card; a silent startup check respects Later.
            this.updateCardDismissed = false;
          }
          desk.notify(`Update ${info.version} is available`);
        } else {
          this.updateState = "current";
          this.updateDismissedVersion = null;
          this.updateCardDismissed = false;
        }
      });
      if (!info.available && !silent) {
        this.showToast("Freelens Rust is up to date.", "success");
      }
    } catch (err) {
      const message = errorMessage(err);
      runInAction(() => {
        this.updateProgress = null;
        if (silent) {
          // Offline startup checks stay quiet and restore the previous state.
          this.updateState = previousState === "checking" ? "idle" : previousState;
          this.updateInfo = previousInfo;
          this.updateError = previousError;
        } else {
          this.updateError = message;
          if (previousInfo?.available && previousState === "available") {
            this.updateState = "available";
            this.updateCardDismissed = false;
          } else {
            this.updateState = "error";
          }
        }
      });
      if (!silent) this.showToast(`Update check failed: ${message}`, "error");
    }
  }

  async installUpdate(): Promise<void> {
    if (
      ["checking", "downloading", "verifying", "installing", "restarting", "installed"].includes(
        this.updateState,
      )
    ) {
      return;
    }
    const version = this.updateInfo?.version?.trim() ?? "";
    if (!version) return;
    if (this.updateState === "downloaded") {
      await this.installStagedUpdate(version);
      return;
    }
    if (this.updateState !== "available" && this.updateState !== "error") return;
    if (this.updateOfferChanged) {
      await this.checkForUpdates();
      return;
    }
    this.updateAttemptSeq += 1;
    const attempt = this.updateAttemptSeq;
    runInAction(() => {
      this.updateState = "downloading";
      this.updateError = null;
      this.updateOfferChanged = false;
      this.updateCardDismissed = false;
      this.updateProgress = { phase: "downloading", downloaded: 0, total: null, percent: null };
    });
    let unsubscribe: (() => void) | undefined;
    try {
      unsubscribe = await api.subscribe<api.UpdateProgressPayload>("update-progress", (payload) => {
        if (attempt !== this.updateAttemptSeq) return;
        if (this.updateState !== "downloading" && this.updateState !== "verifying") return;
        runInAction(() => {
          const phase = payload.phase === "verifying" ? "verifying" : "downloading";
          const downloaded =
            typeof payload.downloaded === "number" && Number.isFinite(payload.downloaded)
              ? Math.max(0, payload.downloaded)
              : 0;
          const total =
            typeof payload.total === "number" && Number.isFinite(payload.total) && payload.total > 0
              ? payload.total
              : null;
          const percent =
            typeof payload.percent === "number" && Number.isFinite(payload.percent)
              ? Math.max(0, Math.min(100, Math.round(payload.percent)))
              : total
                ? Math.round((Math.min(downloaded, total) / total) * 100)
                : null;
          this.updateProgress = { phase, downloaded, total, percent };
          if (phase === "verifying" && this.updateState === "downloading") {
            this.updateState = "verifying";
          }
        });
      });
    } catch {
      unsubscribe = undefined;
    }
    try {
      const result = await api.apiUpdateDownload(version);
      unsubscribe?.();
      unsubscribe = undefined;
      if (attempt !== this.updateAttemptSeq) return;
      if (!result.downloaded) {
        this.updateAttemptSeq += 1;
        runInAction(() => {
          this.updateState = "current";
          this.updateProgress = null;
          this.updateError = null;
          this.updateOfferChanged = false;
          this.updateCardDismissed = false;
          this.updateDismissedVersion = null;
          if (this.updateInfo) {
            this.updateInfo = {
              ...this.updateInfo,
              available: false,
              version: null,
              date: null,
              body: null,
            };
          }
        });
        this.showToast("Freelens Rust is up to date.", "info");
        return;
      }
      runInAction(() => {
        this.updateProgress = null;
        this.updateError = null;
        this.updateCardDismissed = false;
      });
      if (this.updateInfo?.install_restarts_app) {
        runInAction(() => {
          this.updateState = "downloaded";
        });
        desk.notify(`Update ${version} downloaded and verified; ready to install`);
        return;
      }
      await this.installStagedUpdate(version);
    } catch (err) {
      unsubscribe?.();
      unsubscribe = undefined;
      if (attempt !== this.updateAttemptSeq) return;
      const message = errorMessage(err);
      const offerChanged = message.includes("available update changed from");
      runInAction(() => {
        this.updateProgress = null;
        this.updateError = message;
        this.updateState = "available";
        this.updateOfferChanged = offerChanged;
        this.updateCardDismissed = false;
      });
      desk.notify(`Update download failed: ${message}`);
    }
  }

  async installStagedUpdate(version: string): Promise<void> {
    if (this.updateState === "installing" || this.updateState === "restarting") return;
    const restartsApp = Boolean(this.updateInfo?.install_restarts_app);
    if (restartsApp && this.updateDisruptiveBlock("install")) {
      this.updateCardDismissed = false;
      return;
    }
    this.updateAttemptSeq += 1;
    runInAction(() => {
      this.updateState = "installing";
      this.updateError = null;
      this.updateCardDismissed = false;
      this.updateProgress = { phase: "installing", downloaded: 0, total: null, percent: null };
    });
    try {
      const result = await api.apiUpdateInstall(version);
      runInAction(() => {
        this.updateProgress = null;
        this.updateError = null;
        this.updateState = result.installed ? "installed" : "current";
        this.updateCardDismissed = false;
        if (result.installed) {
          desk.notify(`Update ${version} installed; restart Freelens to finish`);
        }
      });
    } catch (err) {
      const message = errorMessage(err);
      runInAction(() => {
        this.updateProgress = null;
        this.updateError = message;
        this.updateState = "downloaded";
        this.updateCardDismissed = false;
      });
      desk.notify(`Update install failed: ${message}`);
    }
  }

  async restartForUpdate(): Promise<void> {
    if (this.updateState !== "installed") return;
    if (this.updateDisruptiveBlock("restart")) {
      this.updateCardDismissed = false;
      return;
    }
    runInAction(() => {
      this.updateState = "restarting";
      this.updateError = null;
      this.updateCardDismissed = false;
    });
    try {
      await api.apiUpdateRestart();
    } catch (err) {
      const message = errorMessage(err);
      runInAction(() => {
        this.updateState = "installed";
        this.updateError = message;
        this.updateCardDismissed = false;
      });
      desk.notify(`Restart failed: ${message}`);
    }
  }

  // ---- toast ---------------------------------------------------------------

  showToast(text: string, kind: ToastMessage["kind"] = "info"): void {
    desk.notify(text);
    this.toastSeq += 1;
    this.toast = { id: this.toastSeq, kind, text };
    if (this.toastTimer) clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => {
      runInAction(() => {
        this.toast = null;
      });
    }, 4500);
  }

  dismissToast(): void {
    if (this.toastTimer) clearTimeout(this.toastTimer);
    this.toastTimer = null;
    this.toast = null;
  }
}

export const store = new AppStore();
