/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import { useState } from "react";
import { invoke } from "../api";
import { store as s } from "../store";
import { desk as d } from "../workspace";
import { fail, useQuery } from "../live";
import { Fields } from "./Inspect";
import { runInAction } from "mobx";
import { parseAllDocuments, stringify } from "yaml";

// Never render raw Helm output: manifests can include Secrets alongside ordinary resources.
function displayYaml(text: string): string {
  const clean = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(clean);
    if (!value || typeof value !== "object") return value;
    const record = value as Record<string, unknown>;
    if (record.kind === "Secret")
      return {
        kind: "Secret",
        metadata: { name: (record.metadata as { name?: string })?.name },
        notice: "Values hidden",
      };
    return Object.fromEntries(
      Object.entries(record).map(([key, child]) => [
        key,
        /password|token|secret|private.?key|api.?key|last-applied-configuration/i.test(key)
          ? "[hidden]"
          : clean(child),
      ]),
    );
  };
  try {
    return parseAllDocuments(text)
      .map((doc) => {
        if (doc.errors.length) throw Error();
        return stringify(clean(doc.toJS({ maxAliasCount: 50 })));
      })
      .join("---\n");
  } catch {
    throw Error("Cannot safely display this Helm document.");
  }
}
export const ReleaseFiles = observer(function ReleaseFiles({
  release,
  namespace,
}: {
  release: string;
  namespace: string;
}) {
  const context = s.selectedContext;
  const args = { context, namespace, release };
  const history = useQuery(
    () => invoke<{ revisions: Record<string, unknown>[] }>("helm_history", args),
    [context, namespace, release],
  );
  return (
    <>
      <div className="tools">
        {["values", "manifest"].map((key) => (
          <button
            className="btn"
            key={key}
            onClick={() =>
              invoke<Record<string, string>>("helm_" + key, args)
                .then((result) => {
                  if (context === s.selectedContext)
                    d.open({ type: "helm", text: displayYaml(result[key]), title: `${release} · ${key}` });
                })
                .catch(fail)
            }
          >
            Open {key}
          </button>
        ))}
      </div>
      <h3>Revision history</h3>
      {history.error || history.data?.revisions.map((r, i) => <Fields key={i} fields={r} />)}
    </>
  );
});
type Chart = { name: string; version: string; app_version: string; description: string };
export const Registry = observer(function Registry() {
  const [q, search] = useState("");
  const [query, run] = useState("");
  const [name, setName] = useState("");
  const [url, setURL] = useState("");
  const [release, setRelease] = useState("preview");
  const [values, setValues] = useState("");
  const [namespace, setNs] = useState(s.namespace || "default");
  const repos = useQuery(() => invoke<{ name: string; url: string }[]>("helm_repos_list"), [d.refresh]);
  const charts = useQuery(() => invoke<Chart[]>("helm_charts_search", { query }), [query, d.refresh]);
  return (
    <div className="page">
      <section className="panel">
        <h2>Chart repositories</h2>
        <form
          className="tools"
          onSubmit={(e) => {
            e.preventDefault();
            invoke("helm_repo_add", { name, url })
              .then(() => {
                repos.reload();
                charts.reload();
                setName("");
                setURL("");
              })
              .catch(fail);
          }}
        >
          <input
            required
            placeholder="Repository name"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
          <input
            type="url"
            required
            placeholder="https://charts.example.org"
            value={url}
            onChange={(e) => setURL(e.target.value)}
          />
          <button className="btn">Register repository</button>
        </form>
        {repos.error ||
          repos.data?.map((r) => (
            <div className="tools" key={r.name}>
              {r.name} · {r.url}
              <button
                className="danger"
                onClick={() =>
                  invoke("helm_repo_remove", { name: r.name })
                    .then(() => {
                      repos.reload();
                      charts.reload();
                    })
                    .catch(fail)
                }
              >
                Remove
              </button>
            </div>
          ))}
      </section>
      <section className="panel">
        <h2>Chart browser</h2>
        <form
          className="tools"
          onSubmit={(e) => {
            e.preventDefault();
            run(q);
            if (q === query) charts.reload();
          }}
        >
          <input type="search" placeholder="Chart name" value={q} onChange={(e) => search(e.target.value)} />
          <button className="btn">Search</button>
          <label>
            Release <input value={release} onChange={(e) => setRelease(e.target.value)} />
          </label>
          <label>
            Namespace <input value={namespace} onChange={(e) => setNs(e.target.value)} />
          </label>
        </form>
        <textarea
          className="full"
          placeholder="Optional values YAML"
          value={values}
          onChange={(e) => setValues(e.target.value)}
        />
        {charts.busy
          ? "Searching…"
          : charts.error ||
            (!charts.data?.length
              ? "No matching charts"
              : charts.data.map((c, i) => (
                  <div key={i} className="tools">
                    <strong>{c.name}</strong>
                    {c.version} · {c.description}
                    <button
                      className="btn"
                      onClick={() =>
                        invoke<{ manifest: string }>("helm_template", {
                          context: s.selectedContext,
                          chart: c.name,
                          version: c.version,
                          namespace,
                          release,
                          valuesYaml: values || null,
                        })
                          .then((x) =>
                            d.open({
                              type: "helm",
                              title: "Preview · " + c.name,
                              text: displayYaml(x.manifest),
                            }),
                          )
                          .catch(fail)
                      }
                    >
                      Preview
                    </button>
                    <button
                      className="btn btn-primary"
                      onClick={() =>
                        s.requestHelm("install", {
                          name: release,
                          namespace,
                          chart: c.name,
                          version: c.version,
                          values,
                        })
                      }
                    >
                      Install…
                    </button>
                  </div>
                )))}
      </section>
    </div>
  );
});
type Entry = { name: string; description?: string; version?: string; permissions?: string[] };
export const Marketplace = observer(function Marketplace() {
  const [path, set] = useState(d.prefs.catalogPath);
  const [catalog, choose] = useState(path);
  const { data, error, busy, reload } = useQuery(
    () =>
      invoke<{ path: string; entries: Entry[]; note?: string }>("marketplace_catalog", {
        path: catalog || null,
      }),
    [catalog],
  );
  const [installing, install] = useState("");
  return (
    <div className="page">
      <p className="hint-line">
        Local Freelens Rust catalog (.json/.yaml) with folder or .tar.gz sources. Lens/Freelens npm/Electron
        marketplace packages are not directly compatible and require porting; the desktop marketplace is not
        connected to any online Lens/Freelens registry.
      </p>
      <form
        className="tools"
        onSubmit={(e) => {
          e.preventDefault();
          choose(path);
          if (catalog === path) reload();
        }}
      >
        <input
          className="search-input"
          placeholder="Local Freelens Rust catalog path (.json/.yaml)"
          value={path}
          onChange={(e) => set(e.target.value)}
        />
        <button className="btn">Load catalog</button>
      </form>
      {error || data?.note}
      {busy
        ? "Loading catalog…"
        : !data?.entries?.length
          ? "No packages found"
          : data.entries.map((e) => (
              <section key={e.name} className="panel">
                <h2>
                  {e.name} · {e.version}
                </h2>
                <p>{e.description}</p>
                <div className="tools">
                  {e.permissions?.map((p) => (
                    <code key={p}>{p}</code>
                  ))}
                  <button
                    className="btn"
                    disabled={!!installing || s.extensions.some((x) => x.name === e.name)}
                    onClick={() => {
                      install(e.name);
                      invoke("marketplace_install", { path: catalog || null, name: e.name })
                        .then(() => {
                          s.showToast("Installed " + e.name);
                          void s.loadExtensions();
                        })
                        .catch(fail)
                        .finally(() => install(""));
                    }}
                  >
                    Install
                  </button>
                </div>
              </section>
            ))}
    </div>
  );
});
export function verify(name: string) {
  invoke("extension_verify", { name })
    .then((result) =>
      runInAction(() => {
        s.showToast(JSON.stringify(result));
      }),
    )
    .catch(fail);
}
