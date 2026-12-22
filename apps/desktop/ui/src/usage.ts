import { useEffect, useState } from "react";
import { errorMessage, isAuthError } from "./api";

export type MetricPoint = {
  ts: number;
  value: number | null;
};

export type UsageValues = {
  cpu: number | null;
  memory: number | null;
};

/** Sample live CPU/memory usage for the active scope every 15s (last ~5 min). */
export function useMetricHistory<T>(
  loader: () => Promise<T | null>,
  extract: (data: T) => UsageValues,
  deps: unknown[],
  enabled = true,
) {
  const [cpu, setCpu] = useState<MetricPoint[]>([]);
  const [memory, setMemory] = useState<MetricPoint[]>([]);
  const [latest, setLatest] = useState<T | null>(null);
  const [error, setError] = useState("");
  const [nonce, setNonce] = useState(0);

  useEffect(() => {
    setCpu([]);
    setMemory([]);
    setLatest(null);
    setError("");
    if (!enabled) return;
    let alive = true;
    let timer: number | undefined;
    let busy = false;
    const poll = async () => {
      if (!alive || busy) return;
      busy = true;
      try {
        const data = await loader();
        if (!alive) return;
        setLatest(data);
        const values = data ? extract(data) : null;
        const ts = Date.now();
        setCpu((prev) => [...prev, { ts, value: values?.cpu ?? null }].slice(-20));
        setMemory((prev) => [...prev, { ts, value: values?.memory ?? null }].slice(-20));
        setError("");
      } catch (err) {
        if (alive) {
          setError(errorMessage(err));
          setLatest(null);
          const gap = { ts: Date.now(), value: null };
          setCpu((prev) => [...prev, gap].slice(-20));
          setMemory((prev) => [...prev, gap].slice(-20));
          // Don't repeatedly invoke an expired login plugin or a forbidden API.
          if (isAuthError(err)) alive = false;
        }
      } finally {
        busy = false;
        if (alive && !document.hidden) timer = window.setTimeout(poll, 15_000);
      }
    };
    const onVisibility = () => {
      if (document.hidden) {
        clearTimeout(timer);
      } else if (!busy) {
        clearTimeout(timer);
        void poll();
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    void poll();
    return () => {
      alive = false;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibility);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, enabled, nonce]);

  return { cpu, memory, latest, error, reload: () => setNonce((n) => n + 1) };
}
