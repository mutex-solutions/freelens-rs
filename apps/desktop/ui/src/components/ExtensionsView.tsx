/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useRef, useState } from "react";
import { Marketplace, verify } from "./Registry";
import { desk } from "../workspace";
import { observer } from "mobx-react";
import { apiExtensionBroker, errorMessage } from "../api";
import { store } from "../store";
import { formatTimestamp, matchesText } from "../format";
import { Badge } from "./Badge";
import { EmptyState, LoadingState } from "./StateViews";

interface BrokerRequestMessage {
  type: "freelens:broker";
  id: string | number;
  method: string;
  params?: unknown;
}

function isBrokerRequest(data: unknown): data is BrokerRequestMessage {
  if (!data || typeof data !== "object") return false;
  const record = data as Record<string, unknown>;
  if (record.type !== "freelens:broker") return false;
  if (typeof record.method !== "string" || record.method.trim() === "") return false;
  return typeof record.id === "string" || typeof record.id === "number";
}

function parentCspNonce(): string {
  const meta = document.querySelector('meta[name="freelens-csp-nonce"]');
  const value = meta?.getAttribute("content")?.trim() ?? "";
  if (!value || value.startsWith("__TAURI_")) return "";
  return value.replace(/[^A-Za-z0-9+/=_-]/g, "");
}

// The parent window CSP (`script-src 'self' 'nonce-...'`) is inherited by a
// srcdoc frame, so inline extension scripts need the parent nonce to satisfy
// both policies (the injected extension CSP allows 'unsafe-inline'). The nonce
// is injected by Tauri at page load via __TAURI_SCRIPT_NONCE__.
function withParentScriptNonce(html: string, nonce: string): string {
  if (!nonce) return html;
  return html.replace(/<script\b([^>]*)>/gi, (_match, attributes: string) => {
    const cleaned = attributes.replace(/\snonce\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, "");
    return `<script${cleaned} nonce="${nonce}">`;
  });
}

