/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useState, useRef } from "react";
import { observer } from "mobx-react";
import { apiGetLogs, apiListResources, invoke, errorMessage, subscribe, type ResourceSummary } from "../api";
import { desk as d, type Tool } from "../workspace";
import { store as s } from "../store";
import { copy, download, fail, stream, useQuery } from "../live";
import type { Terminal as XTerm } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { Badge } from "./Badge";

export const Logs = observer(function Logs({
  item,
  containers = [],
}: {
  item: ResourceSummary;
  containers?: string[];
}) {
  const [container, pick] = useState("");
  const [tail, setTail] = useState(d.prefs.logTail);
  const [stamp, timestamps] = useState(d.prefs.logTimestamps);
  const [wrap, setWrap] = useState(d.prefs.logWrap);
  const [previous, prev] = useState(false);
  const [follow, live] = useState(true);
  const [q, filter] = useState("");
  const [text, set] = useState("");
  const [status, note] = useState("");
  const [n, bump] = useState(0);
  const ref = useRef<HTMLPreElement>(null);
  const context = s.selectedContext,
    pod = item.name,
    namespace = item.namespace || "default";
  const info = useQuery(
    () =>
      containers.length
        ? Promise.resolve(containers)
        : apiGetLogs(context, pod, namespace, null, 1).then((x) => [...x.containers, ...x.init_containers]),
    [context, pod, namespace],
  );
  useEffect(() => {
    set("");
    note("Connecting…");
    let active = true;
    let timer: number | undefined;
    async function poll() {
      try {
        const result = await apiGetLogs(context, pod, namespace, container || null, tail);
        if (!active) return;
        set(result.text);
        note("Snapshot · timestamps unavailable");
        if (follow) timer = window.setTimeout(poll, 5000);
      } catch (e) {
        if (active) note(errorMessage(e));
      }
    }
    const stop = stream<{ chunk?: string; error?: string; done: boolean }>(
      "logs-stream",
      "logs_stream_start",
      "logs_stream_stop",
      "streamId",
      {
        context,
        pod,
        namespace,
        container: container || null,
        tailLines: tail,
        timestamps: stamp,
        previous,
        follow: follow && !previous,
      },
      (msg) => {
        if (msg.chunk) set((x) => (x + msg.chunk).slice(-1024 * 1024));
        note(msg.error || (msg.done ? "Ended" : "Streaming"));
      },
      (e) => (previous ? note(errorMessage(e)) : void poll()),
    );
    return () => {
      active = false;
      clearTimeout(timer);
      stop();
    };
  }, [context, namespace, pod, container, tail, stamp, previous, follow, n]);
  useEffect(() => {
    if (follow && ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [text, follow]);
  const lines = q
    ? text
        .split("\n")
        .filter((l) => l.toLowerCase().includes(q.toLowerCase()))
        .join("\n")
    : text;
  return (
    <div className="toolstack log-toolstack">
      <div className="tools logs-controls">
        <select aria-label="Container" value={container} onChange={(e) => pick(e.target.value)}>
          <option value="">Default container</option>
          {info.data?.map((x) => (
            <option key={x}>{x}</option>
          ))}
        </select>
        <select aria-label="Tail lines" value={tail} onChange={(e) => setTail(+e.target.value)}>
          {[100, 200, 500, 1000, 5000].map((x) => (
            <option key={x} value={x}>
              {x} lines
            </option>
          ))}
        </select>
        <input type="search" placeholder="Filter logs" value={q} onChange={(e) => filter(e.target.value)} />
        <label>
          <input type="checkbox" checked={stamp} onChange={() => timestamps(!stamp)} />
          Time
        </label>
        <label>
          <input type="checkbox" checked={wrap} onChange={() => setWrap(!wrap)} />
          Wrap
        </label>
        <label>
          <input type="checkbox" checked={previous} onChange={() => prev(!previous)} />
          Previous
        </label>
        <label>
          <input
            type="checkbox"
            checked={follow && !previous}
            disabled={previous}
            onChange={() => live(!follow)}
          />
          Follow
        </label>
        <button onClick={() => bump(n + 1)}>Reload</button>
        <button onClick={() => copy(lines)}>Copy</button>
        <button onClick={() => download(pod + ".log", lines)}>Download</button>
      </div>
      <small>
        {namespace}/{pod} · {status}
      </small>
      <pre
        ref={ref}
        className="output"
        style={{
          whiteSpace: wrap ? "pre-wrap" : "pre",
          overflowWrap: wrap ? "anywhere" : undefined,
          wordBreak: wrap ? "break-word" : undefined,
        }}
      >
        {lines || "No matching output"}
      </pre>
    </div>
  );
});

type Session = {
  context: string;
  namespace?: string;
  pod?: string;
  container?: string;
  shell?: string;
  host?: boolean;
  hostUid?: string;
  hostNode?: string;
};
const Console = observer(function Console({ session, nodeName }: { session: Session; nodeName?: string }) {
  const element = useRef<HTMLDivElement>(null);
  const terminal = useRef<XTerm | null>(null);
  const cleanedRef = useRef(false);
  const cleanupTimerRef = useRef<number | undefined>(undefined);
  const [status, set] = useState("Connecting…");
  useEffect(() => {
    if (cleanupTimerRef.current !== undefined) {
      clearTimeout(cleanupTimerRef.current);
      cleanupTimerRef.current = undefined;
      s.endNodeShellCleanup();
    }
    cleanedRef.current = false;
    let active = true;
    let stop: (() => void) | undefined;
    let resize: ResizeObserver | undefined;
    const cleanupNodePod = async (announce: boolean) => {
      if (
        !session.host ||
        !session.namespace ||
        !session.pod ||
        !session.hostUid ||
        !session.hostNode
      )
        return;
      if (cleanedRef.current) return;
      cleanedRef.current = true;
      // Track the actual native deletion until it settles, independent of the
      // unmount timer tracker. Closing the tab while this is in flight must
      // still block disruptive update actions until the DELETE finishes.
      s.beginNodeShellCleanup();
      try {
        await invoke("node_debug_cleanup", {
          context: session.context,
          namespace: session.namespace,
          pod: session.pod,
          uid: session.hostUid,
          node: session.hostNode,
        });
        if (active && announce)
          set((previous) =>
            previous.includes("debug Pod") ? previous : `${previous} · debug Pod cleaned up`,
          );
      } catch (cleanupError) {
        const message = errorMessage(cleanupError);
        if (active) set(`Node debug cleanup failed · ${message}`);
        d.notify(`Node debug Pod cleanup failed: ${message}`);
      } finally {
        s.endNodeShellCleanup();
      }
    };
    void (async () => {
      const [{ Terminal }, { FitAddon }] = await Promise.all([
        import("@xterm/xterm"),
        import("@xterm/addon-fit"),
      ]);
      if (!element.current || !active) return;
      const term = new Terminal({
        cursorBlink: true,
        fontFamily: d.prefs.terminalFont || "monospace",
        fontSize: d.prefs.terminalSize,
        theme: { background: "#0b1018", foreground: "#e7efff" },
        scrollback: 5000,
      });
      terminal.current = term;
      const fit = new FitAddon();
      term.loadAddon(fit);
      term.open(element.current);
      fit.fit();
      let done = false;
      stop = stream<{ data?: string; exit_code?: number; error?: string; done: boolean }>(
        "terminal-output",
        "terminal_create",
        "terminal_close",
        "terminalId",
        { ...session },
        (msg) => {
          if (msg.data) term.write(msg.data);
          if (msg.error) set(msg.error);
          if (msg.done) {
            done = true;
            set(msg.error || `Exited · ${msg.exit_code ?? "unknown"}`);
            void cleanupNodePod(true);
          }
        },
        (e) => {
          set(errorMessage(e));
          void cleanupNodePod(true);
        },
        (terminalId) => {
          set("Connected");
          term.focus();
          term.onSelectionChange(() => {
            if (d.prefs.copyOnSelect && term.hasSelection())
              void navigator.clipboard.writeText(term.getSelection()).catch(fail);
          });
          term.onData((data) => {
            if (!done) void invoke("terminal_write", { terminalId, data }).catch(fail);
          });
          const update = () => {
            if (done || !element.current?.clientWidth) return;
            fit.fit();
            void invoke("terminal_resize", { terminalId, cols: term.cols, rows: term.rows }).catch(fail);
          };
          resize = new ResizeObserver(update);
          resize.observe(element.current!);
          update();
        },
      );
    })().catch((e) => {
      if (active) set("Terminal unavailable · " + errorMessage(e));
      void cleanupNodePod(true);
    });
    return () => {
      active = false;
      resize?.disconnect();
      stop?.();
      terminal.current?.dispose();
      terminal.current = null;
      if (session.host) {
        if (cleanupTimerRef.current !== undefined) {
          clearTimeout(cleanupTimerRef.current);
          cleanupTimerRef.current = undefined;
          s.endNodeShellCleanup();
        }
        s.beginNodeShellCleanup();
        cleanupTimerRef.current = window.setTimeout(
          () => {
            cleanupTimerRef.current = undefined;
            void cleanupNodePod(false).finally(() => {
              s.endNodeShellCleanup();
            });
          },
          stop ? 0 : 800,
        );
      }
    };
  }, [session]);
  return (
    <div className="toolstack">
      <div className="tools">
        <strong>
          {session.host
            ? `Node shell · ${nodeName ?? session.pod} · privileged host namespaces`
            : session.pod
              ? `${session.context} · ${session.namespace}/${session.pod}`
              : "Local shell"}
        </strong>
        <small>{status}</small>
        <button onClick={() => copy(terminal.current?.getSelection() || "")}>Copy</button>
        <button
          onClick={() =>
            navigator.clipboard
              .readText()
              .then((v) => terminal.current?.paste(v))
              .catch(fail)
          }
        >
          Paste
        </button>
        <button onClick={() => d.open({ type: "terminal", title: "Terminal" })}>+ Terminal</button>
      </div>
      <div className="console" ref={element} />
    </div>
  );
});
const NodeConsole = observer(function NodeConsole({
  nodeShell,
}: {
  nodeShell: NonNullable<Tool["nodeShell"]>;
}) {
  const [session] = useState<Session>(() => ({
    context: nodeShell.context,
    namespace: nodeShell.namespace,
    pod: nodeShell.pod,
    container: nodeShell.container,
    host: true,
    hostUid: nodeShell.uid,
    hostNode: nodeShell.node,
  }));
  return <Console session={session} nodeName={nodeShell.node} />;
});
export const Terminal = observer(function Terminal({ item, containers = [], nodeShell }: Partial<Tool>) {
  const [remote, setRemote] = useState(!!item);
  const [ns, setNs] = useState(item?.namespace || s.namespace || "default");
  const [pod, choose] = useState(item?.name || "");
  const [container, pick] = useState("");
  const [shell, setShell] = useState(item ? "" : d.prefs.shell);
  const [ok, confirm] = useState(false);
  const [session, set] = useState<Session>();
  const context = s.selectedContext;
  const pods = useQuery(
    async () =>
      nodeShell || !remote ? [] : (await apiListResources(context, "pods", ns, false)).items,
    [context, remote, ns, nodeShell],
  );
  if (nodeShell) return <NodeConsole nodeShell={nodeShell} />;
  if (session) return <Console session={session} />;
  return (
    <div className="sessionform">
      <h2>New terminal</h2>
      <div className="tools">
        <button
          className={!remote ? "current" : ""}
          onClick={() => {
            setRemote(false);
            setShell(d.prefs.shell);
          }}
        >
          Local shell
        </button>
        <button
          className={remote ? "current" : ""}
          onClick={() => {
            setRemote(true);
            setShell("");
          }}
        >
          Pod shell
        </button>
      </div>
      <form
        className="tools"
        onChange={(e) => {
          if (e.target instanceof HTMLInputElement && e.target.type !== "checkbox") confirm(false);
        }}
        onSubmit={(e) => {
          e.preventDefault();
          if (!remote || ok)
            set({
              context,
              ...(remote
                ? { namespace: ns, pod, container: container || undefined }
                : { shell: shell || undefined }),
            });
        }}
      >
        {remote && (
          <>
            <strong>{context}</strong>
            <input
              required
              placeholder="Namespace"
              value={ns}
              onChange={(e) => {
                setNs(e.target.value);
                choose("");
              }}
            />
            <input
              required
              list="terminalPods"
              placeholder="Pod"
              value={pod}
              onChange={(e) => choose(e.target.value)}
            />
            <datalist id="terminalPods">
              {pods.data?.map((p) => (
                <option key={p.name}>{p.name}</option>
              ))}
            </datalist>
            <input
              list="terminalContainers"
              placeholder="Container (optional)"
              value={container}
              onChange={(e) => pick(e.target.value)}
            />
            <datalist id="terminalContainers">
              {containers.map((c) => (
                <option key={c}>{c}</option>
              ))}
            </datalist>
          </>
        )}
        {remote ? (
          <span className="subtle">Shell: Auto (tries /bin/bash, /bin/sh, /bin/ash, /usr/bin/bash, sh)</span>
        ) : (
          <input
            placeholder="Default shell (leave empty to auto-detect)"
            value={shell}
            onChange={(e) => setShell(e.target.value)}
          />
        )}
        {remote && (
          <label>
            <input type="checkbox" checked={ok} onChange={(e) => confirm(e.target.checked)} />
            Allow direct interactive access to {ns}/{pod}. Commands can change the cluster.
          </label>
        )}
        <button className="btn btn-primary" disabled={remote && (!ok || !context || !pod)}>
          {remote ? "Open shell" : "Open terminal"}
        </button>
      </form>
    </div>
  );
});

type Forward = {
  id: string;
  context: string;
  namespace: string;
  kind: string;
  name: string;
  local_port: number;
  remote_port: number;
  status: string;
};
export const Forwards = observer(function Forwards({ item }: { item?: ResourceSummary }) {
  const [kind, setKind] = useState(item?.kind ?? "Pod");
  const [ns, setNs] = useState(item?.namespace || s.namespace || "default");
  const [name, setName] = useState(item?.name ?? "");
  const [local, setLocal] = useState("");
  const [remote, setRemote] = useState("8080");
  const [busy, set] = useState(false);
  const { data, error, reload } = useQuery(() => invoke<Forward[]>("port_forward_list"), [d.refresh]);
  useEffect(() => {
    const sub = subscribe<{ message?: string; status: string }>("port-forward-event", (e) => {
      reload();
      d.notify("Forward · " + (e.message || e.status));
    });
    return () => {
      void sub.then((off) => off()).catch(fail);
    };
  }, []);
  return (
    <div className="forward">
      <h2>Port forwards</h2>
      <form
        className="tools"
        onSubmit={(e) => {
          e.preventDefault();
          set(true);
          invoke("port_forward_start", {
            context: s.selectedContext,
            kind,
            namespace: ns,
            name,
            localPort: local ? +local : null,
            remotePort: +remote,
          })
            .then(reload)
            .catch(fail)
            .finally(() => set(false));
        }}
      >
        <small>{s.selectedContext}</small>
        <select value={kind} onChange={(e) => setKind(e.target.value)}>
          <option>Pod</option>
          <option>Service</option>
        </select>
        <input required placeholder="Namespace" value={ns} onChange={(e) => setNs(e.target.value)} />
        <input required placeholder="Resource name" value={name} onChange={(e) => setName(e.target.value)} />
        <label>
          Local
          <input
            type="number"
            min="1"
            max="65535"
            placeholder="Auto"
            value={local}
            onChange={(e) => setLocal(e.target.value)}
          />
        </label>
        <label>
          Remote
          <input
            type="number"
            required
            min="1"
            max="65535"
            value={remote}
            onChange={(e) => setRemote(e.target.value)}
          />
        </label>
        <button className="btn btn-primary" disabled={busy || !s.selectedContext}>
          Start forward
        </button>
      </form>
      {error && <p>{error}</p>}
      {!data?.length && <p>No active forwards</p>}
      {data?.map((f) => {
        const url = `http://127.0.0.1:${Number(f.local_port)}`;
        return (
          <div key={f.id} className="tools">
            <Badge tone="info">{f.status}</Badge>
            {f.context} · {f.kind} {f.namespace}/{f.name}:{f.remote_port}
            <a className="link" href={url} target="_blank" rel="noopener noreferrer">
              {url}
            </a>
            <button onClick={() => copy(url)}>Copy URL</button>
            <button
              className="btn btn-danger"
              onClick={() => invoke("port_forward_stop", { id: f.id }).then(reload).catch(fail)}
            >
              Stop
            </button>
          </div>
        );
      })}
    </div>
  );
});
