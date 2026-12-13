import assert from "node:assert/strict";
import test from "node:test";
import { searchThread, plainMessageText, hitSnippet, markParts } from "../src/lib/threadSearch.ts";

test("matches user and assistant messages newest first, case-insensitive", () => {
  const hits = searchThread(
    [
      { role: "user", content: "Run the Test suite" },
      { role: "system", content: "test system" },
      { role: "assistant", content: "All tests pass" },
      { role: "user", content: "nothing here" },
    ],
    "test",
  );
  assert.deepEqual(hits.map((h) => h.index), [2, 0]);
});

test("blank query finds nothing", () => {
  assert.deepEqual(searchThread([{ role: "user", content: "a" }], "  "), []);
});

test("tool-card markup is searched as text, never as tag names", () => {
  const card = '\n\n<details class="tool-result"><summary>exec — ls</summary><pre><code>a &lt;b&gt;</code></pre></details>';
  assert.equal(plainMessageText(card), "▸ exec — ls a <b>");
  assert.deepEqual(searchThread([{ role: "assistant", content: card }], "details"), []);
  assert.equal(searchThread([{ role: "assistant", content: card }], "<b>").length, 1);
});

test("snippet centers on the match with ellipses", () => {
  const text = "x".repeat(300) + "needle" + "y".repeat(300);
  const s = hitSnippet(text, "NEEDLE", 60);
  assert.ok(s.startsWith("…") && s.endsWith("…") && s.includes("needle"));
});

test("markParts splits every match", () => {
  assert.deepEqual(markParts("aXbx", "x"), [
    { t: "a", hit: false }, { t: "X", hit: true }, { t: "b", hit: false }, { t: "x", hit: true },
  ]);
});
