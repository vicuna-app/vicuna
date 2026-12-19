import { test } from "node:test";
import assert from "node:assert/strict";
import { hasWorkspace, serversOff, workspaceDefaultTitle } from "../src/lib/workspaceDefaults.ts";

test("No workspace / scratch / root never carry workspace defaults", () => {
  for (const w of [null, undefined, "", "  ", "/", "~", "/home/u/vicuna/scratch/abc123", "C:\\Users\\u\\vicuna\\scratch\\abc"]) {
    assert.equal(hasWorkspace(w), false, String(w));
  }
  assert.equal(hasWorkspace("/home/u/repos/app"), true);
  assert.equal(hasWorkspace("/home/u/repos/app/"), true);
});

test("tooltip names the folder, or explains why it is disabled", () => {
  assert.match(workspaceDefaultTitle("skills", "/w/app"), /in \/w\/app only/);
  assert.match(workspaceDefaultTitle("MCP servers", null), /no workspace/);
  assert.match(workspaceDefaultTitle("permission", "/w/app"), /permission switches/);
});

test("serversOff keeps only switched-off servers", () => {
  assert.deepEqual(serversOff({ a: false, b: true }), { a: false });
  assert.equal(serversOff({ b: true }), undefined);
  assert.equal(serversOff(undefined), undefined);
});
