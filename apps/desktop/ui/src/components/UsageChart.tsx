import type { CSSProperties } from "react";
import type { MetricPoint } from "../usage";

export function UsageChart({
  title,
  unit,
  samples,
  color,
  format,
  reference: requested,
}: {
  title: string;
  unit: string;
  samples: MetricPoint[];
  color: string;
  format: (value: number) => string;
  reference?: number | null;
}) {
  const W = 260;
  const H = 62;
  const left = 2;
  const right = 2;
  const top = 8;
  const bottom = 3;
  const numeric = samples
    .map((sample) => sample.value)
    .filter((value): value is number => typeof value === "number" && Number.isFinite(value));
  const max = Math.max(0.000001, ...numeric, requested ?? 0) * 1.12;
  const x = (index: number) =>
    left + (W - left - right) * (samples.length <= 1 ? 0 : index / (samples.length - 1));
  const y = (value: number) => H - bottom - (Math.max(0, value) / max) * (H - top - bottom);
  const segments: [number, number][][] = [];
  let current: [number, number][] = [];
  samples.forEach((sample, index) => {
    if (typeof sample.value !== "number" || !Number.isFinite(sample.value)) {
      if (current.length) segments.push(current);
      current = [];
    } else {
      current.push([x(index), y(sample.value)]);
    }
  });
  if (current.length) segments.push(current);
  const path = segments
    .map((segment) =>
      segment
        .map((point, index) => `${index ? "L" : "M"}${point[0].toFixed(1)} ${point[1].toFixed(1)}`)
        .join(" "),
    )
    .join(" ");
  const last = samples.at(-1);
  const lastValue = typeof last?.value === "number" ? last.value : null;
  const lastIndex = samples.length - 1;
  const range = numeric.length
    ? `, range ${format(Math.min(...numeric))} to ${format(Math.max(...numeric))} ${unit}`
    : "";
  const comparisonMax = Math.max(lastValue ?? 0, requested ?? 0);
  return (
    <div className="usage-chart" style={{ "--chart-color": color } as CSSProperties}>
      <div className="usage-head">
        <span>{title}</span>
        <strong>
          {lastValue != null ? format(lastValue) : "—"} <small>{unit}</small>
        </strong>
      </div>
      {requested !== undefined && (
        <div className="usage-comparison">
          {requested != null && requested > 0 && lastValue != null && (
            <div className="usage-track" aria-hidden="true">
              <span style={{ width: `${(lastValue / comparisonMax) * 100}%` }} />
              <i style={{ left: `${(requested / comparisonMax) * 100}%` }} />
            </div>
          )}
          {requested != null && (
            <small>
              Pod requests: {format(requested)} {unit}
            </small>
          )}
        </div>
      )}
      {requested !== undefined && numeric.length < 2 ? (
        <small className="usage-start">{numeric.length ? "Collecting history…" : "No usage sample"}</small>
      ) : (
        <svg
          viewBox={`0 0 ${W} ${H}`}
          preserveAspectRatio="none"
          role="img"
          aria-label={`${title} history, ${numeric.length} samples${range}`}
        >
          <line className="usage-baseline" x1={left} x2={W - right} y1={H - bottom} y2={H - bottom} />
          {requested != null && (
            <line className="usage-requested" x1={left} x2={W - right} y1={y(requested)} y2={y(requested)} />
          )}
          {path ? (
            <path
              d={path}
              fill="none"
              stroke="var(--chart-color)"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          ) : null}
          {last && lastIndex >= 0 && typeof last.value === "number" ? (
            <circle cx={x(lastIndex)} cy={y(last.value)} r="2.6" fill="var(--chart-color)" />
          ) : null}
        </svg>
      )}
      {requested === undefined && (
        <div className="usage-meta">
          Live 15s · {numeric.length < 2 ? "Collecting history…" : `${numeric.length} samples`}
        </div>
      )}
    </div>
  );
}
