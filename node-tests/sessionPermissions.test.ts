import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { chatExtraJson, parseChatExtra, sessionPermissions } from "../src/lib/leadSessions.ts";

test("session permission defaults follow lead status and do not override stored values", () => {
  assert.deepEqual(sessionPermissions({}), { read: true, message: false, remote: false, reportHops: 5 });
  assert.deepEqual(sessionPermissions({ role: "lead" }), { read: true, message: true, remote: false, reportHops: 5 });
  assert.equal(sessionPermissions({ role: "lead", permissions: { remote: true } }).remote, true);
  assert.deepEqual(sessionPermissions({ role: "lead", permissions: { message: false } }), { read: true, message: false, remote: false, reportHops: 5 });
  assert.deepEqual(sessionPermissions({ permissions: { read: false, message: true, reportHops: 8 } }), { read: false, message: true, remote: false, reportHops: 8 });
  assert.equal(sessionPermissions({ permissions: { reportHops: 999 } }).reportHops, 50);
  assert.equal(sessionPermissions({ permissions: { reportHops: -3 } }).reportHops, 0);
});

test("permissions persist in session extra JSON", () => {
  const raw = chatExtraJson({ role: "lead", permissions: { read: false, message: false } });
  assert.deepEqual(parseChatExtra(raw), { role: "lead", permissions: { read: false, message: false } });
});

test("the remote-servers and reportHops permissions round-trip through extra JSON", () => {
  const raw = chatExtraJson({ role: "lead", permissions: { remote: true, reportHops: 7 } });
  assert.deepEqual(parseChatExtra(raw), { role: "lead", permissions: { remote: true, reportHops: 7 } });
});

test("sidebar menu exposes the permissions modal and both toggles", async () => {
  const read = (f: string) => readFile(new URL(`../src/lib/${f}`, import.meta.url), "utf8");
  const app = await read("ChatApp.svelte");
  const menu = await read("SessionContextMenu.svelte");
  const modal = await read("PermissionsModal.svelte");
  assert.ok(app.includes("<SessionContextMenu"));
  assert.ok(menu.includes('data-testid="permissions-item"'));
  assert.match(menu, /\{#if serverPersist\}\s*<button class="ctx-item" data-testid="permissions-item"/);
  assert.ok(app.includes("<PermissionsModal"));
  assert.ok(modal.includes('data-testid="permissions-modal"'));
  assert.ok(modal.includes('data-testid="permission-read"'));
  assert.ok(modal.includes('data-testid="permission-message"'));
  assert.ok(modal.includes('data-testid="permission-report-hops"'));
  assert.ok(modal.includes('data-testid="permission-remote"'));
  assert.ok(app.includes('window.addEventListener("keydown", onEscape, true)'));
  assert.ok(app.includes("[data-testid=\"permission-read\"]')?.focus()"));
});

test("per-server switches survive a parse/save round trip", () => {
  const raw = JSON.parse(chatExtraJson({ permissions: { remote: true, servers: { deck: false, vps: true } } } as any)!);
  // only "off" is kept (on is the default); it must not be dropped, or the
  // switch flips back on every time the session is re-read from the server
  const parsed = parseChatExtra(raw);
  assert.deepEqual(parsed, { permissions: { remote: true, servers: { deck: false } } });
  assert.deepEqual(parseChatExtra(JSON.parse(chatExtraJson(parsed)!)), parsed);
  assert.deepEqual(parseChatExtra({ permissions: { servers: { a: true, b: "no" } } }), {});
  assert.deepEqual(parseChatExtra({ permissions: { servers: ["x"] } }), {});
});
