import { useEffect, useState } from "react";
import { observer } from "mobx-react";
import type { PluginManifest } from "../api";
import { store } from "../store";
import { matchesText } from "../format";
import { Badge } from "./Badge";
import { EmptyState, LoadingState } from "./StateViews";

function initialValues(plugin: PluginManifest): Record<string, string> {
  const values: Record<string, string> = {};
  for (const placeholder of plugin.placeholders) {
    values[placeholder.name] = placeholder.default ?? "";
  }
  return values;
}

function previewArgs(manifest: PluginManifest, values: Record<string, string>): string[] {
  const resolved = new Map<string, string>();
  for (const placeholder of manifest.placeholders) {
    const raw = values[placeholder.name] ?? "";
    const value = raw !== "" ? raw : (placeholder.default ?? "");
    resolved.set(placeholder.name, value);
  }
  return manifest.args.map((arg) =>
    arg.replace(/\{([A-Za-z_][A-Za-z0-9_]*)\}/g, (match, name: string) => {
      const resolvedValue = resolved.get(name);
      return resolvedValue !== undefined ? resolvedValue : match;
    }),
  );
}

export const PluginsView = observer(function PluginsView() {
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [values, setValues] = useState<Record<string, string>>({});
  const [confirmed, setConfirmed] = useState(false);

  const plugins = store.plugins;
  const selected = plugins.find((plugin) => plugin.name === selectedName) ?? null;

  const choose = (plugin: PluginManifest) => {
    setSelectedName(plugin.name);
    setValues(initialValues(plugin));
    setConfirmed(false);
    store.clearPluginResult();
  };

  useEffect(() => {
    if (plugins.length === 0) return;
    if (!selectedName || !plugins.some((plugin) => plugin.name === selectedName)) {
      const first = plugins[0];
      setSelectedName(first.name);
      setValues(initialValues(first));
      setConfirmed(false);
      store.clearPluginResult();
    }
  }, [plugins, selectedName]);

  const filtered = plugins.filter((plugin) =>
    matchesText(
      [
        plugin.name,
        plugin.description,
        plugin.command,
        plugin.risk,
        ...plugin.args,
        ...plugin.placeholders.map((placeholder) => placeholder.name),
      ],
      store.search,
    ),
  );

  const needsConfirm = selected?.risk === "mutating";
  const preview = selected ? previewArgs(selected, values) : [];
  const missingRequired = selected
    ? selected.placeholders
        .filter(
          (placeholder) =>
            placeholder.required &&
            (values[placeholder.name] ?? "") === "" &&
            (placeholder.default ?? "") === "",
        )
        .map((placeholder) => placeholder.name)
    : [];
  const running = store.pluginRunning;

  const runSelected = async () => {
    if (!selected || running) return;
    if (missingRequired.length > 0) return;
    if (selected.risk === "mutating" && !confirmed) return;
    const args: Record<string, string> = {};
    for (const placeholder of selected.placeholders) {
      const value = values[placeholder.name] ?? "";
      if (value !== "") args[placeholder.name] = value;
    }
    const confirmValue = selected.risk === "mutating" ? confirmed : false;
    await store.runPlugin(selected.name, args, confirmValue);
    setConfirmed(false);
  };

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title-row">
          <h1>Plugins</h1>
          <span className="count-pill">
            {filtered.length}
            {filtered.length !== plugins.length ? ` / ${plugins.length}` : ""}
          </span>
          <span className="scope-note" title="Command plugins run local programs as your user; Lens/Freelens npm extensions require porting">
            Declarative CLI/TUI plugin manifests · shell-free argv execution with timeout
          </span>
          {store.pluginsLoading ? <span className="loading-inline">Loading…</span> : null}
        </div>
        <div className="view-tools">
          <input
            className="search-input"
            type="search"
            value={store.search}
            onChange={(event) => store.setSearch(event.target.value)}
            placeholder="Search plugins…"
            aria-label="Search plugins"
          />
          <button
            className="btn"
            onClick={() => void store.refreshCurrentView()}
            disabled={store.pluginsLoading}
          >
            ⟳ Refresh
          </button>
        </div>
      </div>

      <div className="insight-scroll">
      {store.pluginsError && !store.pluginsLoading ? (
        <div className="alert alert-error" role="alert">
          {store.pluginsError}
        </div>
      ) : null}
      {store.pluginsLoading && plugins.length === 0 ? (
        <LoadingState label="Loading plugin manifests…" />
      ) : null}
      {!store.pluginsLoading && !store.pluginsError && plugins.length === 0 ? (
        <EmptyState
          title="No plugins installed"
          hint="Plugin manifests live in $FREELENS_PLUGINS_DIR, $XDG_DATA_HOME/freelens/plugins or ~/.local/share/freelens/plugins (*.json/*.yaml)."
        />
      ) : null}
      {plugins.length > 0 && filtered.length === 0 ? (
        <EmptyState title="No matches" hint={`No plugins match "${store.search}".`} />
      ) : null}
      {filtered.length > 0 ? (
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: "18%" }}>Name</th>
                <th style={{ width: "95px" }}>Risk</th>
                <th style={{ width: "18%" }}>Command</th>
                <th style={{ width: "12%" }}>Timeout</th>
                <th>Description</th>
              </tr>
            </thead>
            <tbody>
              {filtered.map((plugin) => (
                <tr
                  key={plugin.name}
                  className={selected?.name === plugin.name ? "selected" : ""}
                  onClick={() => choose(plugin)}
                >
                  <td className="cell-name">{plugin.name}</td>
                  <td>
                    <Badge tone={plugin.risk === "mutating" ? "bad" : "ok"}>{plugin.risk}</Badge>
                  </td>
                  <td className="mono" title={plugin.command}>
                    {plugin.command}
                  </td>
                  <td>{plugin.timeout_seconds ? `${plugin.timeout_seconds}s` : "30s default"}</td>
                  <td className="wrap-cell">{plugin.description}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}

      {selected ? (
        <div className="plugin-detail">
          <div className="section-card">
            <div className="section-card-header">
              <span>
                Run · {selected.name}{" "}
                <Badge tone={selected.risk === "mutating" ? "bad" : "ok"}>{selected.risk}</Badge>
              </span>
              {selected.output ? <span className="form-hint">output: {selected.output}</span> : null}
            </div>
            <div className="section-card-body">
              <p className="confirm-text">{selected.description}</p>
              <div className="form-grid plugin-form">
                {selected.placeholders.length === 0 ? (
                  <div className="hint-line span-2">This plugin has no placeholders.</div>
                ) : (
                  selected.placeholders.map((placeholder) => (
                    <label key={placeholder.name} className="form-field">
                      <span className="form-label">
                        {placeholder.name}
                        {placeholder.required ? " *" : ""}
                      </span>
                      <input
                        type="text"
                        value={values[placeholder.name] ?? ""}
                        onChange={(event) =>
                          setValues((current) => ({
                            ...current,
                            [placeholder.name]: event.target.value,
                          }))
                        }
                        placeholder={
                          placeholder.default ?? (placeholder.required ? "required" : "optional")
                        }
                        disabled={running}
                      />
                      {placeholder.description || placeholder.default ? (
                        <span className="form-hint">
                          {placeholder.description ?? ""}
                          {placeholder.default ? ` (default: ${placeholder.default})` : ""}
                        </span>
                      ) : null}
                    </label>
                  ))
                )}
              </div>

              <div className="plugin-preview">
                <div className="form-label">Command / args preview (shell-free)</div>
                <pre className="code-block plugin-preview-block">
                  {[selected.command, ...preview.map((arg) => JSON.stringify(arg))].join(" ")}
                </pre>
                {preview.length > 0 ? (
                  <ol className="plugin-argv-list">
                    {preview.map((arg, index) => (
                      <li key={index}>
                        <span className="mono">{JSON.stringify(arg)}</span>
                      </li>
                    ))}
                  </ol>
                ) : null}
                <div className="hint-line">
                  No shell is invoked: <code>Command::new(command).args(argv)</code> receives each
                  argument literally (spaces and shell metacharacters are never split or
                  re-expanded), with a {selected.timeout_seconds ?? 30}s timeout and 1 MiB per-stream
                  output cap.
                </div>
              </div>

              {missingRequired.length > 0 ? (
                <div className="alert alert-warn">
                  Missing required placeholder(s): {missingRequired.join(", ")}
                </div>
              ) : null}

              {needsConfirm ? (
                <label className="check-row plugin-confirm">
                  <input
                    type="checkbox"
                    checked={confirmed}
                    onChange={(event) => setConfirmed(event.target.checked)}
                    disabled={running}
                  />
                  <span>
                    I understand this plugin is classified as <strong>mutating</strong> and confirm
                    running it.
                  </span>
                </label>
              ) : null}

              <div className="plugin-run-row">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => void runSelected()}
                  disabled={
                    running ||
                    missingRequired.length > 0 ||
                    (needsConfirm && !confirmed)
                  }
                >
                  {running ? "Running…" : needsConfirm ? "Confirm & Run" : "Run"}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => store.clearPluginResult()}
                  disabled={running}
                >
                  Clear result
                </button>
              </div>

              {store.pluginError ? (
                <div className="alert alert-error" role="alert">
                  {store.pluginError}
                </div>
              ) : null}
            </div>
          </div>

          {store.pluginResult ? (
            <div className="section-card plugin-result">
              <div className="section-card-header">
                <span>Result · {store.pluginResultName ?? selected.name}</span>
                <div className="badge-row">
                  <Badge
                    tone={
                      store.pluginResult.timed_out
                        ? "bad"
                        : store.pluginResult.exit_code === 0
                          ? "ok"
                          : "warn"
                    }
                  >
                    exit code:{" "}
                    {store.pluginResult.exit_code === null
                      ? "none"
                      : store.pluginResult.exit_code}
                  </Badge>
                  {store.pluginResult.timed_out ? <Badge tone="bad">timed out</Badge> : null}
                  {store.pluginResult.truncated ? (
                    <Badge tone="warn">
                      truncated · {store.pluginResult.omitted_bytes} bytes omitted
                    </Badge>
                  ) : (
                    <Badge tone="muted">not truncated</Badge>
                  )}
                </div>
              </div>
              <div className="section-card-body">
                <h3>stdout</h3>
                <pre className="code-block log-block">
                  {store.pluginResult.stdout !== "" ? store.pluginResult.stdout : "(empty)"}
                </pre>
                <h3>stderr</h3>
                <pre className="code-block log-block">
                  {store.pluginResult.stderr !== "" ? store.pluginResult.stderr : "(empty)"}
                </pre>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}
      </div>
    </section>
  );
});
