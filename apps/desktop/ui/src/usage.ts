import { useEffect, useState } from "react";
import { errorMessage } from "./api";

export type MetricPoint = {
  ts: number;
  value: number | null;
  requested?: number | null;
};

export type UsageValues = {
  cpu: number | null;
  memory: number | null;
  cpuRequested?: number | null;
  memoryRequested?: number | null;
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
  const [error, setError] = useState("");
  const [nonce, setNonce] = useState(0);

  useEffect(() => {
    setCpu([]);
    setMemory([]);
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
        if (data) {
          const values = extract(data);
          const ts = Date.now();
          setCpu((prev) =>
            [...prev, { ts, value: values.cpu, requested: values.cpuRequested ?? null }].slice(-20),
          );
          setMemory((prev) =>
            [...prev, { ts, value: values.memory, requested: values.memoryRequested ?? null }].slice(-20),
          );
          setError("");
        }
      } catch (err) {
        if (alive) setError(errorMessage(err));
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

  return { cpu, memory, error, reload: () => setNonce((n) => n + 1) };
}
