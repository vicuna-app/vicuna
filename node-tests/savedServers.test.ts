import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { NO_SAVED_SERVERS, addableServers, remotePermissionText, serverHost } from "../src/lib/savedServers.ts";

const root = new URL("..", import.meta.url).pathname;
const modal = readFileSync(root + "src/lib/PermissionsModal.svelte", "utf8");
const bridge = readFileSync(root + "src/lib/bridge.ts", "utf8");

const deck = { id: "d", url: "https://deck.ts.net:8443", name: "Deck" };
const vps = { id: "v", url: "https://vps.ts.net:8443", name: "VPS" };
const mac = { id: "m", url: "http://mac:7421", name: "Mac" };

test("label names the session's server, not 'this machine'", () => {
  assert.equal(remotePermissionText("Deck", true), "Servers saved on Deck (where this session runs)");
  assert.match(remotePermissionText("x", false), /this computer/);
  assert.ok(!modal.includes("saved on this machine"));
});

test("addable = client servers the session's server lacks, minus itself, deduped by url", () => {
  assert.deepEqual(addableServers([deck, vps, mac], [{ ...vps, id: "other", url: "https://VPS.ts.net:8443/" }], "d"), [mac]);
  assert.deepEqual(addableServers([deck, vps], [], "d"), [vps]);
  assert.deepEqual(addableServers([deck], [], null).length, 1);
});

test("host shown without scheme", () => {
  assert.equal(serverHost("https://deck.ts.net:8443/"), "deck.ts.net:8443");
});

test("modal renders empty, list and add states; add is remote-only and click-driven", () => {
  assert.equal(NO_SAVED_SERVERS, "This server has no saved servers, so this permission does nothing yet.");
  assert.ok(modal.includes('data-testid="saved-servers-empty"'));
  assert.ok(modal.includes('data-testid="saved-servers-list"'));
  assert.ok(modal.includes("{#if remoteServerId && addable.length > 0}"));
  assert.ok(modal.includes("onclick={() => addToServer(sv.id)}"));
  assert.ok(!/\.token\b|token:/.test(modal), "modal never handles tokens");
});

test("share command passes ids only (token stays Rust-side) and is desktop-local", () => {
  assert.match(bridge, /invoke<ServerInfo\[\]>\("server_share_saved", \{ targetId, sourceId \}\)/);
  assert.match(bridge, /"server_share_saved",/);
});
