import { useState } from "react";
import { observer } from "mobx-react";
import type { ActionPlan } from "../api";
import { store } from "../store";
import {
  formatTimestamp,
  planAction,
  planExpired,
  planStatusTone,
  planTargets,
  riskTone,
  shortId,
} from "../format";
import { Badge } from "./Badge";
import { DiffView } from "./DiffView";

const RISK_COPY: Record<string, string> = {
  low: "Low risk: read-mostly or easily reversible change.",
  medium: "Medium risk: changes workload behavior and may restart or replace pods.",
  high: "High risk: disruptive change; expect pod restarts or topology/configuration changes.",
  destructive: "Destructive: removes resources or workloads. This cannot be undone by Freelens.",
};


type NodeDebugInfo = { node: string; namespace: string; pod: string; image?: string; ttl?: number };

function nodeDebugInfo(plan: ActionPlan): NodeDebugInfo | null {
  const request = plan.request as { action?: string; manifest?: Record<string, unknown> };
  if (request?.action !== "apply") return null;
  const manifest = request.manifest as
    | {
        metadata?: { name?: string; namespace?: string; labels?: Record<string, string> };
        spec?: { nodeName?: string; activeDeadlineSeconds?: number; containers?: { image?: string }[] };
      }
    | undefined;
  if (manifest?.metadata?.labels?.["freelens.dev/node-debug"] !== "true") return null;
  return {
    node: manifest.spec?.nodeName ?? "",
    namespace: manifest.metadata.namespace ?? "default",
    pod: manifest.metadata.name ?? "",
    image: manifest.spec?.containers?.[0]?.image,
    ttl: manifest.spec?.activeDeadlineSeconds,
  };
}

