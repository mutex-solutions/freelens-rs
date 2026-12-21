/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { observer } from "mobx-react";
import type { ActionDialogState } from "../store";
import { store } from "../store";

function Field({
  label,
  hint,
  wide,
  children,
}: {
  label: string;
  hint?: string;
  wide?: boolean;
  children: ReactNode;
}) {
  return (
    <label className={`form-field${wide ? " span-2" : ""}`}>
      <span className="form-label">{label}</span>
      {children}
      {hint ? <span className="form-hint">{hint}</span> : null}
    </label>
  );
}

function Check({
  label,
  checked,
  onChange,
  disabled,
}: {
  label: string;
  checked: boolean;
  onChange: (value: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <label className="check-row">
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
        disabled={disabled}
      />
      <span>{label}</span>
    </label>
  );
}

function targetLine(dialog: ActionDialogState): string {
  const ns = dialog.namespace ? `${dialog.namespace}/` : "";
  if (dialog.kind.startsWith("helm-")) {
    return dialog.targetName ? `Helm release ${ns}${dialog.targetName}` : "New Helm release";
  }
  if (dialog.kind === "debug" || dialog.kind === "exec") {
    return `Pod ${ns}${dialog.targetName}`;
  }
  if (dialog.kind === "cordon" || dialog.kind === "uncordon" || dialog.kind === "drain") {
    return `Node ${dialog.targetName}`;
  }
  return `${dialog.resourceLabel} ${ns}${dialog.targetName}`;
}

const ActionForm = observer(function ActionForm({ dialog }: { dialog: ActionDialogState }) {
  // Shared fields
  const isHelm = dialog.kind.startsWith("helm-");
  const helmOperation = isHelm ? dialog.kind.slice("helm-".length) : "";
  const [force, setForce] = useState(false);
  const [replicas, setReplicas] = useState(String(dialog.replicas ?? 1));
  const [ignoreDaemonsets, setIgnoreDaemonsets] = useState(true);
  const [deleteEmptyDir, setDeleteEmptyDir] = useState(false);
  const [drainForce, setDrainForce] = useState(false);
  const [timeoutSecs, setTimeoutSecs] = useState("120");
  const [image, setImage] = useState("busybox:1.36");
  const [targetContainer, setTargetContainer] = useState("");
  const [containerName, setContainerName] = useState("");
  const [debugCommand, setDebugCommand] = useState("");
  // Exec fields
  const [execContainer, setExecContainer] = useState("");
  const [execCommand, setExecCommand] = useState("");
  // Helm fields
  const [releaseName, setReleaseName] = useState(dialog.targetName);
  const [chart, setChart] = useState(helmOperation === "install" ? String(dialog.release?.chart ?? "") : "");
  const [version, setVersion] = useState(String(dialog.release?.version ?? ""));
  const [repo, setRepo] = useState("");
  const [helmNamespace, setHelmNamespace] = useState(dialog.defaultNamespace ?? "default");
  const [valuesYaml, setValuesYaml] = useState(String(dialog.release?.values ?? ""));
  const [helmWait, setHelmWait] = useState(false);
  const [createNamespace, setCreateNamespace] = useState(false);
  const [revision, setRevision] = useState(
    dialog.defaultRevision && dialog.defaultRevision > 1 ? String(dialog.defaultRevision - 1) : "1",
  );
  const [localError, setLocalError] = useState<string | null>(null);

  const buildRequest = (): Record<string, unknown> | null => {
    switch (dialog.kind) {
      case "delete":
        return {
          action: "delete",
          kind: dialog.resourceKind,
          name: dialog.targetName,
          namespace: dialog.namespace ?? null,
          force,
        };
      case "scale": {
        const n = Number(replicas);
        if (!Number.isInteger(n) || n < 0) {
          setLocalError("Replicas must be a non-negative integer.");
          return null;
        }
        return {
          action: "scale",
          kind: dialog.resourceKind,
          name: dialog.targetName,
          namespace: dialog.namespace ?? null,
          replicas: n,
        };
      }
      case "restart":
        return {
          action: "restart",
          kind: dialog.resourceKind,
          name: dialog.targetName,
          namespace: dialog.namespace ?? null,
        };
      case "cordon":
      case "uncordon":
        return {
          action: "cordon",
          node: dialog.targetName,
          unschedulable: dialog.kind === "cordon",
        };
      case "drain": {
        let timeout: number | null = null;
        if (timeoutSecs.trim() !== "") {
          const parsed = Number(timeoutSecs);
          if (!Number.isFinite(parsed) || parsed <= 0) {
            setLocalError("Timeout must be a positive number of seconds (or empty).");
            return null;
          }
          timeout = Math.floor(parsed);
        }
        return {
          action: "drain",
          node: dialog.targetName,
          ignore_daemonsets: ignoreDaemonsets,
          delete_emptydir_data: deleteEmptyDir,
          force: drainForce,
          timeout_seconds: timeout,
        };
      }
      case "debug": {
        const argv = debugCommand.trim() !== "" ? debugCommand.trim().split(/\s+/) : null;
        return {
          action: "debug",
          pod: dialog.targetName,
          namespace: dialog.namespace ?? null,
          container_name: containerName.trim() || null,
          image: image.trim() || null,
          target: targetContainer || null,
          command: argv,
        };
      }
      case "exec": {
        const raw = execCommand.trim();
        if (!raw) {
          setLocalError("Command is required.");
          return null;
        }
        let argv: string[];
        if (raw.startsWith("[")) {
          let parsed: unknown;
          try {
            parsed = JSON.parse(raw);
          } catch {
            setLocalError("Command JSON array is not valid JSON.");
            return null;
          }
          if (
            !Array.isArray(parsed) ||
            parsed.length === 0 ||
            parsed.some((item) => typeof item !== "string")
          ) {
            setLocalError("Command JSON must be a non-empty array of strings.");
            return null;
          }
          argv = parsed as string[];
        } else {
          argv = raw.split(/\s+/);
        }
        return {
          action: "exec",
          pod: dialog.targetName,
          namespace: dialog.namespace ?? null,
          container: execContainer.trim() || null,
          argv,
          timeout_seconds: 45,
          max_output_bytes: 65536,
        };
      }
      case "helm-install":
      case "helm-upgrade":
      case "helm-rollback":
      case "helm-uninstall": {
        const ns = helmNamespace.trim() || "default";
        const release = releaseName.trim();
        if (!release) {
          setLocalError("Release name is required.");
          return null;
        }
        const base = {
          action: "helm",
          operation: helmOperation,
          release,
          namespace: ns,
        };
        if (helmOperation === "uninstall") {
          return {
            ...base,
            chart: null,
            version: null,
            repo: null,
            values_yaml: null,
            values_files: [],
            set_values: [],
            revision: null,
            wait: false,
            create_namespace: false,
            extra_args: [],
          };
        }
        if (helmOperation === "rollback") {
          const rev = Number(revision);
          if (!Number.isInteger(rev) || rev < 1) {
            setLocalError("Revision must be a positive integer.");
            return null;
          }
          return {
            ...base,
            chart: null,
            version: null,
            repo: null,
            values_yaml: null,
            values_files: [],
            set_values: [],
            revision: rev,
            wait: false,
            create_namespace: false,
            extra_args: [],
          };
        }
        if (!chart.trim()) {
          setLocalError("Chart is required for install and upgrade.");
          return null;
        }
        return {
          ...base,
          chart: chart.trim(),
          version: version.trim() || null,
          repo: repo.trim() || null,
          values_yaml: valuesYaml.trim() !== "" ? valuesYaml : null,
          values_files: [],
          set_values: [],
          revision: null,
          wait: helmWait,
          create_namespace: helmOperation === "install" ? createNamespace : false,
          extra_args: [],
        };
      }
    }
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    setLocalError(null);
    const request = buildRequest();
    if (request) void store.submitAction(request);
  };

  const busy = store.actionCreating;
  const helmNeedsChart = helmOperation === "install" || helmOperation === "upgrade";

  return (
    <div className="modal-overlay" role="presentation">
      <form
        className="modal action-modal"
        role="dialog"
        aria-modal="true"
        aria-label={dialog.title}
        onSubmit={submit}
      >
        <div className="modal-header">
          <div>
            <h2>{dialog.title}</h2>
            <div className="modal-sub">{targetLine(dialog)}</div>
          </div>
          <button
            type="button"
            className="icon-btn"
            onClick={() => store.closeActionDialog()}
            disabled={busy}
            aria-label="Close action dialog"
            title="Close"
          >
            ✕
          </button>
        </div>
        <div className="modal-body">
          <div className="alert alert-info">
            This step only creates a reviewable change plan. Nothing is sent to the cluster until you approve
            the plan and its diff.
          </div>

          {dialog.kind === "delete" ? (
            <>
              <p className="confirm-text">
                Delete {targetLine(dialog)}? The plan shows the full resource as a deletion diff and records
                its UID/resourceVersion as preconditions.
              </p>
              <Check label="Force delete (grace period 0)" checked={force} onChange={setForce} />
            </>
          ) : null}

          {dialog.kind === "scale" ? (
            <div className="form-grid">
              <Field
                label="Desired replicas"
                hint="Current desired replicas are pre-filled from the listing."
              >
                <input
                  type="number"
                  min={0}
                  step={1}
                  value={replicas}
                  onChange={(e) => setReplicas(e.target.value)}
                  autoFocus
                />
              </Field>
            </div>
          ) : null}

          {dialog.kind === "restart" ? (
            <p className="confirm-text">
              Restart {targetLine(dialog)}? The rollout restart patches the pod template annotation so pods
              are recreated one rollout at a time.
            </p>
          ) : null}

          {dialog.kind === "cordon" ? (
            <p className="confirm-text">
              Cordon {targetLine(dialog)}? Existing pods keep running, but no new pods will be scheduled onto
              the node.
            </p>
          ) : null}

          {dialog.kind === "uncordon" ? (
            <p className="confirm-text">Uncordon {targetLine(dialog)}? The node becomes schedulable again.</p>
          ) : null}

          {dialog.kind === "drain" ? (
            <>
              <p className="confirm-text">
                Drain {targetLine(dialog)}? Planned pods are evicted after preconditions are captured. Review
                the plan diff for skipped pods and blockers.
              </p>
              <Check
                label="Ignore DaemonSet-managed pods"
                checked={ignoreDaemonsets}
                onChange={setIgnoreDaemonsets}
              />
              <Check
                label="Delete pods that use emptyDir data"
                checked={deleteEmptyDir}
                onChange={setDeleteEmptyDir}
              />
              <Check
                label="Force (bypass unmanaged-pod and emptyDir blockers)"
                checked={drainForce}
                onChange={setDrainForce}
              />
              <div className="form-grid">
                <Field label="Timeout (seconds, optional)" hint="Empty means no timeout.">
                  <input
                    type="number"
                    min={1}
                    step={1}
                    value={timeoutSecs}
                    onChange={(e) => setTimeoutSecs(e.target.value)}
                  />
                </Field>
              </div>
            </>
          ) : null}

          {dialog.kind === "debug" ? (
            <div className="form-grid">
              <Field label="Debug image" hint="Defaults to busybox:1.36 in the core.">
                <input
                  type="text"
                  value={image}
                  onChange={(e) => setImage(e.target.value)}
                  placeholder="busybox:1.36"
                />
              </Field>
              <Field label="Target container" hint="Optional: share the process namespace of this container.">
                <select value={targetContainer} onChange={(e) => setTargetContainer(e.target.value)}>
                  <option value="">— none —</option>
                  {(dialog.podContainers ?? []).map((name) => (
                    <option key={name} value={name}>
                      {name}
                    </option>
                  ))}
                </select>
              </Field>
              <Field
                label="Ephemeral container name"
                hint="Optional: a debugger-xxxxxxxx name is generated when empty."
              >
                <input
                  type="text"
                  value={containerName}
                  onChange={(e) => setContainerName(e.target.value)}
                  placeholder="auto (debugger-…)"
                />
              </Field>
              <Field label="Command (optional)" hint="Whitespace-separated argv for the debug container.">
                <input
                  type="text"
                  value={debugCommand}
                  onChange={(e) => setDebugCommand(e.target.value)}
                  placeholder="e.g. sh -c 'sleep 3600'"
                />
              </Field>
            </div>
          ) : null}

          {dialog.kind === "exec" ? (
            <div className="form-grid">
              <Field label="Container (optional)" hint="Leave empty to use the pod's default container.">
                <select value={execContainer} onChange={(e) => setExecContainer(e.target.value)}>
                  <option value="">— default container —</option>
                  {(dialog.podContainers ?? []).map((name) => (
                    <option key={name} value={name}>
                      {name}
                    </option>
                  ))}
                </select>
              </Field>
              <Field
                label="Command"
                wide
                hint='Whitespace-separated argv, or a JSON string array like ["sh","-c","id"]. No shell is invoked.'
              >
                <input
                  type="text"
                  value={execCommand}
                  onChange={(e) => setExecCommand(e.target.value)}
                  placeholder='["sh","-c","id"] or ls -la'
                  autoFocus
                />
              </Field>
              <div className="hint-line span-2">
                Run command executes one non-interactive command as an approved ChangeRequest::Exec (timeout 45 s,
                max output 65536 bytes). Output appears after approval. For an interactive shell, use Shell instead.
              </div>
            </div>
          ) : null}

          {isHelm ? (
            <div className="form-grid">
              <Field label="Release name">
                <input
                  type="text"
                  value={releaseName}
                  onChange={(e) => setReleaseName(e.target.value)}
                  placeholder="my-release"
                  readOnly={helmOperation !== "install"}
                  autoFocus={helmOperation === "install"}
                />
              </Field>
              <Field label="Namespace">
                <input
                  type="text"
                  value={helmNamespace}
                  onChange={(e) => setHelmNamespace(e.target.value)}
                  placeholder="default"
                  readOnly={helmOperation !== "install"}
                />
              </Field>
              {helmNeedsChart ? (
                <>
                  <Field label="Chart" wide hint="Chart reference or local path understood by Helm.">
                    <input
                      type="text"
                      value={chart}
                      onChange={(e) => setChart(e.target.value)}
                      placeholder="bitnami/nginx or ./chart"
                      autoFocus={helmOperation === "upgrade"}
                    />
                  </Field>
                  <Field label="Chart version (optional)">
                    <input
                      type="text"
                      value={version}
                      onChange={(e) => setVersion(e.target.value)}
                      placeholder="latest"
                    />
                  </Field>
                  <Field label="Repository URL (optional)">
                    <input
                      type="text"
                      value={repo}
                      onChange={(e) => setRepo(e.target.value)}
                      placeholder="https://charts.example.com"
                    />
                  </Field>
                  <Field label="Values YAML (optional)" wide>
                    <textarea
                      value={valuesYaml}
                      onChange={(e) => setValuesYaml(e.target.value)}
                      placeholder="replicaCount: 2"
                      spellCheck={false}
                    />
                  </Field>
                  <div className="span-2 checks-column">
                    <Check label="Wait for resources to be ready" checked={helmWait} onChange={setHelmWait} />
                    {helmOperation === "install" ? (
                      <Check
                        label="Create namespace if it does not exist"
                        checked={createNamespace}
                        onChange={setCreateNamespace}
                      />
                    ) : null}
                  </div>
                </>
              ) : null}
              {helmOperation === "rollback" ? (
                <Field
                  label="Target revision"
                  hint={`Current revision: ${dialog.defaultRevision ?? "unknown"}`}
                >
                  <input
                    type="number"
                    min={1}
                    step={1}
                    value={revision}
                    onChange={(e) => setRevision(e.target.value)}
                  />
                </Field>
              ) : null}
              {helmOperation === "uninstall" ? (
                <p className="confirm-text span-2">
                  Uninstall release {helmNamespace || "default"}/{releaseName}? All resources owned by the
                  release are removed after approval.
                </p>
              ) : null}
            </div>
          ) : null}

          {localError || store.actionError ? (
            <div className="alert alert-error" role="alert">
              {localError ?? store.actionError}
            </div>
          ) : null}
        </div>
        <div className="modal-footer">
          <button type="button" className="btn" onClick={() => store.closeActionDialog()} disabled={busy}>
            Cancel
          </button>
          <span className="flex-spacer" />
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? "Creating plan…" : "Create plan…"}
          </button>
        </div>
      </form>
    </div>
  );
});

export const ActionDialog = observer(function ActionDialog() {
  const dialog = store.actionDialog;
  if (!dialog) return null;
  const key = `${dialog.kind}:${dialog.targetName}:${String(dialog.release?.["name"] ?? "")}`;
  return <ActionForm key={key} dialog={dialog} />;
});
