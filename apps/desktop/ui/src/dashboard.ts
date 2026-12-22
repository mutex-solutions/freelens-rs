/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import type { ResourceSummary } from "./api";

// The list API reports ready containers for pods and ready/desired replicas for deployments.
function counts(row: ResourceSummary) {
  const match = /^(\d+)\/(\d+)$/.exec(row.ready ?? "");
  return match ? { ready: Number(match[1]), total: Number(match[2]) } : null;
}

export function deploymentReadiness(rows: ResourceSummary[]) {
  let ready = 0;
  let total = 0;
  for (const row of rows) {
    const replicas = counts(row);
    if (!replicas) return null;
    // A rolling update can temporarily exceed its target. Surplus replicas
    // must not hide a shortfall in a different deployment.
    ready += Math.min(replicas.ready, replicas.total);
    total += replicas.total;
  }
  return { ready, total };
}

type NamespaceHealth = {
  name: string;
  ready: number;
  notReady: number;
  completed: number;
  unknown: number;
  restarts: number;
  total: number;
};

export function namespaceHealth(pods: ResourceSummary[]) {
  const groups = new Map<string, NamespaceHealth>();
  for (const pod of pods) {
    const name = pod.namespace;
    if (!name) continue;
    const group = groups.get(name) ?? {
      name,
      ready: 0,
      notReady: 0,
      completed: 0,
      unknown: 0,
      restarts: 0,
      total: 0,
    };
    const containers = counts(pod);
    group.total++;
    group.restarts += pod.restarts ?? 0;
    if (pod.status === "Completed" || pod.status === "Succeeded") group.completed++;
    else if (!containers?.total) group.unknown++;
    else if (containers.ready === containers.total) group.ready++;
    else group.notReady++;
    groups.set(name, group);
  }
  return [...groups.values()].sort(
    (a, b) =>
      b.notReady - a.notReady ||
      b.unknown - a.unknown ||
      b.restarts - a.restarts ||
      b.total - a.total ||
      a.name.localeCompare(b.name),
  );
}

export function usageTotals(items: Record<string, unknown>[]) {
  function sum(key: string, divisor: number) {
    if (!items.length) return null;
    let total = 0;
    for (const item of items) {
      const value = item[key];
      if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return null;
      total += value;
    }
    return total / divisor;
  }
  return { cpu: sum("cpu_millicores", 1000), memory: sum("memory_bytes", 2 ** 30) };
}
