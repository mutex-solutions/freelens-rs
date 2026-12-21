/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { observer } from "mobx-react";
import { store } from "../store";
import { descriptorQuery } from "../views";
import { ResourceView } from "./ResourceView";
import { ErrorState, LoadingState, EmptyState } from "./StateViews";
export const AllKindsView = observer(function AllKindsView() {
  if (store.resourceKindsLoading) return <LoadingState label="Discovering APIs…" />;
  if (store.resourceKindsError)
    return <ErrorState message={store.resourceKindsError} onRetry={store.refresh} />;
  const kinds = store.resourceKinds.filter((k) => k.verbs.includes("list"));
  if (!kinds.length)
    return <EmptyState title="No listable APIs" hint="Check permissions for this context." />;
  return (
    <>
      <label className="row inset">
        Discovered APIs
        <select value={store.allKindsQuery} onChange={(e) => store.setAllKindsQuery(e.target.value)}>
          {kinds.map((k) => (
            <option key={descriptorQuery(k) + k.api_version} value={descriptorQuery(k)}>
              {k.kind} · {k.api_version}
            </option>
          ))}
        </select>
      </label>
      <ResourceView />
    </>
  );
});
