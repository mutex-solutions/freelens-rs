/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useRef } from "react";
import type { RefObject } from "react";
import { observer } from "mobx-react";
import { AlertCircle, CheckCircle2, Download, RefreshCw } from "lucide-react";
import { store } from "../store";
import { desk } from "../workspace";
import { Toast } from "./Toast";

const OFFER_STATES = [
  "available",
  "downloading",
  "verifying",
  "downloaded",
  "installing",
  "installed",
  "restarting",
];

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 MiB";
  const mib = bytes / (1024 * 1024);
  return `${mib >= 10 ? mib.toFixed(0) : mib.toFixed(1)} MiB`;
}

const UpdateProgress = observer(function UpdateProgress({
  label,
  percent,
  text,
}: {
  label: string;
  percent?: number | null;
  text?: string;
}) {
  const indeterminate = percent == null;
  return (
    <div className="update-progress-wrap">
      <progress
        className="update-progress"
        aria-label={label}
        max={indeterminate ? undefined : 100}
        value={indeterminate ? undefined : Math.max(0, Math.min(100, percent))}
      />
      {text ? <span className="update-progress-text">{text}</span> : null}
    </div>
  );
});

const UpdateContent = observer(function UpdateContent({
  variant,
  headingRef,
}: {
  variant: "card" | "preferences";
  headingRef: RefObject<HTMLHeadingElement | null>;
}) {
  const state = store.updateState;
  const info = store.updateInfo;
  const version = info?.version ?? "";
  const restartsApp = Boolean(info?.install_restarts_app);
  const progress = store.updateProgress;
  const hasOffer = Boolean(version) && OFFER_STATES.includes(state);

  useEffect(() => {
    if (store.consumeUpdateRevealFocus()) {
      headingRef.current?.focus({ preventScroll: true });
    }
  }, [store.updateCardRevealSeq, headingRef]);

  if (variant === "preferences" && !hasOffer) {
    return (
      <div className="update-panel" role="region" aria-label="Software update">
        {state === "checking" && <p>Checking for updates…</p>}
        {state === "current" && <p>You are running the latest version.</p>}
        {state === "error" && store.updateError && (
          <p className="update-error" role="alert">
            {store.updateError}
          </p>
        )}
      </div>
    );
  }
  if (!hasOffer) return null;

  const statusText =
    state === "available"
      ? restartsApp
        ? "A new version is ready. Download it now; you can keep working while it downloads."
        : "A new version is ready. Install it now; you can keep working during the download."
      : state === "downloading"
        ? "Downloading update…"
        : state === "verifying"
          ? "Download complete — verifying & installing…"
          : state === "downloaded"
            ? restartsApp
              ? "Update downloaded and verified. Ready to install; Freelens will close and restart."
              : "Update downloaded and verified. Ready to install."
            : state === "installing"
              ? restartsApp
                ? "Installing update — Freelens will close and restart…"
                : "Installing update…"
              : state === "installed"
                ? "Update installed. Restart Freelens to finish updating."
                : state === "restarting"
                  ? "Restarting…"
                  : "";

  const title =
    state === "installed" || state === "restarting"
      ? `Freelens Rust ${version} installed`
      : state === "installing"
        ? `Installing Freelens Rust ${version}`
        : state === "downloading" || state === "verifying"
          ? `Updating Freelens Rust to ${version}`
          : state === "downloaded"
            ? `Update ${version} ready to install`
            : `Freelens Rust ${version} available`;

  const disruptiveBlock =
    state === "installed"
      ? store.updateDisruptiveBlock("restart")
      : state === "downloaded" && restartsApp
        ? store.updateDisruptiveBlock("install")
        : null;
  const disruptive = state === "installed" || (state === "downloaded" && restartsApp);
  const canHideProgress =
    variant === "card" &&
    (state === "downloading" ||
      state === "verifying" ||
      (state === "installing" && !restartsApp));
  const canLater = variant === "card" && ["available", "downloaded", "installed"].includes(state);

  const hideCard = () => {
    const returnTarget = store.updateReturnFocus;
    store.dismissUpdateCard();
    if (returnTarget && returnTarget.isConnected) {
      requestAnimationFrame(() => returnTarget.focus());
    }
  };

  const progressText =
    state === "downloading" && progress
      ? progress.percent != null
        ? `${progress.percent}%${progress.total ? ` · ${formatBytes(progress.downloaded)} / ${formatBytes(progress.total)}` : ""}`
        : `${formatBytes(progress.downloaded)} downloaded`
      : state === "verifying"
        ? "Verifying signature and preparing installation…"
        : state === "installing"
          ? restartsApp
            ? "The app will close and restart when the installer takes over."
            : "Applying the verified update…"
          : undefined;

  return (
    <div className="update-panel" role="region" aria-label="Software update">
      <div className="update-header">
        <span className="update-icon" aria-hidden="true">
          {state === "installed" || state === "restarting" ? (
            <CheckCircle2 size={16} />
          ) : state === "available" || state === "downloaded" ? (
            <Download size={16} />
          ) : state === "downloading" || state === "verifying" || state === "installing" ? (
            <RefreshCw size={16} />
          ) : (
            <AlertCircle size={16} />
          )}
        </span>
        <h3 className="update-title" ref={headingRef} tabIndex={-1}>
          {title}
        </h3>
      </div>
      <p className="update-status" role="status" aria-live="polite">
        {statusText}
      </p>
      {state === "downloading" || state === "verifying" || state === "installing" ? (
        <UpdateProgress
          label={
            state === "downloading"
              ? "Update download progress"
              : state === "verifying"
                ? "Verifying update"
                : "Installing update"
          }
          percent={state === "downloading" ? progress?.percent ?? null : null}
          text={progressText}
        />
      ) : null}
      {disruptive && !restartsApp ? (
        <p className="hint-line">Restarting ends terminal sessions and port forwards.</p>
      ) : null}
      {disruptive && restartsApp ? (
        <p className="hint-line">
          Installing &amp; restarting ends terminal sessions and port forwards, then relaunches Freelens.
        </p>
      ) : null}
      {disruptiveBlock ? (
        <p className="update-warning" role="alert">
          {disruptiveBlock}
        </p>
      ) : null}
      {store.updateError ? (
        <p className="update-error" role="alert">
          {store.updateError}
        </p>
      ) : null}
      <div className="update-actions">
        {state === "available" &&
          (store.updateOfferChanged ? (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void store.checkForUpdates()}
            >
              Check again
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void store.installUpdate()}
            >
              {restartsApp ? "Download update" : "Install update"}
            </button>
          ))}
        {state === "downloaded" ? (
          <button
            type="button"
            className="btn btn-primary"
            disabled={Boolean(disruptiveBlock)}
            onClick={() => void store.installUpdate()}
          >
            {restartsApp ? "Install & restart" : "Install update"}
          </button>
        ) : null}
        {state === "installed" ? (
          <button
            type="button"
            className="btn btn-primary"
            disabled={Boolean(disruptiveBlock)}
            onClick={() => void store.restartForUpdate()}
          >
            Restart now
          </button>
        ) : null}
        {state === "installing" ? (
          <button type="button" className="btn btn-primary" disabled>
            {restartsApp ? "Installing…" : "Applying update…"}
          </button>
        ) : null}
        {state === "restarting" ? (
          <button type="button" className="btn btn-primary" disabled>
            Restarting…
          </button>
        ) : null}
        {canHideProgress ? (
          <button type="button" className="btn" onClick={hideCard}>
            Hide
          </button>
        ) : null}
        {canLater ? (
          <button type="button" className="btn" onClick={hideCard}>
            Later
          </button>
        ) : null}
      </div>
      {info && (info.date || info.body) ? (
        <details className="update-notes">
          <summary>What&apos;s new in {version}</summary>
          {info.date ? <p className="subtle">Released {info.date}</p> : null}
          {info.body ? <div className="update-notes-body">{info.body}</div> : null}
        </details>
      ) : null}
    </div>
  );
});

