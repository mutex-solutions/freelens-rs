/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useRef, useState } from "react";
import { observer } from "mobx-react";
import { runInAction } from "mobx";
import { ArrowUpRight, Cloud, Star } from "lucide-react";
import {
  invoke,
  apiAssistantLlmPrepare,
  apiAssistantLlmSend,
  apiKubeconfigAdd,
  apiKubeconfigList,
  apiKubeconfigNotices,
  errorMessage,
  isTauriRuntime,
  type LlmPreview,
  type LlmSendResult,
  type SavedKubeconfig,
  type ResourceSummary,
} from "../api";
import { store as s } from "../store";
import { desk as d, label } from "../workspace";
import { fail, useQuery, copy } from "../live";
import { KIND_QUERY_BY_KIND } from "../views";
import { newYaml } from "./TopBar";
import { Fields } from "./Inspect";
import { Markdown } from "./Markdown";

const DEMO_KUBECONFIG = `apiVersion: v1
kind: Config
current-context: demo-attached
clusters:
- name: demo-attached
  cluster:
    server: https://attached.example.invalid:6443
users:
- name: demo-user
  user:
    token: demo-placeholder
contexts:
- name: demo-attached
  context:
    cluster: demo-attached
    user: demo-user
    namespace: default
`;

export const Catalog = observer(function Catalog() {
  const [show, toggle] = useState(false);
  const [mode, setMode] = useState<"file" | "paste">("file");
  const [fileName, setFileName] = useState("");
  const [fileYaml, setFileYaml] = useState("");
  const [pasteYaml, setPasteYaml] = useState("");
  const [pasteName, setPasteName] = useState("");
  const [busy, setBusy] = useState(false);
  const [addError, setAddError] = useState("");
  const [addNotice, setAddNotice] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);
  const readSeq = useRef(0);
  const saved = useQuery(() => apiKubeconfigList(), [d.refresh]);
  const notices = useQuery(() => apiKubeconfigNotices(), [d.refresh]);
  const p = d.prefs;
  const order = (n: string) =>
    p.starred.includes(n) ? -1 : p.recent.includes(n) ? p.recent.indexOf(n) : 100;

  const readFile = async (file: File | undefined) => {
    const seq = ++readSeq.current;
    setAddError("");
    setAddNotice("");
    setFileName("");
    setFileYaml("");
    if (!file) return;
    if (file.size > 512 * 1024) {
      setAddError("Kubeconfig file is too large (limit 512 KB).");
      return;
    }
    try {
      const text = await file.text();
      if (seq !== readSeq.current) return;
      setFileName(file.name);
      setFileYaml(text);
    } catch {
      if (seq === readSeq.current) setAddError("Could not read the selected file.");
    }
  };

  const attach = async () => {
    if (busy) return;
    setBusy(true);
    setAddError("");
    setAddNotice("");
    try {
      const demo = !isTauriRuntime();
      const yaml = demo
        ? DEMO_KUBECONFIG
        : mode === "file"
          ? fileYaml
          : pasteYaml;
      const filename = demo
        ? "demo-kubeconfig.yaml"
        : mode === "file"
          ? fileName || null
          : pasteName.trim() || null;
      if (!yaml.trim()) {
        setAddError(mode === "file" ? "Choose a kubeconfig file first." : "Paste kubeconfig YAML first.");
        return;
      }
      const result = await apiKubeconfigAdd(yaml, filename);
      const names = result.contexts
        .map((context) => context.display_name || context.name)
        .join(", ");
      setAddNotice(
        `Attached ${result.contexts.length} context${result.contexts.length === 1 ? "" : "s"} from ${result.name}${names ? ` (${names})` : ""}. A private copy is stored in Freelens; your original file and kubectl settings are unchanged.`,
      );
      setFileYaml("");
      setFileName("");
      setPasteYaml("");
      setPasteName("");
      if (fileInput.current) fileInput.current.value = "";
      toggle(false);
      await s.refreshContexts(true);
      saved.reload();
      notices.reload();
    } catch (err) {
      setAddError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const removeFile = async (file: SavedKubeconfig) => {
    const aliases = file.contexts.map((context) => context.name);
    const shortId = file.id.slice(0, 6);
    const message = `Remove attached kubeconfig "${file.name}" [${shortId}] from Freelens? This deletes the private Freelens copy and its ${aliases.length} context${aliases.length === 1 ? "" : "s"}. Your original file is untouched. Running port forwards on these contexts will be stopped and open tools/approvals using them will be closed.`;
    if (!window.confirm(message)) return;
    const ok = await s.removeManagedKubeconfig(file.id, aliases);
    if (ok) {
      s.showToast(`Removed attached kubeconfig ${file.name} from Freelens`, "info");
      saved.reload();
      notices.reload();
    }
  };

  return (
    <div className="page">
      <div className="row heading">
        <div>
          <h1>Cluster catalog</h1>
          <small>
            {s.contexts.length} available contexts · Agent bridge: {s.bridgeLabel}
          </small>
        </div>
        <button
          className="btn btn-primary"
          onClick={() => {
            setAddError("");
            toggle(!show);
          }}
        >
          Add kubeconfig
        </button>
      </div>
      {notices.data?.map((notice, index) => (
        <p key={index} className="alert alert-warn">
          {notice}
        </p>
      ))}
      {addNotice ? <p className="alert alert-ok">{addNotice}</p> : null}
      {show && (
        <form
          className="panel kubeconfig-import"
          onSubmit={(event) => {
            event.preventDefault();
            void attach();
          }}
          onDragOver={(event) => event.preventDefault()}
          onDrop={(event) => {
            event.preventDefault();
            if (!isTauriRuntime()) return;
            void readFile(event.dataTransfer.files?.[0]);
          }}
        >
          <div className="row">
            <h2>Attach kubeconfig</h2>
            {isTauriRuntime() ? (
              <div className="tools">
                <button
                  type="button"
                  className={"chip " + (mode === "file" ? "current" : "")}
                  onClick={() => {
                    setMode("file");
                    setAddError("");
                  }}
                >
                  Upload file
                </button>
                <button
                  type="button"
                  className={"chip " + (mode === "paste" ? "current" : "")}
                  onClick={() => {
                    setMode("paste");
                    setAddError("");
                  }}
                >
                  Paste YAML
                </button>
              </div>
            ) : null}
          </div>
          <p className="hint-line">
            Import a private copy into Freelens. Your original file and kubectl settings won’t change.
            Reimport to update. Only import trusted files: authentication plugins can run local programs.
            Attached contexts appear in the catalog and context picker; remove the Freelens copy at any time
            without touching the original. Sections marked relative paths must be converted to embedded or
            absolute paths before importing.
          </p>
          {!isTauriRuntime() ? (
            <p className="hint-line">Browser demo: uses a sample only. Do not enter real credentials.</p>
          ) : mode === "file" ? (
            <div className="kubeconfig-drop">
              <input
                ref={fileInput}
                className="hidden-file-input"
                type="file"
                aria-label="Choose kubeconfig file"
                onChange={(event) => {
                  void readFile(event.target.files?.[0]);
                }}
              />
              <button type="button" className="btn" onClick={() => fileInput.current?.click()}>
                Choose kubeconfig file…
              </button>
              <span className="subtle">
                {fileName ? (
                  <>
                    <strong>{fileName}</strong> · {Math.max(1, Math.ceil(fileYaml.length / 1024))} KB selected
                  </>
                ) : (
                  "or drag & drop a kubeconfig file here"
                )}
              </span>
            </div>
          ) : (
            <>
              <input
                className="search-input"
                value={pasteName}
                onChange={(event) => setPasteName(event.target.value)}
                placeholder="Optional label, e.g. prod.yaml"
                aria-label="Kubeconfig filename label"
              />
              <textarea
                className="full"
                rows={6}
                autoComplete="off"
                spellCheck={false}
                placeholder="Paste kubeconfig YAML"
                value={pasteYaml}
                onChange={(event) => setPasteYaml(event.target.value)}
              />
            </>
          )}
          {addError ? (
            <div className="alert alert-error" role="alert">
              {addError}
            </div>
          ) : null}
          <div className="tools">
            <button
              disabled={busy || (isTauriRuntime() && (mode === "file" ? !fileYaml.trim() : !pasteYaml.trim()))}
              className="btn btn-primary"
            >
              {busy ? "Attaching…" : isTauriRuntime() ? "Attach kubeconfig" : "Simulate attach"}
            </button>
            <button type="button" className="btn" onClick={() => toggle(false)} disabled={busy}>
              Cancel
            </button>
          </div>
        </form>
      )}
      {s.overviewError && <p className="alert alert-warn">{s.overviewError}</p>}
      <div className="cards">
        {s.contexts
          .slice()
          .sort((a, b) => order(a.name) - order(b.name))
          .map((c) => {
            const star = p.starred.includes(c.name);
            const active = c.name === s.selectedContext;
            const display = c.display_name?.trim() || c.name;
            const shortId = /^fl-managed-([0-9a-f]{12})-/.exec(c.name)?.[1].slice(0, 6);
            const stateText = active
              ? s.connection === "connected"
                ? "Active · Connected"
                : s.connection === "error"
                  ? "Active · Error"
                  : "Active · Connecting…"
              : p.recent.includes(c.name)
                ? "Recent"
                : star
                  ? "Pinned"
                  : "";
            return (
              <section className={"panel context-card" + (active ? " active" : "")} key={c.name}>
                <button
                  className="context-card-hit"
                  aria-label={`Open context ${display}`}
                  onClick={() => s.openContext(c.name)}
                />
                <div className="context-card-body">
                  <div className="row">
                    <Cloud />
                    <h2>{display}</h2>
                  </div>
                  <p>
                    {c.user} · {c.namespace || "default"}
                  </p>
                  <small>{c.server || c.cluster}</small>
                  {c.managed ? (
                    <small className="context-source">
                      Attached from {c.source || "kubeconfig"}
                      {shortId ? ` [${shortId}]` : ""} · private copy in Freelens
                    </small>
                  ) : null}
                  <div className="row">
                    <span className="link">
                      Open context <ArrowUpRight />
                    </span>
                    <small>{stateText}</small>
                  </div>
                </div>
                <button
                  className="pin context-pin"
                  aria-pressed={star}
                  aria-label={star ? `Unpin ${display}` : `Pin ${display} to sidebar and context picker`}
                  title={star ? "Unpin context" : "Pin context to sidebar and context picker"}
                  onClick={() =>
                    d.set({
                      starred: star ? p.starred.filter((x) => x !== c.name) : [...p.starred, c.name],
                    })
                  }
                >
                  <Star fill={star ? "currentColor" : "none"} />
                </button>
              </section>
            );
          })}
      </div>
      {(saved.data?.length ?? 0) > 0 ? (
        <section className="attached-kubeconfigs">
          <h2>Attached kubeconfigs</h2>
          <p className="hint-line">
            Private copies managed by Freelens. Your original files and kubectl config are unchanged.
            Remove from Freelens only deletes the private copy.
          </p>
          {saved.error ? (
            <div className="alert alert-error" role="alert">
              {saved.error}
            </div>
          ) : null}
          <div className="attached-list">
            {saved.data?.map((file) => (
              <div className="panel attached-file" key={file.id}>
                <div className="row">
                  <div>
                    <strong>{file.name}</strong>{" "}
                    <span className="subtle">[{file.id.slice(0, 6)}]</span>
                    <small className="subtle">
                      {file.error
                        ? "disabled — remove and re-import"
                        : `${file.contexts.length} context${file.contexts.length === 1 ? "" : "s"}`}
                    </small>
                  </div>
                  <button
                    type="button"
                    className="btn btn-danger btn-small"
                    onClick={() => void removeFile(file)}
                  >
                    Remove from Freelens
                  </button>
                </div>
                {file.error ? (
                  <p className="hint-line">{file.error}</p>
                ) : (
                  <div className="tools">
                    {file.contexts.map((context) => (
                      <button
                        type="button"
                        className="btn btn-small"
                        key={context.name}
                        title={context.name}
                        onClick={() => s.openContext(context.name)}
                      >
                        Open {context.display_name || context.name}
                      </button>
                    ))}
                  </div>
                )}
              </div>
            ))}
          </div>
        </section>
      ) : saved.error ? (
        <div className="alert alert-error" role="alert">
          {saved.error}
        </div>
      ) : null}
      <div className="tools">
        {(["templates", "approvals", "preferences", "assistant"] as const).map((id) => (
          <button className="btn" key={id} onClick={() => s.setView(id)}>
            {label(id)}
          </button>
        ))}
      </div>
    </div>
  );
});
type Template = { id: string; name: string; category: string; description: string; yaml: string };
export const Templates = observer(function Templates() {
  const { data, error, busy, reload } = useQuery(() => invoke<Template[]>("templates_list"), [d.refresh]);
  const [q, search] = useState("");
  const [category, set] = useState("");
  const templates = (data ?? []).filter(
    (x) =>
      (!category || x.category === category) &&
      `${x.name} ${x.description}`.toLowerCase().includes(q.toLowerCase()),
  );
  return (
    <div className="page">
      <div className="row heading">
        <h1>Create resource</h1>
        <button className="btn btn-primary" onClick={newYaml}>
          Blank manifest
        </button>
      </div>
      <div className="tools">
        <input
          type="search"
          placeholder="Search templates"
          value={q}
          onChange={(e) => search(e.target.value)}
        />
        <select value={category} onChange={(e) => set(e.target.value)}>
          <option value="">All categories</option>
          {[...new Set(data?.map((x) => x.category))].map((x) => (
            <option key={x}>{x}</option>
          ))}
        </select>
      </div>
      {busy
        ? "Loading templates…"
        : error ||
          (!templates.length ? (
            "No matching templates"
          ) : (
            <div className="cards">
              {templates.map((t) => (
                <section key={t.id} className="panel">
                  <small>{t.category}</small>
                  <h2>{t.name}</h2>
                  <p>{t.description}</p>
                  <div className="tools">
                    <button
                      className="link"
                      onClick={() => d.open({ type: "yaml", title: t.name, text: t.yaml })}
                    >
                      Use template <ArrowUpRight />
                    </button>
                    {(t.id.startsWith("user:") || t.category === "Custom") && (
                      <button
                        className="danger"
                        onClick={() => invoke("template_delete", { name: t.id }).then(reload).catch(fail)}
                      >
                        Delete
                      </button>
                    )}
                  </div>
                </section>
              ))}
            </div>
          ))}
    </div>
  );
});
type Answer = {
  title: string;
  summary: ResourceSummary | string;
  facts: string[];
  observations: string[];
  events: ResourceSummary[];
  logs_excerpt: string;
  prompt: string;
  suggested_actions: string[];
};
type ChatTurn = {
  id: number;
  question: string;
  target?: ResourceSummary | null;
  loading: boolean;
  answer?: Answer;
  result?: LlmSendResult;
  preview?: LlmPreview;
  error?: string;
  review?: boolean;
};

export const Assistant = observer(function Assistant() {
  const [question, setQuestion] = useState("");
  const [turns, setTurns] = useState<ChatTurn[]>([]);
  const [busy, setBusy] = useState(false);
  const [includeEvents, setIncludeEvents] = useState(false);
  const [includeLogs, setIncludeLogs] = useState(false);
  const [includeIds, setIncludeIds] = useState(false);
  const [reviewFirst, setReviewFirst] = useState(false);
  const turnSeq = useRef(0);
  const context = s.selectedContext;
  const target = d.assistantItem;
  const mode = d.prefs.assistantMode;
  const endpoint = d.prefs.assistantEndpoint.trim();
  const model = d.prefs.assistantModel.trim();
  const allowInsecureHttp = d.prefs.assistantAllowInsecureHttp;

  useEffect(() => {
    void s.refreshLlmKeyStatus(endpoint || null, allowInsecureHttp);
  }, [endpoint, allowInsecureHttp]);

  if (!d.prefs.assistant)
    return (
      <div className="page">
        Assistant is disabled.{" "}
        <button className="link" onClick={() => s.setView("preferences")}>
          Enable in Preferences → App
        </button>
      </div>
    );

  const updateTurn = (id: number, patch: Partial<ChatTurn>) =>
    setTurns((previous) =>
      previous.map((turn) => (turn.id === id ? { ...turn, ...patch } : turn)),
    );

  const targetKindQuery = (item: ResourceSummary) =>
    KIND_QUERY_BY_KIND[item.kind] ?? item.kind;

  const sendPrepared = async (turnId: number, preview: LlmPreview) => {
    updateTurn(turnId, { loading: true, review: false, error: undefined });
    try {
      const result = await apiAssistantLlmSend(
        preview.chat_url,
        preview.model,
        preview.payload,
        allowInsecureHttp,
      );
      updateTurn(turnId, { loading: false, result, preview });
    } catch (err) {
      updateTurn(turnId, { loading: false, error: errorMessage(err), preview });
    }
  };

  const send = async (forcedQuestion?: string) => {
    const q = (forcedQuestion ?? question).trim();
    if (!q || busy) return;
    const targetSnapshot = target ? { ...target } : null;
    const id = ++turnSeq.current;
    setTurns((previous) => [
      ...previous,
      { id, question: q, target: targetSnapshot, loading: true },
    ]);
    setQuestion("");
    setBusy(true);
    try {
      if (mode === "openai") {
        if (!endpoint || !model)
          throw new Error("Configure an LLM endpoint and model in Preferences → Assistant first.");
        const prepared = await apiAssistantLlmPrepare({
          context: context || null,
          kind: targetSnapshot ? targetKindQuery(targetSnapshot) : "",
          name: targetSnapshot?.name ?? "",
          namespace: targetSnapshot?.namespace ?? "",
          question: q,
          endpoint,
          model,
          includeEvents,
          includeLogs,
          includeIdentifiers: includeIds,
          allowInsecureHttp,
        });
        if (reviewFirst) {
          updateTurn(id, { loading: false, preview: prepared, review: true });
          return;
        }
        await sendPrepared(id, prepared);
      } else {
        const answer = targetSnapshot
          ? await invoke<Answer>("assistant_context", {
              context: context || null,
              kind: targetKindQuery(targetSnapshot),
              namespace: targetSnapshot.namespace ?? "default",
              name: targetSnapshot.name,
              question: q,
            })
          : await invoke<Answer>("assistant_cluster_context", {
              context: context || null,
              question: q,
            });
        updateTurn(id, { loading: false, answer });
      }
    } catch (err) {
      updateTurn(id, { loading: false, error: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="page assistant-chat">
      <div className="row heading assistant-heading">
        <div>
          <h1>Assistant</h1>
          <small>
            {mode === "openai"
              ? `Model ${model || "not configured"} · ${endpoint || "endpoint not configured"} · read-only evidence only; the model cannot run commands, approve plans, or delete/write cluster resources.`
              : "Local only — reads your cluster; no AI model connected. No commands, deletes or writes are executed."}
          </small>
        </div>
        <button
          className="btn"
          onClick={() => {
            d.setPrefsSection("Assistant");
            s.setView("preferences");
          }}
        >
          Assistant settings
        </button>
      </div>

      <form
        className="panel assistant-composer"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        <div className="assistant-scope">
          <span>Scope:</span>
          {target ? (
            <span className="chip current">
              {target.kind} · {(target.namespace ? `${target.namespace}/` : "") + target.name}
            </span>
          ) : (
            <span className="chip">Cluster-wide</span>
          )}
          {target ? (
            <button
              type="button"
              className="link"
              onClick={() => {
                runInAction(() => {
                  d.assistantItem = null;
                });
              }}
            >
              Clear target (ask cluster-wide)
            </button>
          ) : (
            <small>Open a resource → Ask assistant to target a specific resource.</small>
          )}
        </div>
        <textarea
          className="full assistant-input"
          rows={3}
          aria-label="Ask the assistant"
          placeholder="Ask anything about your cluster or this resource… (Enter to send, Shift+Enter for newline)"
          value={question}
          onChange={(event) => setQuestion(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
              event.preventDefault();
              void send();
            }
          }}
        />
        <div className="tools assistant-actions">
          <button
            type="submit"
            className="btn btn-primary"
            disabled={busy || question.trim() === ""}
          >
            {busy ? "Thinking…" : "Send"}
          </button>
          <div className="assistant-quick">
            {[
              "What is unhealthy in my cluster?",
              "Show recent warning events",
              "Which nodes are not ready?",
            ].map((prompt) => (
              <button
                type="button"
                className="chip"
                key={prompt}
                disabled={busy}
                onClick={() => {
                  setQuestion(prompt);
                  void send(prompt);
                }}
              >
                {prompt}
              </button>
            ))}
          </div>
        </div>
        <details className="assistant-options">
          <summary>Context, privacy &amp; review</summary>
          <div className="tools">
            <label>
              <input
                type="checkbox"
                checked={includeEvents}
                onChange={(event) => setIncludeEvents(event.target.checked)}
              />
              Include warning events (opt-in)
            </label>
            <label>
              <input
                type="checkbox"
                checked={includeLogs}
                onChange={(event) => setIncludeLogs(event.target.checked)}
              />
              Include logs excerpt (opt-in)
            </label>
            <label>
              <input
                type="checkbox"
                checked={includeIds}
                onChange={(event) => setIncludeIds(event.target.checked)}
              />
              Include resource names/identifiers (opt-in)
            </label>
            {mode === "openai" ? (
              <label>
                <input
                  type="checkbox"
                  checked={reviewFirst}
                  onChange={(event) => setReviewFirst(event.target.checked)}
                />
                Review request before sending
              </label>
            ) : null}
          </div>
          <p className="hint-line">
            Evidence is read-only, allowlisted and redacted; Secrets and kubeconfig data are never sent.
            Identifiers, events and logs are off by default. The model has no tools: it returns text only,
            cannot approve plans and cannot delete or modify anything in Kubernetes. Every mutation still
            requires a separate plan and explicit approval.
          </p>
          {mode === "openai" && (!endpoint || !model) ? (
            <p className="hint-line">
              Configure a base URL and model in{" "}
              <button
                type="button"
                className="link"
                onClick={() => {
                  d.setPrefsSection("Assistant");
                  s.setView("preferences");
                }}
              >
                Preferences → Assistant
              </button>{" "}
              before asking.
            </p>
          ) : null}
        </details>
      </form>

      <div className="assistant-thread" aria-live="polite">
        {turns.length === 0 ? (
          <div className="panel assistant-empty">
            Ask a question above and press Enter — the assistant automatically gathers safe evidence and
            (when configured) returns a model answer in one step. Use the scope chip to target a specific
            resource, or clear it to ask cluster-wide.
          </div>
        ) : null}
        {turns.map((turn) => (
          <div className="assistant-turn" key={turn.id}>
            <div className="assistant-msg assistant-user">
              <div className="assistant-meta">
                You ·{" "}
                {turn.target
                  ? `${turn.target.kind} ${turn.target.namespace ? `${turn.target.namespace}/` : ""}${turn.target.name}`
                  : "Cluster-wide"}
              </div>
              <div>{turn.question}</div>
            </div>
            {turn.loading ? (
              <div className="assistant-msg assistant-bot">
                <span className="loading-inline">Collecting evidence &amp; thinking…</span>
              </div>
            ) : null}
            {turn.error ? (
              <div className="assistant-msg assistant-bot">
                <div className="alert alert-error" role="alert">
                  {turn.error}
                </div>
              </div>
            ) : null}
            {turn.preview && turn.preview.chat_url.startsWith("http://") ? (
              <div className="alert alert-warn">
                Unencrypted HTTP endpoint: prompts and any session API key are sent in cleartext on the
                network.
              </div>
            ) : null}
            {turn.review && turn.preview ? (
              <div className="assistant-msg assistant-bot assistant-review">
                <div className="assistant-meta">
                  Review before sending to {turn.preview.host} · {turn.preview.model}
                </div>
                <pre className="code-block">
                  {JSON.stringify(
                    {
                      url: turn.preview.chat_url,
                      model: turn.preview.model,
                      messages: turn.preview.messages,
                    },
                    null,
                    2,
                  )}
                </pre>
                <div className="tools">
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busy}
                    onClick={async () => {
                      if (busy) return;
                      setBusy(true);
                      await sendPrepared(turn.id, turn.preview!);
                      setBusy(false);
                    }}
                  >
                    Send to {turn.preview.host} · {turn.preview.model}
                  </button>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setTurns((previous) => previous.filter((item) => item.id !== turn.id))}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : null}
            {turn.preview && !turn.review ? (
              <details className="assistant-evidence">
                <summary>
                  Evidence sent to {turn.preview.host} · {turn.preview.model}
                </summary>
                <pre className="code-block">
                  {JSON.stringify(
                    {
                      url: turn.preview.chat_url,
                      model: turn.preview.model,
                      messages: turn.preview.messages,
                    },
                    null,
                    2,
                  )}
                </pre>
              </details>
            ) : null}
            {turn.result ? (
              <div className="assistant-msg assistant-bot">
                <div className="assistant-meta">
                  Assistant · {turn.result.model}
                  {turn.result.truncated ? " · response truncated" : ""} · untrusted AI output
                </div>
                <div className="assistant-answer">
                  <Markdown content={turn.result.content} />
                </div>
                <div className="tools">
                  <button
                    type="button"
                    className="btn btn-small"
                    onClick={() => copy(turn.result!.content)}
                  >
                    Copy answer
                  </button>
                </div>
                <p className="hint-line">
                  Verify suggestions against cluster state. Nothing here is executed automatically;
                  mutations still require a plan and approval.
                </p>
              </div>
            ) : null}
            {turn.answer ? (
              <div className="assistant-msg assistant-bot">
                <div className="assistant-meta">Local evidence · {turn.answer.title}</div>
                {typeof turn.answer.summary === "string" ? (
                  <p>{turn.answer.summary}</p>
                ) : (
                  <Fields
                    fields={{
                      status: turn.answer.summary?.status,
                      ready: turn.answer.summary?.ready,
                      age: turn.answer.summary?.age,
                    }}
                  />
                )}
                {[
                  ["Facts", turn.answer.facts],
                  ["Observations", turn.answer.observations],
                  ["Suggested actions", turn.answer.suggested_actions],
                ]
                  .filter(([, items]) => (items as string[]).length > 0)
                  .map(([title, items]) => (
                    <div key={String(title)}>
                      <h3>{title}</h3>
                      {(items as string[]).map((item, index) => (
                        <p key={index}>{item}</p>
                      ))}
                    </div>
                  ))}
                {turn.answer.events.length > 0 ? (
                  <>
                    <h3>Events</h3>
                    {turn.answer.events.map((event, index) => (
                      <p key={index}>
                        {event.columns?.message || event.name || JSON.stringify(event)}
                      </p>
                    ))}
                  </>
                ) : null}
                {turn.answer.logs_excerpt ? (
                  <>
                    <h3>Log excerpt</h3>
                    <pre className="code-block">{turn.answer.logs_excerpt}</pre>
                  </>
                ) : null}
                <div className="tools">
                  <button
                    type="button"
                    className="btn btn-small"
                    onClick={() => copy(turn.answer!.prompt)}
                  >
                    Copy prompt
                  </button>
                </div>
                <details>
                  <summary>Local evidence prompt</summary>
                  <pre className="code-block">{turn.answer.prompt}</pre>
                </details>
              </div>
            ) : null}
          </div>
        ))}
      </div>
    </div>
  );
});
