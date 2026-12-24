// Run with Node 24: node --test tests/demo-catalog.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { demo } from "../src/demo.ts";

test("re-attaching after removing the first demo kubeconfig keeps both entries independent", () => {
  const attach = () => demo("kubeconfig_add", { filename: "demo-kubeconfig.yaml" });
  const savedIds = () => demo("kubeconfig_saved_list", {}).map((file) => file.id);
  const managedNames = () =>
    demo("list_contexts", {})
      .filter((context) => context.managed)
      .map((context) => context.name);

  const first = attach();
  const second = attach();
  demo("kubeconfig_remove", { id: first.id });
  const third = attach();

  const all = [first, second, third];
  assert.equal(new Set(all.map((file) => file.id)).size, 3);
  // The UI shows only the first six characters of the ID.
  assert.equal(new Set(all.map((file) => file.id.slice(0, 6))).size, 3);
  for (const file of all) assert.match(file.contexts[0].name, /^fl-managed-[0-9a-f]{12}-0-demo-attached$/);
  assert.deepEqual(savedIds(), [second.id, third.id]);
  assert.deepEqual(managedNames(), [second.contexts[0].name, third.contexts[0].name]);

  demo("kubeconfig_remove", { id: second.id });
  assert.deepEqual(savedIds(), [third.id]);
  assert.deepEqual(managedNames(), [third.contexts[0].name]);
});
