import assert from "node:assert/strict";
import test from "node:test";
import { filterStoppedLiveTurns, workTurnReconcileAction } from "../src/lib/workReconcile.ts";

test("turn still starting (no backend turnId yet): always keep", () => {
  assert.equal(
    workTurnReconcileAction({ currentTurnId: undefined, liveTurnId: undefined, previouslyMissing: true }),
    "keep"
  );
  assert.equal(
    workTurnReconcileAction({ currentTurnId: undefined, liveTurnId: "t1", previouslyMissing: false, resyncIfLive: true }),
    "keep"
  );
});

test("same turn is still live on the server: keep normally, resync on wake/gap", () => {
  assert.equal(
    workTurnReconcileAction({ currentTurnId: "t1", liveTurnId: "t1", previouslyMissing: false }),
    "keep"
  );
  assert.equal(
    workTurnReconcileAction({ currentTurnId: "t1", liveTurnId: "t1", previouslyMissing: true }),
    "keep"
  );
  assert.equal(
    workTurnReconcileAction({ currentTurnId: "t1", liveTurnId: "t1", previouslyMissing: false, resyncIfLive: true }),
    "resync"
  );
});

test("turn disappeared from work_agent_live: grace on first miss, settle on second", () => {
  assert.equal(
    workTurnReconcileAction({ currentTurnId: "t1", liveTurnId: undefined, previouslyMissing: false }),
    "grace"
  );
  assert.equal(
    workTurnReconcileAction({ currentTurnId: "t1", liveTurnId: undefined, previouslyMissing: true }),
    "settle"
  );
});

test("a newer turn already owns the session on the server: settle immediately", () => {
  assert.equal(
    workTurnReconcileAction({ currentTurnId: "t1", liveTurnId: "t2", previouslyMissing: false }),
    "settle"
  );
  assert.equal(
    workTurnReconcileAction({ currentTurnId: "t1", liveTurnId: "t2", previouslyMissing: false, resyncIfLive: true }),
    "settle"
  );
});

test("a hard-stopped turn still reported live is never reattached", () => {
  const stopped = new Map([["chat", "t1"]]);
  const live = { chat: { turnId: "t1", channel: "c1" }, other: { turnId: "t9", channel: "c9" } };
  const out = filterStoppedLiveTurns(live, stopped);
  assert.deepEqual(Object.keys(out), ["other"], "the stopped turn is hidden, other sessions stay");
  assert.deepEqual(live.chat.turnId, "t1", "input map is not mutated");
  assert.equal(stopped.get("chat"), "t1", "still stopped while the server reports it live");

  // the server finished winding it down: the tombstone clears itself
  const gone = filterStoppedLiveTurns({ other: { turnId: "t9" } }, stopped);
  assert.deepEqual(Object.keys(gone), ["other"]);
  assert.equal(stopped.has("chat"), false);

  // a newer turn in the same session is shown, never hidden by the old id
  const stopped2 = new Map([["chat", "t1"]]);
  const newer = filterStoppedLiveTurns({ chat: { turnId: "t2" } }, stopped2);
  assert.equal(newer.chat.turnId, "t2");
  assert.equal(stopped2.has("chat"), false);
});
