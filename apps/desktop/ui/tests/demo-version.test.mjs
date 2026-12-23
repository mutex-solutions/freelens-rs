// Run with Node 24: node --test tests/demo-version.test.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { demo } from "../src/demo.ts";

const { version: current } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));

test("demo updater versions follow the app version", async (t) => {
  const events = new EventTarget();
  const call = (search, cmd, args = {}) => {
    globalThis.window = {
      location: { search },
      setTimeout: (fn) => setTimeout(fn, 0),
      dispatchEvent: (event) => events.dispatchEvent(event),
    };
    return demo(cmd, args);
  };
  t.after(() => delete globalThis.window);

  assert.equal(call("", "app_version"), current);
  const idle = call("", "update_check");
  assert.equal(idle.available, false);
  assert.equal(idle.current_version, current);

  const offered = call("?update=1", "update_check");
  assert.equal(offered.available, true);
  assert.equal(offered.current_version, current);
  assert.equal(offered.version.localeCompare(current, "en", { numeric: true }), 1);

  const expectedVersion = offered.version;
  const downloaded = await call("?update=1", "update_download", { expectedVersion });
  const installed = await call("?update=1", "update_install", { expectedVersion });
  for (const result of [downloaded, installed]) {
    assert.equal(result.version, offered.version);
    assert.equal(result.previous_version, current);
  }

  await assert.rejects(call("?update=1&fail=changed", "update_download", { expectedVersion }), (error) => {
    const [, from, to] = error.message.match(/^available update changed from (\S+) to (\S+); check for updates again$/);
    assert.equal(from, offered.version);
    assert.equal(to.localeCompare(from, "en", { numeric: true }), 1);
    return true;
  });
});
