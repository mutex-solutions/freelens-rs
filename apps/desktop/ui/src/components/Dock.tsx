/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import { runInAction as act } from "mobx";
import { ChevronDown, ChevronUp, Plus, X } from "lucide-react";
import { desk as d, edited, type Tool } from "../workspace";
import { store as s } from "../store";
import { Editor, Manifest } from "./Editor";
import { Logs, Terminal, Forwards } from "./Sessions";
import { DiffView } from "./DiffView";
import { planExpired } from "../format";
const ToolBody = observer(function ToolBody({ tool: t }: { tool: Tool }) {
  if (t.type === "terminal") return <Terminal {...t} />;
  if (t.type === "logs" && t.item) return <Logs item={t.item} containers={t.containers} />;
  if (t.type === "yaml") return <Manifest tool={t} />;
  if (t.type === "helm") return <Editor value={t.text || ""} />;
  if (t.type === "forwards") return <Forwards item={t.item} />;
  const plan = s.plans.find((x) => x.plan_id === t.plan?.plan_id) ?? t.plan;
  return plan ? (
    <>
      <div className="tools">
        <strong>{plan.summary}</strong>
        {plan.context.context} · {plan.risk} risk · {plan.status}
        <button
          className="btn btn-primary"
          disabled={plan.status !== "pending" || planExpired(plan)}
          onClick={() => s.openApprovalModal(plan)}
        >
          Review plan
        </button>
      </div>
      <DiffView diff={plan.diff} />
    </>
  ) : null;
});
const showModal = (el: HTMLDialogElement | null) => {
  if (el && !el.open) el.showModal();
};
// window.confirm() always returns false in the macOS webview, so ask in the page.
const DiscardDialog = observer(function DiscardDialog() {
  const tool = d.tools.find((t) => t.id === d.closing);
  if (!tool) return null;
  return (
    <dialog
      ref={showModal}
      className="modal discard-modal"
      aria-labelledby="discard-title"
      aria-describedby="discard-text"
      onClose={() =>
        act(() => {
          d.closing = 0;
        })
      }
    >
      <div className="modal-header">
        <h2 id="discard-title">Discard draft?</h2>
      </div>
      <div className="modal-body" id="discard-text">
        Closing “{tool.title}” loses its unsaved changes.
      </div>
      <form method="dialog" className="modal-footer">
        <span className="flex-spacer" />
        <button className="btn" type="submit">
          Cancel
        </button>
        <button className="btn btn-danger" type="button" onClick={() => d.close(tool.id)}>
          Discard draft
        </button>
      </form>
    </dialog>
  );
});
export const Dock = observer(function Dock() {
  if (!d.tools.length) return null;
  return (
    <section className="dock" style={{ height: d.minimized ? 37 : d.dockHeight }}>
      <div
        className="grab"
        onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
        onPointerMove={(e) => {
          if (e.currentTarget.hasPointerCapture(e.pointerId))
            act(() => {
              d.minimized = false;
              const dockBottom = e.currentTarget.parentElement?.getBoundingClientRect().bottom ?? innerHeight;
              d.dockHeight = Math.max(180, dockBottom - e.clientY);
            });
        }}
      />
      <div className="tabstrip">
        <div className="navtabs">
          {d.tools.map((t) => (
            <div key={t.id} className={d.active === t.id ? "selected" : ""}>
              <button
                title={t.title}
                onClick={() =>
                  act(() => {
                    d.active = t.id;
                    d.minimized = false;
                  })
                }
              >
                <span>{t.title}</span>
              </button>
              <button
                title="Close tool"
                disabled={s.actionCreating && edited(t)}
                onClick={() => d.requestClose(t.id)}
              >
                <X />
              </button>
            </div>
          ))}
        </div>
        <button title="New terminal" onClick={() => d.open({ type: "terminal", title: "Terminal" })}>
          <Plus />
        </button>
        <button
          title="Minimize / expand dock"
          onClick={() =>
            act(() => {
              d.minimized = !d.minimized;
            })
          }
        >
          {d.minimized ? <ChevronUp /> : <ChevronDown />}
        </button>
      </div>
      {d.tools.map((t) => (
        <div key={t.id} className="toolpage" hidden={t.id !== d.active || d.minimized}>
          <ToolBody tool={t} />
        </div>
      ))}
      <DiscardDialog />
    </section>
  );
});
