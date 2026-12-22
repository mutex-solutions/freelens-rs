/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useRef, useState } from "react";
import { observer } from "mobx-react";
import { parse } from "yaml";
import { invoke, errorMessage } from "../api";
import { desk as d, type Tool } from "../workspace";
import { store as s } from "../store";
import { copy, download, fail } from "../live";
import type { editor } from "monaco-editor";
import Worker from "monaco-editor/editor/editor.worker.js?worker";
import { runInAction } from "mobx";

Object.assign(self, { MonacoEnvironment: { getWorker: () => new Worker() } });
export const Editor = observer(function Editor({
  value,
  onChange,
  original,
}: {
  value: string;
  onChange?: (v: string) => void;
  original?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [error, setError] = useState("");
  const editorRef = useRef<editor.IStandaloneCodeEditor | null>(null);
  const latest = useRef(value);
  latest.current = value;
  const p = d.prefs;
  const theme = d.light ? "vs" : "vs-dark";
  const readOnly = !onChange;
  useEffect(() => {
    let disposed = false;
    const cleanup: (() => void)[] = [];
    void (async () => {
      const monaco = await import("monaco-editor/editor/editor.api.js");
      await import("monaco-editor/languages/definitions/yaml/register.js");
      if (disposed || !ref.current) return;
      const options = {
        theme,
        automaticLayout: true,
        readOnly,
        scrollBeyondLastLine: false,
        fontFamily: p.editorFont,
        fontSize: p.editorSize,
        minimap: { enabled: p.minimap },
        tabSize: p.tabSize,
        wordWrap: p.wordWrap ? ("on" as const) : ("off" as const),
        lineNumbers: p.lineNumbers ? ("on" as const) : ("off" as const),
      };
      const model = monaco.editor.createModel(latest.current, "yaml");
      cleanup.push(() => model.dispose());
      if (original !== undefined) {
        const base = monaco.editor.createModel(original, "yaml");
        const diff = monaco.editor.createDiffEditor(ref.current, {
          ...options,
          readOnly: true,
          renderSideBySide: false,
        });
        diff.setModel({ original: base, modified: model });
        cleanup.push(
          () => base.dispose(),
          () => diff.dispose(),
        );
      } else {
        const instance = monaco.editor.create(ref.current, { ...options, model });
        editorRef.current = instance;
        if (onChange) instance.onDidChangeModelContent(() => onChange(instance.getValue()));
        cleanup.push(() => instance.dispose());
      }
    })().catch((e) => {
      if (!disposed) setError(errorMessage(e));
    });
    return () => {
      disposed = true;
      editorRef.current = null;
      cleanup.reverse().forEach((fn) => fn());
    };
  }, [
    theme,
    readOnly,
    p.editorFont,
    p.editorSize,
    p.minimap,
    p.tabSize,
    p.wordWrap,
    p.lineNumbers,
    original,
  ]);
  useEffect(() => {
    const ed = editorRef.current;
    if (ed && ed.getValue() !== value) ed.setValue(value);
  }, [value]);
  if (error)
    return (
      <>
        <small>Text fallback · {error}</small>
        <textarea
          className="editor"
          readOnly={readOnly}
          value={value}
          onChange={(e) => onChange?.(e.target.value)}
        />
      </>
    );
  return <div className="editor" ref={ref} />;
});
export const Manifest = observer(function Manifest({ tool }: { tool: Tool }) {
  const source = tool.text ?? "";
  const text = tool.draft ?? source;
  const [name, setName] = useState("");
  const [diff, toggle] = useState(false);
  const [error, setError] = useState("");
  const valid = () => {
    try {
      const data = parse(text);
      if (!data?.metadata?.name || !data.kind || !data.apiVersion)
        throw Error("Set apiVersion, kind and metadata.name.");
      if (data.kind === "Secret") throw Error("Secret contents are not supported in the editor.");
      setError("");
      return true;
    } catch (e) {
      setError(errorMessage(e));
      return false;
    }
  };
  return (
    <form
      className="plan toolstack"
      onSubmit={(e) => {
        e.preventDefault();
        if (valid()) void s.submitApplyYaml(text);
      }}
    >
      <div className="tools">
        <small>{s.selectedContext}</small>
        <button
          className="btn"
          type="button"
          onClick={() => {
            if (valid()) s.showToast("Valid YAML and resource identity", "success");
          }}
        >
          Validate
        </button>
        <button className="btn" type="button" onClick={() => toggle(!diff)}>
          {diff ? "Edit" : "Preview diff"}
        </button>
        <input placeholder="Template name" value={name} onChange={(e) => setName(e.target.value)} />
        <button
          className="btn"
          type="button"
          disabled={!name.trim()}
          onClick={() => {
            if (valid())
              invoke("template_save", { name, yaml: text })
                .then(() => {
                  s.showToast("Template saved", "success");
                  runInAction(() => {
                    d.refresh++;
                  });
                })
                .catch(fail);
          }}
        >
          Save template
        </button>
        <button type="button" onClick={() => download("manifest.yaml", text)}>
          Export
        </button>
        <button type="button" onClick={() => copy(text)}>
          Copy
        </button>
        <button className="btn btn-primary" disabled={s.actionCreating || !s.selectedContext || !text.trim()}>
          Review plan
        </button>
      </div>
      {(error || s.actionError) && <span className="alert alert-error">{error || s.actionError}</span>}
      {source && (
        <small>Review redacted fields before applying. Server changes are shown in the approval diff.</small>
      )}
      <Editor
        value={text}
        onChange={(value) =>
          runInAction(() => {
            tool.draft = value;
          })
        }
        original={diff ? source : undefined}
      />
    </form>
  );
});
