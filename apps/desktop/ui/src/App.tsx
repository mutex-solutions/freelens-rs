/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect } from "react";
import type { CSSProperties, ReactNode } from "react";
import { observer } from "mobx-react";
import { store } from "./store";
import { apiSetInterfaceZoom, isTauriRuntime } from "./api";
import { TopBar, TabStrip, StatusBar } from "./components/TopBar";
import { desk } from "./workspace";
import { Dock } from "./components/Dock";
import { Terminal, Forwards } from "./components/Sessions";
import { Assistant, Catalog, Templates } from "./components/Library";
import { PreferencesView } from "./components/Preferences";
import { Sidebar } from "./components/Sidebar";
import { OverviewView } from "./components/OverviewView";
import { ResourceView, SplitView } from "./components/ResourceView";
import { EventsView } from "./components/EventsView";
import { HelmView } from "./components/HelmView";
import { ApprovalsView } from "./components/ApprovalsView";
import { AuditView } from "./components/AuditView";
import { AllKindsView } from "./components/AllKindsView";
import { GitOpsView } from "./components/GitOpsView";
import { GatewayView } from "./components/GatewayView";
import { SecurityView } from "./components/SecurityView";
import { CostView } from "./components/CostView";
import { ExtensionsView } from "./components/ExtensionsView";
import { PluginsView } from "./components/PluginsView";
import { DetailPanel } from "./components/DetailPanel";
import { ChangeDialog } from "./components/ChangeDialog";
import { ToastRail, UpdateBusyDialog } from "./components/Update";
import { ErrorState } from "./components/StateViews";


function DetailResizer() {
  const dock =
    desk.detailDock === "bottom" || window.matchMedia("(max-width: 950px)").matches
      ? "bottom"
      : "right";
  return (
    <div
      className={`detail-resizer ${dock}`}
      role="separator"
      aria-orientation={dock === "right" ? "vertical" : "horizontal"}
      aria-label="Resize details panel"
      onPointerDown={(event) => {
        event.preventDefault();
        const startX = event.clientX;
        const startY = event.clientY;
        const startSize = dock === "right" ? desk.detailWidth : desk.detailHeight;
        const move = (moveEvent: PointerEvent) => {
          if (dock === "right")
            desk.setDetailSize(startSize - (moveEvent.clientX - startX), "right");
          else desk.setDetailSize(startSize - (moveEvent.clientY - startY), "bottom");
        };
        const up = () => {
          window.removeEventListener("pointermove", move);
          window.removeEventListener("pointerup", up);
          window.removeEventListener("pointercancel", up);
        };
        window.addEventListener("pointermove", move);
        window.addEventListener("pointerup", up);
        window.addEventListener("pointercancel", up);
      }}
    />
  );
}

export const App = observer(function App() {
  useEffect(() => {
    void store.init();
  }, []);

  const zoom = desk.zoom;
  useEffect(() => {
    if (!isTauriRuntime()) return;
    void apiSetInterfaceZoom(zoom).catch((err) => desk.report(err));
  }, [zoom]);
  useEffect(() => {
    const root = document.documentElement;
    for (const [key, value] of Object.entries(desk.tokens)) {
      root.style.setProperty(key, value);
    }
    root.style.colorScheme = desk.light ? "light" : "dark";
  }, [desk.tokens, desk.light]);

  const hasDetail = !store.authFailure && Boolean(
    store.detailLoading ||
    store.detailError ||
    store.detail ||
    store.selectedSummary ||
    store.selectedRelease ||
    store.selectedPlan ||
    store.selectedAudit,
  );

  let viewNode: ReactNode;
  switch (store.view) {
    case "catalog":
      viewNode = <Catalog />;
      break;
    case "preferences":
      viewNode = <PreferencesView />;
      break;
    case "templates":
      viewNode = <Templates />;
      break;
    case "assistant":
      viewNode = <Assistant />;
      break;
    case "terminal":
      viewNode = (
        <div className="page">
          <Terminal />
        </div>
      );
      break;
    case "forwards":
      viewNode = (
        <div className="page">
          <Forwards />
        </div>
      );
      break;
    case "overview":
      viewNode = <OverviewView />;
      break;
    case "events":
      viewNode = <EventsView />;
      break;
    case "helm":
      viewNode = <HelmView />;
      break;
    case "approvals":
      viewNode = <ApprovalsView />;
      break;
    case "audit":
      viewNode = <AuditView />;
      break;
    case "allkinds":
      viewNode = <AllKindsView />;
      break;
    case "gitops":
      viewNode = <GitOpsView />;
      break;
    case "gateway":
      viewNode = <GatewayView />;
      break;
    case "security":
      viewNode = <SecurityView />;
      break;
    case "cost":
      viewNode = <CostView />;
      break;
    case "extensions":
      viewNode = <ExtensionsView />;
      break;
    case "plugins":
      viewNode = <PluginsView />;
      break;
    default:
      viewNode = <ResourceView />;
  }

  if (store.authFailure) {
    viewNode = (
      <ErrorState
        message={store.authFailure.message}
        onRetry={() => {
          void store.retryContext();
        }}
      />
    );
  }

  return (
    <div
      className="app-shell"
      style={desk.tokens as CSSProperties}
      data-mode={desk.light ? "light" : "dark"}
      data-theme={desk.prefs.theme}
    >
      <TopBar />
      <div className="app-body" inert={desk.palette}>
        <Sidebar />
        <div className="workbench">
          <TabStrip />
          <main
            className={`main-area detail-${desk.detailDock}`}
            key={store.selectedContext}
            style={
              {
                "--detail-width": `${desk.detailWidth}px`,
                "--detail-height": `${desk.detailHeight}px`,
              } as CSSProperties
            }
          >
            <div className="main-views">
              <div className="content-pane" key={store.view}>
                {viewNode}
              </div>
              {desk.split && <SplitView />}
            </div>
            {hasDetail ? (
              <>
                <DetailResizer />
                <DetailPanel />
              </>
            ) : null}
          </main>
          <Dock />
        </div>
      </div>
      <StatusBar />
      {/* ChangeDialog renders the toast in the top layer while it is open. */}
      {store.actionDialog || store.approvalPlan ? <ChangeDialog /> : <ToastRail />}
      <UpdateBusyDialog />
    </div>
  );
});
