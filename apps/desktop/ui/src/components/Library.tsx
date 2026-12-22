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
  apiClusterOverview,
  errorMessage,
  isTauriRuntime,
  type ContextInfo,
  type LlmPreview,
  type LlmSendResult,
  type ResourceSummary,
} from "../api";
import { store as s } from "../store";
import { desk as d, label } from "../workspace";
import { fail, useQuery, copy } from "../live";
import { KIND_QUERY_BY_KIND } from "../views";
import { newYaml } from "./TopBar";
import { Fields } from "./Inspect";

type Saved = { contexts: ContextInfo[]; path: string };
export const Catalog = observer(function Catalog() {
  const [yaml, input] = useState("");
  const [show, toggle] = useState(false);
  const [busy, set] = useState(false);
  const [preview, render] = useState("");
  const saved = useQuery(() => invoke<Saved[]>("kubeconfig_saved_list"), [d.refresh]);
  const p = d.prefs;
  const order = (n: string) =>
    p.starred.includes(n) ? -1 : p.recent.includes(n) ? p.recent.indexOf(n) : 100;
  return (
    <div className="page">
      <div className="row heading">
        <div>
          <h1>Cluster catalog</h1>
          <small>
            {s.contexts.length} available contexts · Agent bridge: {s.bridgeLabel}
          </small>
        </div>
        <button className="btn btn-primary" onClick={() => toggle(!show)}>
          Add kubeconfig
        </button>
      </div>
      {show && (
        <form
          className="panel"
          onSubmit={(e) => {
            e.preventDefault();
            set(true);
            invoke("kubeconfig_add", { yaml })
              .then(() => {
                input("");
                toggle(false);
                saved.reload();
              })
              .catch(fail)
              .finally(() => set(false));
          }}
        >
          <p>
            Only import trusted kubeconfigs. Saved files are separate from the live context list. Configure
            KUBECONFIG to use them across the IDE.
          </p>
          {isTauriRuntime() ? (
            <textarea
              required
              className="full"
              rows={6}
              autoComplete="off"
              placeholder="Paste kubeconfig YAML"
              value={yaml}
              onChange={(e) => input(e.target.value)}
            />
          ) : (
            <p>Browser demo: uses a sample only. Do not enter credentials.</p>
          )}
          <button disabled={busy} className="btn">
            {isTauriRuntime() ? "Save locally" : "Simulate import"}
          </button>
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
                  aria-label={`Open context ${c.name}`}
                  onClick={() => s.openContext(c.name)}
                />
                <div className="context-card-body">
                  <div className="row">
                    <Cloud />
                    <h2>{c.name}</h2>
                  </div>
                  <p>
                    {c.user} · {c.namespace || "default"}
                  </p>
                  <small>{c.server || c.cluster}</small>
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
                  aria-label={star ? `Unpin ${c.name}` : `Pin ${c.name} to sidebar and context picker`}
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
      <div className="tools">
        {(["templates", "approvals", "preferences", "assistant"] as const).map((id) => (
          <button className="btn" key={id} onClick={() => s.setView(id)}>
            {label(id)}
          </button>
        ))}
      </div>
      {saved.error ||
        saved.data?.map((file) => (
          <div className="panel" key={file.path}>
            <small>{file.path}</small>
            {file.contexts.map((c) => (
              <button
                className="link"
                key={c.name}
                onClick={() =>
                  apiClusterOverview(c.name, file.path)
                    .then((x) =>
                      render(
                        `${c.name} · ${x.summary.nodes_ready} ready nodes · ${x.summary.pods_running} running pods`,
                      ),
                    )
                    .catch(fail)
                }
              >
                Preview {c.name}
              </button>
            ))}
          </div>
        ))}
      {preview}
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
                <div className="assistant-answer">{turn.result.content}</div>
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