export const UpdateCard = observer(function UpdateCard() {
  const headingRef = useRef<HTMLHeadingElement>(null);
  const hiddenForPreferences =
    store.view === "preferences" && desk.prefsSection === "Updates";
  if (!store.updateCardVisible || hiddenForPreferences) return null;
  return (
    <aside className="update-card" aria-label="Software update notification">
      <UpdateContent variant="card" headingRef={headingRef} />
    </aside>
  );
});

export const UpdatePreferences = observer(function UpdatePreferences() {
  const headingRef = useRef<HTMLHeadingElement>(null);
  return (
    <div className="update-panel-wrap">
      <UpdateContent variant="preferences" headingRef={headingRef} />
    </div>
  );
});

export const UpdateBusyDialog = observer(function UpdateBusyDialog() {
  const ref = useRef<HTMLDialogElement>(null);
  const open = store.updateExitBusy;
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      try {
        dialog.showModal();
      } catch {
        // Older webviews or tests may not support modal dialogs.
      }
    } else if (!open && dialog.open) {
      dialog.close();
    }
  }, [open]);
  if (!open) return null;
  return (
    <dialog
      ref={ref}
      className="modal update-busy-dialog"
      aria-labelledby="update-busy-title"
      aria-describedby="update-busy-text"
      onCancel={(event) => event.preventDefault()}
    >
      <div className="modal-header">
        <h2 id="update-busy-title">Installing Freelens Rust {store.updateInfo?.version}</h2>
      </div>
      <div className="modal-body" id="update-busy-text">
        <p>
          Freelens will close and restart when the installer takes over. Keep this window open and wait
          for the installer to finish.
        </p>
        <UpdateProgress label="Installing update" text="Do not edit files until the installer completes." />
      </div>
    </dialog>
  );
});

export const ToastRail = observer(function ToastRail() {
  return (
    <div className="toast-rail" inert={desk.palette}>
      <Toast />
      <UpdateCard />
    </div>
  );
});
