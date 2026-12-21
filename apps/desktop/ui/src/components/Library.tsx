/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useState } from "react";
import { observer } from "mobx-react";
import { ArrowUpRight, Cloud, Star } from "lucide-react";
import {
  invoke,
  apiClusterOverview,
  apiListResources,
  isTauriRuntime,
  type ContextInfo,
  type ResourceSummary,
} from "../api";
import { store as s } from "../store";
import { desk as d, label } from "../workspace";
import { fail, useQuery, copy } from "../live";
import { RESOURCE_VIEWS, type ViewId } from "../views";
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
export const Assistant = observer(function Assistant() {
  const item = d.assistantItem;
  const [kind, setKind] = useState(item?.kind || "pods");
  const [namespace, setNs] = useState(item?.namespace || s.namespace || "default");
  const [name, choose] = useState(item?.name || "");
  const [question, ask] = useState("Explain the current health of this resource.");
  const [answer, set] = useState<Answer>();
  const [busy, wait] = useState(false);
  const context = s.selectedContext;
  const list = useQuery(
    async () =>
      !d.prefs.assistant || kind.toLowerCase().startsWith("secret")
        ? []
        : (await apiListResources(context, kind, namespace, false)).items,
    [context, namespace, kind, d.prefs.assistant],
  );
  if (!d.prefs.assistant)
    return (
      <div className="page">
        Local troubleshooting is disabled.{" "}
        <button className="link" onClick={() => s.setView("preferences")}>
          Enable in Preferences → App
        </button>
      </div>
    );
  return (
    <div className="page">
      <div className="heading">
        <h1>Troubleshooting</h1>
        <small>Local only — reads your cluster; no AI model connected.</small>
      </div>
      <form
        className="panel"
        onSubmit={(e) => {
          e.preventDefault();
          wait(true);
          set(undefined);
          invoke<Answer>("assistant_context", { context, kind, namespace, name, question })
            .then(set)
            .catch(fail)
            .finally(() => wait(false));
        }}
      >
        <div className="tools">
          <input
            list="assistKinds"
            required
            value={kind}
            onChange={(e) => {
              setKind(e.target.value);
              choose("");
            }}
          />
          <datalist id="assistKinds">
            {(Object.keys(RESOURCE_VIEWS) as ViewId[])
              .filter((x) => x !== "secrets")
              .map((x) => (
                <option key={x} value={x}>
                  {label(x)}
                </option>
              ))}
          </datalist>
          <input required value={namespace} onChange={(e) => setNs(e.target.value)} placeholder="Namespace" />
          <input
            required
            list="assistNames"
            placeholder="Resource name"
            value={name}
            onChange={(e) => choose(e.target.value)}
          />
          <datalist id="assistNames">
            {list.data?.map((x) => (
              <option key={x.name}>{x.name}</option>
            ))}
          </datalist>
        </div>
        <label>
          Question to include in copied prompt
          <textarea className="full" value={question} onChange={(e) => ask(e.target.value)} />
        </label>
        <div className="tools">
          <button
            type="button"
            className="chip"
            onClick={() => ask("Diagnose recent failures and suggest next steps.")}
          >
            Diagnose failures
          </button>
          <button className="btn btn-primary" disabled={busy || kind.toLowerCase().startsWith("secret")}>
            {busy ? "Collecting evidence…" : "Collect evidence"}
          </button>
        </div>
      </form>
      {answer && (
        <section className="panel">
          <h2>{answer.title}</h2>
          {typeof answer.summary === "string" ? (
            answer.summary
          ) : (
            <Fields
              fields={{
                status: answer.summary?.status,
                ready: answer.summary?.ready,
                age: answer.summary?.age,
              }}
            />
          )}
          {[
            ["Facts", answer.facts],
            ["Observations", answer.observations],
            ["Suggested actions", answer.suggested_actions],
          ].map(([k, v]) => (
            <div key={String(k)}>
              <h3>{k}</h3>
              {(v as string[]).map((x, i) => (
                <p key={i}>{x}</p>
              ))}
            </div>
          ))}
          <h3>Events</h3>
          {answer.events.map((x, i) => (
            <p key={i}>{x.columns?.message || x.name || JSON.stringify(x)}</p>
          ))}
          <h3>Log excerpt</h3>
          <pre className="code-block">{answer.logs_excerpt || "No output"}</pre>
          <p className="hint-line">
            The copied prompt can contain cluster details such as server addresses, UIDs, labels, image names,
            events or log excerpts. Review it before sharing.
          </p>
          <button className="btn" onClick={() => copy(answer.prompt)}>
            Review &amp; copy prompt
          </button>
          <pre className="code-block">{answer.prompt}</pre>
        </section>
      )}
    </div>
  );
});
