// Run with Node 24: node --test tests/dashboard.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { deploymentReadiness, namespaceHealth, usageTotals } from "../src/dashboard.ts";
import { updateDisruptiveBlockReason } from "../src/update.ts";
import { lexMarkdown, safeMarkdownHref } from "../src/markdown.ts";

test("rolling-update surplus does not cancel another deployment's deficit", () => {
  assert.deepEqual(deploymentReadiness([{ ready: "4/3" }, { ready: "1/2" }, { ready: "0/0" }]), {
    ready: 4,
    total: 5,
  });
  assert.equal(deploymentReadiness([{ ready: "3/3" }, { ready: null }]), null);
});

test("group by namespace, distinguishing unready containers from completed jobs", () => {
  const groups = namespaceHealth([
    { namespace: "jobs", status: "Completed", ready: "0/1" },
    { namespace: "jobs", status: "Succeeded", ready: "1/1" },
    { namespace: "api", status: "Running", ready: "1/2", restarts: 7 },
    { namespace: "api", status: "Running", ready: "2/2", restarts: 3 },
    { namespace: "system", status: "Pending", ready: "0/0" },
    { namespace: "system", status: "Unknown" },
  ]);
  assert.deepEqual(
    groups.map((g) => g.name),
    ["api", "system", "jobs"],
  );
  assert.deepEqual(groups[0], {
    name: "api",
    ready: 1,
    notReady: 1,
    completed: 0,
    unknown: 0,
    restarts: 10,
    total: 2,
  });
  assert.equal(groups[1].unknown, 2);
  assert.equal(groups[2].completed, 2);
  assert.equal(groups[2].notReady, 0);
  assert.deepEqual(namespaceHealth([]), []);
});

test("usage totals convert millicores and bytes and distinguish zero from unavailable", () => {
  assert.deepEqual(
    usageTotals([
      { cpu_millicores: 250, memory_bytes: 2 ** 29 },
      { cpu_millicores: 1000, memory_bytes: 2 ** 30 },
    ]),
    { cpu: 1.25, memory: 1.5 },
  );
  assert.deepEqual(usageTotals([]), { cpu: null, memory: null });
  assert.deepEqual(usageTotals([{ cpu_millicores: 0, memory_bytes: null }]), { cpu: 0, memory: null });
  assert.deepEqual(usageTotals([{ cpu_millicores: 40 }, { cpu_millicores: NaN }]), {
    cpu: null,
    memory: null,
  });
});

test("update disruptive gating blocks only open dialogs, edited drafts and node shells", () => {
  assert.equal(
    updateDisruptiveBlockReason("install", { hasOpenDialog: false, editedYamlDrafts: 0, nodeShells: 0 }),
    null,
  );
  assert.equal(
    updateDisruptiveBlockReason("restart", { hasOpenDialog: true, editedYamlDrafts: 2, nodeShells: 1 }),
    "Finish or cancel the open dialog before continuing.",
  );
  assert.equal(
    updateDisruptiveBlockReason("install", { hasOpenDialog: false, editedYamlDrafts: 1, nodeShells: 0 }),
    "Export or copy your 1 edited YAML draft, then close it to continue.",
  );
  assert.equal(
    updateDisruptiveBlockReason("restart", { hasOpenDialog: false, editedYamlDrafts: 2, nodeShells: 0 }),
    "Export or copy your 2 edited YAML drafts, then close them to continue.",
  );
  assert.equal(
    updateDisruptiveBlockReason("restart", { hasOpenDialog: false, editedYamlDrafts: 0, nodeShells: 1 }),
    "Close node shells and wait for cleanup before restarting.",
  );
  assert.equal(
    updateDisruptiveBlockReason("install", { hasOpenDialog: false, editedYamlDrafts: 0, nodeShells: 2 }),
    "Close node shells and wait for cleanup before installing & restarting.",
  );
});

test("assistant markdown allows only safe links and tokenizes GFM", () => {
  assert.equal(safeMarkdownHref("https://nodejs.org"), "https://nodejs.org");
  assert.equal(safeMarkdownHref("http://example.invalid/path"), "http://example.invalid/path");
  assert.equal(safeMarkdownHref("mailto:ops@example.invalid"), "mailto:ops@example.invalid");
  assert.equal(safeMarkdownHref("javascript:alert(1)"), null);
  assert.equal(safeMarkdownHref("  JavaScript:alert(1)"), null);
  assert.equal(safeMarkdownHref("data:text/html,<script>"), null);
  assert.equal(safeMarkdownHref("file:///etc/passwd"), null);
  assert.equal(safeMarkdownHref("https://ok.invalid/\u0000x"), null);
  const tokens = lexMarkdown("## Summary\n\n**bold** and `code`\n\n- item");
  assert.equal(tokens[0].type, "heading");
  assert.equal(tokens[0].depth, 2);
  assert.ok(tokens.some((token) => token.type === "list"));
});
