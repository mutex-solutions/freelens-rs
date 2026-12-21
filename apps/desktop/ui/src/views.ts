/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import type { ResourceDescriptor } from "./api";

export type ViewId =
  | "catalog"
  | "terminal"
  | "forwards"
  | "assistant"
  | "templates"
  | "preferences"
  | "replicationcontrollers"
  | "resourcequotas"
  | "limitranges"
  | "poddisruptionbudgets"
  | "priorityclasses"
  | "runtimeclasses"
  | "leases"
  | "mutatingwebhookconfigurations"
  | "validatingwebhookconfigurations"
  | "endpoints"
  | "endpointslices"
  | "ingressclasses"
  | "networkpolicies"
  | "volumeattachments"
  | "clusterrolebindings"
  | "certificatesigningrequests"
  | "customresourcedefinitions"
  | "overview"
  | "pods"
  | "deployments"
  | "replicasets"
  | "statefulsets"
  | "daemonsets"
  | "jobs"
  | "cronjobs"
  | "horizontalpodautoscalers"
  | "services"
  | "ingresses"
  | "persistentvolumes"
  | "persistentvolumeclaims"
  | "storageclasses"
  | "serviceaccounts"
  | "roles"
  | "rolebindings"
  | "clusterroles"
  | "nodes"
  | "namespaces"
  | "events"
  | "configmaps"
  | "secrets"
  | "allkinds"
  | "gitops"
  | "gateway"
  | "security"
  | "cost"
  | "helm"
  | "extensions"
  | "plugins"
  | "approvals"
  | "audit";

export const RESOURCE_VIEWS: Partial<Record<ViewId, { title: string; namespaced: boolean }>> = {};
const resources: [ViewId, string, boolean][] = [
  ["pods", "Pods", true],
  ["deployments", "Deployments", true],
  ["statefulsets", "StatefulSets", true],
  ["daemonsets", "DaemonSets", true],
  ["replicasets", "ReplicaSets", true],
  ["jobs", "Jobs", true],
  ["cronjobs", "CronJobs", true],
  ["services", "Services", true],
  ["ingresses", "Ingresses", true],
  ["horizontalpodautoscalers", "HorizontalPodAutoscalers", true],
  ["persistentvolumes", "PersistentVolumes", false],
  ["persistentvolumeclaims", "PersistentVolumeClaims", true],
  ["storageclasses", "StorageClasses", false],
  ["serviceaccounts", "ServiceAccounts", true],
  ["roles", "Roles", true],
  ["rolebindings", "RoleBindings", true],
  ["clusterroles", "ClusterRoles", false],
  ["nodes", "Nodes", false],
  ["namespaces", "Namespaces", false],
  ["configmaps", "ConfigMaps", true],
  ["secrets", "Secrets (metadata only)", true],
  ["replicationcontrollers", "ReplicationControllers", true],
  ["resourcequotas", "ResourceQuotas", true],
  ["limitranges", "LimitRanges", true],
  ["poddisruptionbudgets", "PodDisruptionBudgets", true],
  ["priorityclasses", "PriorityClasses", false],
  ["runtimeclasses", "RuntimeClasses", false],
  ["leases", "Leases", true],
  ["mutatingwebhookconfigurations", "Mutating webhooks", false],
  ["validatingwebhookconfigurations", "Validating webhooks", false],
  ["endpoints", "Endpoints", true],
  ["endpointslices", "EndpointSlices", true],
  ["ingressclasses", "IngressClasses", false],
  ["networkpolicies", "NetworkPolicies", true],
  ["volumeattachments", "VolumeAttachments", false],
  ["clusterrolebindings", "ClusterRoleBindings", false],
  ["certificatesigningrequests", "CertificateSigningRequests", false],
  ["customresourcedefinitions", "CustomResourceDefinitions", false],
];
for (const [id, title, namespaced] of resources) {
  RESOURCE_VIEWS[id] = { title, namespaced };
}

export function isResourceView(view: ViewId): boolean {
  return RESOURCE_VIEWS[view] !== undefined;
}

export const KIND_QUERY_BY_KIND: Record<string, string> = {
  Pod: "pods",
  Deployment: "deployments",
  StatefulSet: "statefulsets",
  DaemonSet: "daemonsets",
  ReplicaSet: "replicasets",
  ReplicationController: "replicationcontrollers",
  Job: "jobs",
  CronJob: "cronjobs",
  Service: "services",
  Ingress: "ingresses",
  Node: "nodes",
  Namespace: "namespaces",
  ConfigMap: "configmaps",
  Secret: "secrets",
  Event: "events",
  PersistentVolumeClaim: "persistentvolumeclaims",
  PersistentVolume: "persistentvolumes",
  StorageClass: "storageclasses",
  ServiceAccount: "serviceaccounts",
  Role: "roles",
  RoleBinding: "rolebindings",
  ClusterRole: "clusterroles",
  HorizontalPodAutoscaler: "horizontalpodautoscalers",
};

/** Stable disambiguated catalog query for a discovered resource descriptor. */
export function descriptorQuery(descriptor: ResourceDescriptor): string {
  return descriptor.group ? `${descriptor.plural}.${descriptor.group}` : descriptor.plural;
}

export const DIAGNOSABLE_KINDS = new Set([
  "Pod",
  "Deployment",
  "StatefulSet",
  "DaemonSet",
  "Job",
  "ReplicaSet",
  "CronJob",
]);
