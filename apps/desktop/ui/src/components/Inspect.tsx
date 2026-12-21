/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import { Fragment } from "react";
import { apiTopNodes, apiTopPods, type ResourceDetailResult } from "../api";
import { asRecord } from "../format";
import { useQuery } from "../live";
import { store } from "../store";
export function Fields({ fields }: { fields: Record<string, unknown> }) {
  return (
    <dl className="kv-grid">
      {Object.entries(fields).map(([k, v]) => (
        <Fragment key={k}>
          <dt>{k}</dt>
          <dd>{typeof v === "object" && v ? JSON.stringify(v) : String(v ?? "—")}</dd>
        </Fragment>
      ))}
    </dl>
  );
}
export function Inspect({ detail }: { detail: ResourceDetailResult }) {
  const meta = asRecord(detail.object.metadata),
    spec = asRecord(detail.object.spec),
    status = asRecord(detail.object.status);
  const { kind, name, namespace, uid, api_version } = detail.summary;
  const podSpec = asRecord(asRecord(spec.template).spec);
  const sections: Record<string, unknown> = {
    Labels: meta.labels,
    Annotations: meta.annotations,
    Owners: meta.ownerReferences,
    Conditions: status.conditions,
    Containers: spec.containers ?? podSpec.containers,
    "Init containers": spec.initContainers ?? podSpec.initContainers,
  };
  return (
    <div className="tab-body inspect">
      <h3>Metadata</h3>
      <Fields
        fields={{
          kind,
          name,
          namespace,
          uid,
          api_version,
          created: meta.creationTimestamp,
          version: meta.resourceVersion,
        }}
      />
      {kind === "Secret" ? (
        <p>Metadata only. Secret values, annotations and manifests are hidden.</p>
      ) : (
        Object.entries(sections).map(([key, value]) =>
          value ? (
            <section key={key}>
              <h3>{key}</h3>
              {Array.isArray(value) ? (
                value.map((v, i) => {
                  const x = asRecord(v);
                  return (
                    <Fields
                      key={i}
                      fields={
                        key.toLowerCase().includes("containers")
                          ? { name: x.name, image: x.image, ports: x.ports, resources: x.resources }
                          : x
                      }
                    />
                  );
                })
              ) : (
                <Fields fields={asRecord(value)} />
              )}
            </section>
          ) : null,
        )
      )}
    </div>
  );
}
export const Metrics = observer(function Metrics({ detail }: { detail: ResourceDetailResult }) {
  const { name, namespace, kind } = detail.summary;
  const ctx = store.selectedContext;
  const { data, error, busy, reload } = useQuery(async () => {
    const result = kind === "Node" ? await apiTopNodes(ctx) : await apiTopPods(ctx, namespace ?? null, false);
    return result.items.find((x) => x.name === name);
  }, [ctx, name, namespace, kind]);
  return (
    <div className="tab-body">
      <button className="btn" onClick={reload}>
        Refresh metrics
      </button>
      {busy ? (
        " Loading…"
      ) : data ? (
        <Fields fields={data} />
      ) : (
        <p>{error || "No sample returned. Check metrics-server."}</p>
      )}
    </div>
  );
});
