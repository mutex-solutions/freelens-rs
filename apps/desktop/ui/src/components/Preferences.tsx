/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import { useState } from "react";
import { stringify } from "yaml";
import { desk as d, label, palette, routes, type Preferences, type Theme } from "../workspace";
import { store } from "../store";
import { invoke } from "../api";
import { fail, download } from "../live";
const sections: Record<string, [keyof Preferences, string, number?, number?][]> = {
  Updates: [],
  App: [
    ["zoom", "Interface zoom (%)", 75, 150],
    ["persistentSearch", "Keep search when changing views"],
    ["autoHide", "Hide hotbar until hover"],
    ["assistant", "Enable local assistant"],
  ],
  Editor: [
    ["editorFont", "Font family"],
    ["editorSize", "Font size", 9, 32],
    ["tabSize", "Tab width", 1, 8],
    ["lineNumbers", "Line numbers"],
    ["wordWrap", "Word wrap"],
    ["minimap", "Minimap"],
  ],
  Kubernetes: [
    ["autoRefresh", "Watch resources and refresh automatically"],
    ["logWrap", "Wrap logs"],
    ["logTimestamps", "Show log timestamps"],
    ["logTail", "Initial log lines", 1, 5000],
  ],
  Marketplace: [["catalogPath", "Local catalog path"]],
  Personalization: [],
  Proxy: [
    ["proxy", "HTTPS proxy"],
    ["allowUntrustedCAs", "Allow untrusted certificate authorities (unsafe)"],
  ],
  Terminal: [
    ["shell", "Local shell"],
    ["terminalFont", "Font family"],
    ["terminalSize", "Font size", 9, 32],
    ["copyOnSelect", "Copy on select"],
  ],
  Extensions: [["showExtensionUI", "Allow sandboxed extension interfaces"]],
};
const Themes = observer(function Themes() {
  const p = d.prefs;
  const custom = d.themes.filter((t) => !Object.hasOwn(palette, t.name));
  const selected = d.themes.find((t) => t.name === p.theme);
  const options = [
    ...Object.entries(palette).map(([name, [title, background, panel, accent]]) => ({
      name,
      title,
      colors: { background, panel, accent },
    })),
    ...custom,
  ];
  const [text, input] = useState("");
  const exportTheme = () =>
    selected?.raw_yaml ||
    stringify({
      apiVersion: "freelens.app/v1",
      kind: "Theme",
      metadata: { name: p.theme + "-copy" },
      spec: {
        title: (selected?.title ?? p.theme) + " copy",
        dark: !d.light,
        colors: selected?.colors ?? options.find((x) => x.name === p.theme)?.colors,
      },
    });
  return (
    <>
      <div className="themes">
        {options.map((t) => (
          <button
            key={t.name}
            className={t.name === p.theme ? "current" : ""}
            onClick={() =>
              d.set({ theme: t.name, accent: "", variant: "dark" in t && !t.dark ? "light" : "dark" })
            }
          >
            <span style={{ background: t.colors?.background, borderColor: t.colors?.accent }}>
              <i style={{ background: t.colors?.accent }} />
            </span>
            {t.title || t.name}
          </button>
        ))}
      </div>
      <div className="tools">
        <button className="btn" onClick={d.themeToggle}>
          {d.light ? "Light" : "Dark"} variant
        </button>
        <label>
          Accent{" "}
          <input
            type="color"
            value={p.accent || "#83a4ff"}
            onChange={(e) => d.set({ accent: e.target.value })}
          />
        </label>
        <button onClick={() => d.set({ accent: "" })}>Reset accent</button>
        <button className="btn" onClick={() => download(p.theme + ".yaml", exportTheme())}>
          Export theme
        </button>
        <button onClick={() => input(exportTheme())}>Duplicate</button>
        {custom.some((x) => x.name === p.theme) && (
          <button
            className="danger"
            onClick={() =>
              invoke("theme_delete", { name: p.theme })
                .then(() => {
                  d.set({ theme: "freelens" });
                  void d.loadThemes();
                })
                .catch(fail)
            }
          >
            Delete theme
          </button>
        )}
      </div>
      <textarea
        className="full"
        placeholder="Paste a Theme YAML document"
        value={text}
        onChange={(e) => input(e.target.value)}
      />
      <button
        className="btn"
        disabled={!text.trim()}
        onClick={() =>
          invoke<Theme>("theme_save", { yaml: text })
            .then((t) => {
              void d.loadThemes();
              d.set({ theme: t.name, variant: t.dark ? "dark" : "light", accent: "" });
              input("");
            })
            .catch(fail)
        }
      >
        Import theme
      </button>
    </>
  );
});
export const PreferencesView = observer(function PreferencesView() {
  const section = d.prefsSection;
  const choose = (key: string) => d.setPrefsSection(key);
  const p = d.prefs;
  return (
    <div className="page">
      <div className="heading">
        <h1>Preferences</h1>
        <small>{d.error || "Changes save automatically on this device."}</small>
      </div>
      <div className="settings">
        <div>
          {Object.keys(sections).map((key) => (
            <button key={key} className={section === key ? "current" : ""} onClick={() => choose(key)}>
              {key}
            </button>
          ))}
        </div>
        <div className="panel">
          <h2>{section}</h2>
          {sections[section].map(([key, title, min, max]) => {
            const v = p[key];
            return (
              <label className="setting" key={key}>
                {title}
                {typeof v === "boolean" ? (
                  <input
                    type="checkbox"
                    checked={v}
                    onChange={() => {
                      d.set({ [key]: !v });
                      if (key === "autoRefresh") store.setAutoRefresh(!v);
                    }}
                  />
                ) : typeof v === "number" ? (
                  <input
                    key={section}
                    type="number"
                    min={min}
                    max={max}
                    defaultValue={v}
                    onBlur={(e) => {
                      if (e.target.value && e.target.validity.valid) d.set({ [key]: +e.target.value });
                      else e.target.value = String(v);
                    }}
                  />
                ) : (
                  <input value={String(v)} onChange={(e) => d.set({ [key]: e.target.value })} />
                )}
              </label>
            );
          })}
          {section === "Personalization" && <Themes />}
          {section === "App" && (
            <>
              <h3>Hotbar</h3>
              <div className="tools">
                {p.hotbar.map((x, i) => (
                  <button className="chip" key={x} onClick={() => d.toggle("hotbar", x)}>
                    F{i < 4 ? i + 1 : i + 2} · {label(x)} ×
                  </button>
                ))}
                <select
                  aria-label="Add hotbar view"
                  disabled={p.hotbar.length >= 11}
                  value=""
                  onChange={(e) => d.toggle("hotbar", e.target.value as (typeof routes)[number])}
                >
                  <option value="">Add view…</option>
                  {routes
                    .filter((x) => !p.hotbar.includes(x))
                    .map((x) => (
                      <option key={x} value={x}>
                        {label(x)}
                      </option>
                    ))}
                </select>
              </div>
              <p>Ctrl/⌘ K opens commands. F5 refreshes the current scope.</p>
              <p>
                <button className="link" onClick={() => choose("Updates")}>
                  About &amp; updates · v{store.appVersion || store.updateInfo?.current_version || "—"}
                </button>
              </p>
            </>
          )}
          {section === "Updates" && (
            <>
              <p>
                Current version: <strong>v{store.appVersion || store.updateInfo?.current_version || "—"}</strong>
              </p>
              <div className="tools">
                <button
                  className="btn btn-primary"
                  disabled={store.updateState === "checking" || store.updateState === "installing"}
                  onClick={() => void store.checkForUpdates()}
                >
                  {store.updateState === "checking" ? "Checking…" : "Check for updates"}
                </button>
                {store.updateState === "available" && (
                  <button className="btn" onClick={() => void store.installUpdate()}>
                    Install {store.updateInfo?.version ?? "update"}
                  </button>
                )}
                {store.updateState === "installing" && <span>Downloading and verifying update…</span>}
                {store.updateState === "installed" && (
                  <button className="btn" onClick={() => void store.restartForUpdate()}>
                    Restart now
                  </button>
                )}
                {store.updateState === "available" && store.updateInfo?.version && (
                  <span>Update v{store.updateInfo.version} ready</span>
                )}
              </div>
              {store.updateState === "current" && <p>You are running the latest version.</p>}
              {store.updateState === "available" && store.updateInfo?.version && (
                <p>
                  Version {store.updateInfo.version} is available
                  {store.updateInfo.date ? ` (${store.updateInfo.date})` : ""}.
                  {store.updateInfo.body ? ` ${store.updateInfo.body}` : ""}
                </p>
              )}
              {store.updateState === "installed" && <p>Update installed. Restart the app to finish applying it.</p>}
              {store.updateError && <p className="error-text">{store.updateError}</p>}
              <p className="subtle">
                Updates are checked once on startup from GitHub Releases and are signature-verified before
                install. On Windows the installer may close the app; finish or save open dock drafts first.
              </p>
            </>
          )}
          {section === "Proxy" && (
            <p>
              Stored for host integrations. Connections use the transport settings supported by the host.
              Avoid embedding credentials in URLs.
            </p>
          )}
          {section === "Terminal" && <p>Font and shell changes apply to new sessions.</p>}
          {section === "Extensions" && (
            <button className="link" onClick={() => store.setView("extensions")}>
              Manage installed packages and permissions
            </button>
          )}
        </div>
      </div>
    </div>
  );
});