export const ExtensionsView = observer(function ExtensionsView() {
  const [market, setMarket] = useState(false);
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const activeName = store.extensionUiName;

  useEffect(() => {
    if (!activeName) return;
    const handler = (event: MessageEvent) => {
      const frame = iframeRef.current;
      if (
        !frame ||
        event.source !== frame.contentWindow ||
        activeName !== store.extensionUiName ||
        !desk.prefs.showExtensionUI
      )
        return;
      if (!isBrokerRequest(event.data)) return;
      const request = event.data;
      const started = performance.now();
      void (async () => {
        let reply: Record<string, unknown>;
        try {
          const data = await apiExtensionBroker(activeName, request.method, request.params ?? {});
          store.recordBrokerActivity({
            extension: activeName,
            method: request.method,
            ok: true,
            duration_ms: Math.round(performance.now() - started),
          });
          reply = { type: "freelens:broker:result", id: request.id, ok: true, data };
        } catch (err) {
          const message = errorMessage(err);
          store.recordBrokerActivity({
            extension: activeName,
            method: request.method,
            ok: false,
            duration_ms: Math.round(performance.now() - started),
            error: message,
          });
          reply = { type: "freelens:broker:result", id: request.id, ok: false, error: message };
        }
        if (frame === iframeRef.current && activeName === store.extensionUiName)
          frame.contentWindow?.postMessage(reply, "*");
      })();
    };
    window.addEventListener("message", handler);
    return () => window.removeEventListener("message", handler);
  }, [activeName]);

  const extensions = store.extensions.filter((ext) =>
    matchesText(
      [ext.name, ext.version, ext.description, ...ext.permissions, ext.enabled ? "enabled" : "disabled"],
      store.search,
    ),
  );
  const busy = store.extensionActionBusy !== null;
  const sandboxHtml =
    desk.prefs.showExtensionUI && store.extensionUiHtml
      ? withParentScriptNonce(store.extensionUiHtml, parentCspNonce())
      : null;

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Extensions</h1>
          <span className="count-pill">
            {extensions.length}
            {extensions.length !== store.extensions.length ? ` / ${store.extensions.length}` : ""}
          </span>
          <span className="scope-note">Local sandboxed UI packages · HTML only (WASM not executed here)</span>
          {store.extensionsLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(event) => store.setSearch(event.target.value)}
            placeholder="Search extensions…"
            aria-label="Search extensions"
          />
          <button
            className="btn"
            onClick={() => void store.refreshCurrentView()}
            disabled={store.extensionsLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>

      <div className="tools inset">
        <button className={!market ? "current" : ""} onClick={() => setMarket(false)}>
          Installed
        </button>
        <button
          className={market ? "current" : ""}
          onClick={() => {
            store.closeExtensionUi();
            setMarket(true);
          }}
        >
          Marketplace
        </button>
      </div>
      {market ? (
        <Marketplace />
      ) : (
        <div className="insight-scroll">
          <div className="ext-install-bar">
            <input
              className="search-input ext-path-input"
              type="text"
              value={store.extensionInstallPath}
              onChange={(event) => store.setExtensionInstallPath(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") void store.installExtension();
              }}
              placeholder="/path/to/extension-directory (freelens-extension.json + checksummed files)"
              aria-label="Extension source directory"
              disabled={busy}
            />
            <button
              className="btn btn-primary"
              onClick={() => void store.installExtension()}
              disabled={busy || store.extensionInstallPath.trim() === ""}
            >
              {store.extensionActionBusy === "install" ? "Installing…" : "Install"}
            </button>
          </div>

          <div className="hint-line extension-sandbox-note">
            Freelens Rust extensions use <code>freelens-extension.json</code> + checksummed sandboxed HTML. Lens/Freelens
            npm/Electron extensions are not directly compatible and require porting. Extensions run in isolated frames
            with a locked CSP (<code>connect-src 'none'</code>); cluster reads or plans go through the host capability
            broker enforcing manifest permissions. WASM modules are not executed by the desktop host yet.
          </div>

          {store.extensionsError ? (
            <div className="alert alert-error" role="alert">
              {store.extensionsError}
            </div>
          ) : null}
          {store.extensionsLoading && store.extensions.length === 0 ? (
            <LoadingState label="Loading installed extensions…" />
          ) : null}
          {!store.extensionsLoading && !store.extensionsError && store.extensions.length === 0 ? (
            <EmptyState
              title="No extensions installed"
              hint="Install a local directory containing freelens-extension.json and checksummed HTML files. Lens/Freelens npm packages require porting."
            />
          ) : null}
          {!store.extensionsLoading && store.extensions.length > 0 && extensions.length === 0 ? (
            <EmptyState title="No matches" hint={`No extensions match "${store.search}".`} />
          ) : null}
          {extensions.length > 0 ? (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th style={{ width: "110px" }}>Status</th>
                    <th style={{ width: "20%" }}>Extension</th>
                    <th style={{ width: "20%" }}>Permissions</th>
                    <th style={{ width: "14%" }}>Integrity</th>
                    <th>Capabilities</th>
                    <th style={{ width: "250px" }}>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {extensions.map((ext) => (
                    <tr key={ext.name}>
                      <td>
                        <label className="toggle" title="Enable or disable this extension">
                          <input
                            type="checkbox"
                            checked={ext.enabled}
                            onChange={(event) =>
                              void store.setExtensionEnabled(ext.name, event.target.checked)
                            }
                            disabled={busy}
                          />
                          <span>{ext.enabled ? "Enabled" : "Disabled"}</span>
                        </label>
                      </td>
                      <td>
                        <div className="cell-name">{ext.name}</div>
                        <div className="extension-meta">
                          v{ext.version} · {ext.description}
                        </div>
                        <div className="extension-path mono" title={ext.path}>
                          {ext.path}
                        </div>
                      </td>
                      <td>
                        <div className="badge-row">
                          {ext.permissions.length === 0 ? (
                            <Badge tone="muted">no permissions</Badge>
                          ) : (
                            ext.permissions.map((permission) => (
                              <Badge key={permission} tone="info">
                                {permission}
                              </Badge>
                            ))
                          )}
                        </div>
                      </td>
                      <td>
                        <div className="badge-row">
                          <Badge tone={ext.checksum_ok ? "ok" : "bad"}>
                            {ext.checksum_ok ? "checksums ok" : "checksum mismatch"}
                          </Badge>
                          {ext.signature_present ? (
                            <Badge tone="info">signed</Badge>
                          ) : (
                            <Badge tone="muted">unsigned</Badge>
                          )}
                        </div>
                      </td>
                      <td>
                        <div className="badge-row">
                          {ext.has_ui ? <Badge tone="ok">UI</Badge> : null}
                          {ext.has_wasm ? <Badge tone="warn" title="WASM module bundled; desktop host currently runs only sandboxed HTML UI">WASM present (UI only)</Badge> : null}
                          {!ext.has_ui && !ext.has_wasm ? <Badge tone="muted">metadata only</Badge> : null}
                        </div>
                      </td>
                      <td>
                        <div className="extension-actions">
                          <button className="btn btn-small" onClick={() => verify(ext.name)}>
                            Verify
                          </button>
                          <button
                            className="btn btn-small btn-primary"
                            onClick={() => void store.openExtensionUi(ext.name)}
                            disabled={
                              !desk.prefs.showExtensionUI ||
                              !ext.has_ui ||
                              !ext.enabled ||
                              store.extensionUiLoading
                            }
                            title={
                              !ext.has_ui
                                ? "This extension has no UI"
                                : !ext.enabled
                                  ? "Enable the extension to open its UI"
                                  : "Open sandboxed extension UI"
                            }
                          >
                            Open sandboxed UI
                          </button>
                          <button
                            className="btn btn-small btn-danger"
                            onClick={() => void store.removeExtension(ext.name)}
                            disabled={busy}
                            title="Remove installed extension files and registry entry"
                          >
                            {store.extensionActionBusy === ext.name ? "Working…" : "Remove"}
                          </button>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : null}

          {store.extensionUiName ? (
            <div className="section-card extension-ui-card">
              <div className="section-card-header">
                <span>Sandboxed UI · {store.extensionUiName}</span>
                <button className="btn btn-small" onClick={() => store.closeExtensionUi()}>
                  Close UI
                </button>
              </div>
              <div className="section-card-body">
                <div className="alert alert-info extension-csp-note">
                  Locked CSP injected by freelens-extensions:{" "}
                  <code>
                    default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:
                    blob:; font-src data:; connect-src 'none'; media-src data:
                  </code>
                  . The iframe uses <code>sandbox="allow-scripts"</code> without same-origin access, network,
                  storage or top navigation; broker requests are validated against{" "}
                  <code>event.source === iframe.contentWindow</code>.
                </div>
                {store.extensionUiLoading ? <LoadingState label="Loading extension UI…" /> : null}
                {store.extensionUiError && !store.extensionUiLoading ? (
                  <div className="alert alert-error" role="alert">
                    {store.extensionUiError}
                  </div>
                ) : null}
                {sandboxHtml && !store.extensionUiLoading ? (
                  <div className="extension-frame-shell">
                    <iframe
                      key={store.extensionUiName}
                      ref={iframeRef}
                      className="extension-frame"
                      title={`Extension UI: ${store.extensionUiName}`}
                      sandbox="allow-scripts"
                      srcDoc={sandboxHtml}
                    />
                  </div>
                ) : null}
              </div>
            </div>
          ) : null}

          <div className="section-card extension-broker-card">
            <div className="section-card-header">
              <span>Broker activity ({store.brokerLogs.length})</span>
            </div>
            <div className="section-card-body">
              {store.brokerLogs.length === 0 ? (
                <div className="hint-line">
                  No broker requests yet. Extension UI scripts call the host with{" "}
                  <code>postMessage({"{type:'freelens:broker', id, method, params}"})</code>.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="compact-table">
                    <thead>
                      <tr>
                        <th>Time</th>
                        <th>Extension</th>
                        <th>Method</th>
                        <th>Result</th>
                        <th>Duration</th>
                        <th>Error</th>
                      </tr>
                    </thead>
                    <tbody>
                      {store.brokerLogs.map((entry) => (
                        <tr key={entry.id}>
                          <td title={entry.ts}>{formatTimestamp(entry.ts)}</td>
                          <td>{entry.extension}</td>
                          <td className="mono">{entry.method}</td>
                          <td>
                            <Badge tone={entry.ok ? "ok" : "bad"}>{entry.ok ? "ok" : "error"}</Badge>
                          </td>
                          <td>{entry.duration_ms} ms</td>
                          <td className="wrap-cell">{entry.error ?? "—"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </section>
  );
});
