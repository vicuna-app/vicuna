import assert from "node:assert/strict";
import test from "node:test";
import { MESSAGE_PAGE, renderStart, earlierStart, windowRows } from "../src/lib/messageWindow.ts";

test("a long full session renders its last page", () => {
  assert.equal(renderStart(100, null, false, null), 100 - MESSAGE_PAGE);
  assert.equal(renderStart(5, null, false, null), 0);
  assert.equal(renderStart(100, 30, false, null), 30);
  // a chosen start past the end (messages deleted) clamps
  assert.equal(renderStart(10, 50, false, null), 10);
});

test("a loading session waits for its preview and never renders before it", () => {
  assert.equal(renderStart(100, null, true, null), null);
  assert.equal(renderStart(100, null, true, 60), 80);
  assert.equal(renderStart(100, 20, true, 60), 60);
});

test("scrolling up adds a page, down to the floor", () => {
  assert.equal(earlierStart(80), 80 - MESSAGE_PAGE);
  assert.equal(earlierStart(5), 0);
  assert.equal(earlierStart(70, 60), 60);
});

test("rows carry real indices and preview text past the offset", () => {
  const msgs = ["a", "b", "c", "d"];
  assert.deepEqual(windowRows(msgs, 2, null), [{ i: 2, m: "c" }, { i: 3, m: "d" }]);
  assert.deepEqual(windowRows(msgs, 1, { offset: 2, messages: ["C", "D"] }), [{ i: 1, m: "b" }, { i: 2, m: "C" }, { i: 3, m: "D" }]);
});

test("compact partial chats (empty messages, total count) render their tail preview seamlessly", () => {
  assert.equal(renderStart(100, null, true, 60), 80);
  const preview = { offset: 60, messages: Array.from({ length: 40 }, (_, k) => `m${60 + k}`) };
  const rows = windowRows<string>([], 80, preview, 100);
  assert.equal(rows.length, 20);
  assert.deepEqual(rows[0], { i: 80, m: "m80" });
  assert.deepEqual(rows[19], { i: 99, m: "m99" });
  // Indices before preview.offset with empty messages are skipped rather than emitting undefined
  assert.deepEqual(windowRows<string>([], 58, { offset: 60, messages: ["m60"] }, 61), [{ i: 60, m: "m60" }]);
});