const ApprovalDialog = observer(function ApprovalDialog({ plan }: { plan: ActionPlan }) {
  const [reason, setReason] = useState("");
  const stage = store.approvalStage;
  const busy = stage === "approving" || stage === "executing" || stage === "denying";
  const expired = planExpired(plan);
  const finalPlan = store.approvalResultPlan;
  const nodeDebug = nodeDebugInfo(plan);
  const nodeDebugUid = store.executedNodeDebugUid();
  const nodeShellPending = store.nodeShellPending !== null;
  const statusLabel =
    stage === "done"
      ? "executed"
      : stage === "error"
        ? (finalPlan?.status ?? plan.status)
        : stage === "approving"
          ? "approving…"
          : stage === "executing"
            ? "executing…"
            : stage === "denying"
              ? "denying…"
              : "pending approval";

  return (
    <div className="modal-overlay" role="presentation">
      <div className="modal approval-modal" role="dialog" aria-modal="true" aria-label="Change approval">
        <div className="modal-header">
          <div>
            <h2>{stage === "done" ? "Change executed" : stage === "error" ? "Change not completed" : "Approve change"}</h2>
            <div className="modal-sub">{plan.summary}</div>
          </div>
          <button
            className="icon-btn"
            onClick={() => store.closeApprovalModal()}
            disabled={busy || nodeShellPending}
            aria-label="Close approval dialog"
            title="Close"
          >
            ✕
          </button>
        </div>
        <div className="modal-body">
          <div className="summary-strip">
            <Badge tone={planStatusTone(stage === "review" ? "pending" : stage === "done" ? "executed" : statusLabel)}>
              {statusLabel}
            </Badge>
            <Badge tone={riskTone(plan.risk)}>risk: {plan.risk}</Badge>
            <Badge tone="info">action: {planAction(plan)}</Badge>
            <span className="mono" title={plan.plan_id}>
              {plan.plan_id}
            </span>
          </div>

          {stage === "review" && expired ? (
            <div className="alert alert-warn">
              This plan expired at {formatTimestamp(plan.expires_at)}. Deny it and create a new
              plan; approving an expired plan will fail.
            </div>
          ) : null}
          {stage === "review" && !expired ? (
            <div className="alert alert-info">
              Nothing has changed in the cluster yet. Approving records your decision as{" "}
              <code>desktop-ui</code> and then executes the plan through the core executor;
              preconditions and the plan hash are verified first.
            </div>
          ) : null}
          {stage === "review" ? (
            <div className="alert alert-warn">
              {RISK_COPY[plan.risk] ?? `Risk class: ${plan.risk}`}
            </div>
          ) : null}
          {nodeDebug ? (
            <div className="alert alert-error">
              <strong>High-risk node debug session:</strong> approving creates a privileged Pod on node{" "}
              <code>{nodeDebug.node}</code> with hostPID/hostNetwork/hostIPC and root access via{" "}
              <code>nsenter</code> (host root equivalent). Linux nodes only; Pod Security must allow
              privileged Pods. Image <code>{nodeDebug.image}</code>, deadline{" "}
              {nodeDebug.ttl ? `${nodeDebug.ttl}s` : "set"}, no service-account token. Closing the host
              shell deletes the Pod; the deadline stops it if the app exits.
            </div>
          ) : null}

          <div className="approval-grid">
            <div>
              <span className="k">Context</span>
              <span>
                {plan.context.context} · {plan.context.cluster}
              </span>
            </div>
            <div>
              <span className="k">Server</span>
              <span>{plan.context.server}</span>
            </div>
            <div>
              <span className="k">Targets</span>
              <span>{planTargets(plan)}</span>
            </div>
            <div>
              <span className="k">Plan hash</span>
              <span className="mono" title={plan.plan_hash}>
                {shortId(plan.plan_hash, 20)}
              </span>
            </div>
            <div>
              <span className="k">Created</span>
              <span>{formatTimestamp(plan.created_at)}</span>
            </div>
            <div>
              <span className="k">Expires at</span>
              <span>{formatTimestamp(plan.expires_at)}</span>
            </div>
          </div>

          <h3>Summary</h3>
          <p className="plan-summary">{plan.summary}</p>

          <h3>Unified diff</h3>
          <DiffView diff={plan.diff} />

          {stage === "review" ? (
            <div className="deny-reason">
              <label htmlFor="deny-reason">Reason for denial (optional)</label>
              <input
                id="deny-reason"
                type="text"
                value={reason}
                onChange={(e) => setReason(e.target.value)}
                placeholder="e.g. wrong revision, change freeze"
                disabled={busy}
              />
            </div>
          ) : null}

          {busy ? (
            <div className="stage-panel" role="status">
              <div className="spinner" />
              <span>
                {stage === "approving"
                  ? "Recording approval…"
                  : stage === "executing"
                    ? "Executing approved change against the cluster…"
                    : "Recording denial…"}
              </span>
            </div>
          ) : null}

          {stage === "done" && store.approvalExecution ? (
            <div className="result-panel result-ok">
              <h3>Execution result</h3>
              <div className="hint-line">
                Outcome: <strong>{store.approvalExecution.outcome}</strong> · approval{" "}
                <span className="mono">{store.approvalExecution.approval_id}</span> · audit event{" "}
                <strong>{store.approvalExecution.audit_event.event}</strong>
              </div>
              <pre className="code-block">{JSON.stringify(store.approvalExecution.result, null, 2)}</pre>
            </div>
          ) : null}

          {stage === "error" ? (
            <div className="result-panel result-error">
              <h3>What happened</h3>
              <div className="alert alert-error">{store.approvalError ?? "The action failed."}</div>
              {finalPlan ? (
                <div className="hint-line">
                  Plan status:{" "}
                  <Badge tone={planStatusTone(finalPlan.status)}>{finalPlan.status}</Badge>
                  {finalPlan.error ? ` · ${finalPlan.error}` : ""}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
        <div className="modal-footer">
          {stage === "review" ? (
            <>
              <button
                className="btn"
                onClick={() => store.closeApprovalModal()}
                disabled={busy}
              >
                Cancel
              </button>
              <span className="flex-spacer" />
              <button
                className="btn btn-danger"
                onClick={() => void store.denyPending(reason)}
                disabled={busy}
              >
                Deny
              </button>
              <button
                className="btn btn-primary"
                onClick={() => void store.approvePending()}
                disabled={busy || expired}
                title={expired ? "Plan expired: deny it and create a new plan" : "Approve and execute"}
              >
                Approve &amp; Execute
              </button>
            </>
          ) : stage === "done" || stage === "error" ? (
            <>
              <span className="flex-spacer" />
              {nodeDebug && stage === "done" ? (
                <button
                  className="btn btn-primary"
                  disabled={nodeShellPending || !nodeDebugUid}
                  title={nodeDebugUid ? "Open host shell in the approved debug Pod" : "Waiting for the executed Pod identity"}
                  onClick={() =>
                    void store.openNodeHostShell(
                      plan.context.context,
                      nodeDebug.namespace,
                      nodeDebug.pod,
                      nodeDebugUid ?? "",
                      nodeDebug.node,
                    )
                  }
                >
                  {nodeShellPending ? "Preparing host shell…" : "Open host shell"}
                </button>
              ) : null}
              <button
                className="btn"
                disabled={nodeShellPending}
                onClick={() => store.closeApprovalModal()}
              >
                Close
              </button>
            </>
          ) : (
            <>
              <span className="flex-spacer" />
              <button className="btn" disabled>
                Working…
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
});

export const ApprovalModal = observer(function ApprovalModal() {
  const plan = store.approvalPlan;
  if (!plan) return null;
  return <ApprovalDialog key={plan.plan_id} plan={plan} />;
});
