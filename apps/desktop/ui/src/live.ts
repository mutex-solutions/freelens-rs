/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useEffect, useState } from "react";
import { invoke, subscribe, errorMessage } from "./api";
import { store } from "./store";

export function useQuery<T>(load: () => Promise<T>, deps: unknown[]) {
  const [data, setData] = useState<T>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(true);
  const [n, bump] = useState(0);
  useEffect(() => {
    let active = true;
    setBusy(true);
    setError("");
    load()
      .then((result) => {
        if (active) setData(result);
      })
      .catch((e) => {
        if (active) {
          setError(errorMessage(e));
          setData(undefined);
        }
      })
      .finally(() => {
        if (active) setBusy(false);
      });
    return () => {
      active = false;
    };
  }, [...deps, n]);
  return { data, busy, error, reload: () => bump((x) => x + 1) };
}
export const fail = (err: unknown) => store.showToast(errorMessage(err), "error");
export const copy = (text: string) =>
  navigator.clipboard
    .writeText(text)
    .then(() => store.showToast("Copied", "success"))
    .catch(fail);
export function download(filename: string, text: string) {
  const link = document.createElement("a");
  link.download = filename;
  link.href = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

// Subscribe before starting: stdout and the initial snapshot can arrive before IPC resolves.
export function stream<T>(
  event: string,
  start: string,
  stop: string,
  idKey: string,
  args: Record<string, unknown>,
  receive: (msg: T) => void,
  onError: (err: unknown) => void,
  ready?: (id: string) => void,
) {
  let closed = false;
  let id = "";
  let off: (() => void) | undefined;
  const queue: T[] = [];
  const release = () => {
    if (id) void invoke(stop, { [idKey]: id }).catch(() => {});
    off?.();
  };
  const match = (msg: T) => {
    if ((msg as Record<string, unknown>)[idKey.replace("Id", "_id")] === id) receive(msg);
  };
  void (async () => {
    off = await subscribe<T>(event, (msg) => {
      if (closed) return;
      if (id) match(msg);
      else if (queue.length < 128) queue.push(msg);
    });
    if (closed) {
      off();
      return;
    }
    id = await invoke<string>(start, args);
    if (closed) {
      release();
      return;
    }
    ready?.(id);
    queue.forEach(match);
    queue.length = 0;
  })().catch((e) => {
    off?.();
    if (!closed) onError(e);
  });
  return () => {
    closed = true;
    release();
  };
}
