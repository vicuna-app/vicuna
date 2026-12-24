// In-app editor state rules (src/lib/editorModel.ts). Run: `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  EDITOR_MAX_BYTES,
  VIM_PREF_KEY,
  escapeAction,
  fileBase,
  formatDuration,
  isDirty,
  isMarkdownPath,
  mediaKind,
  readOnlyReason,
  readVimPref,
  saveAction,
  writeVimPref
} from "../src/lib/editorModel.ts";

function memStore() {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), m };
}

test("vim pref defaults off and round-trips", () => {
  const s = memStore();
  assert.equal(readVimPref(s), false);
  writeVimPref(s, true);
  assert.equal(s.m.get(VIM_PREF_KEY), "1");
  assert.equal(readVimPref(s), true);
  writeVimPref(s, false);
  assert.equal(readVimPref(s), false);
  // missing / throwing storage never breaks the editor
  assert.equal(readVimPref(null), false);
  const broken = { getItem: () => { throw new Error("x"); }, setItem: () => { throw new Error("x"); } };
  assert.equal(readVimPref(broken), false);
  writeVimPref(broken, true);
});

test("Esc closes the editor only outside Vim mode", () => {
  assert.equal(escapeAction(false, false, false), "close");
  assert.equal(escapeAction(true, false, false), "none");
  assert.equal(escapeAction(true, true, false), "dismiss-conflict");
  assert.equal(escapeAction(true, false, true), "dismiss-confirm");
});

test("dirty tracks the saved baseline, not edit history", () => {
  assert.equal(isDirty("a", "a"), false);
  assert.equal(isDirty("ab", "a"), true);
  // typed then undone back to the saved text → clean again
  assert.equal(isDirty("a", "a"), false);
});

test("truncated or oversized files open read-only", () => {
  assert.equal(readOnlyReason(false, 10), null);
  assert.equal(readOnlyReason(false, EDITOR_MAX_BYTES), null);
  assert.match(readOnlyReason(true, 10) ?? "", /Read-only/);
  assert.match(readOnlyReason(false, EDITOR_MAX_BYTES + 1) ?? "", /512KB/);
});

test("save detects on-disk changes before writing", () => {
  assert.equal(saveAction("x", "x", "x"), "clean");
  assert.equal(saveAction("y", "x", "x"), "save");
  assert.equal(saveAction("y", "x", null), "save");
  assert.equal(saveAction("y", "x", "z"), "conflict");
  // disk moved even though the buffer is clean: still a conflict (reload offer)
  assert.equal(saveAction("x", "x", "z"), "conflict");
});

test("fileBase handles both separators", () => {
  assert.equal(fileBase("src/lib/a.ts"), "a.ts");
  assert.equal(fileBase("src\\lib\\b.rs"), "b.rs");
  assert.equal(fileBase("c.md"), "c.md");
});

test("isMarkdownPath matches .md/.markdown only", () => {
  assert.equal(isMarkdownPath("README.md"), true);
  assert.equal(isMarkdownPath("docs\\Guide.MARKDOWN"), true);
  assert.equal(isMarkdownPath("src/a.ts"), false);
  assert.equal(isMarkdownPath("notes.md.bak"), false);
  assert.equal(isMarkdownPath("md"), false);
});

test("font size pref clamps and round-trips", async () => {
  const m = await import("../src/lib/editorModel.ts");
  const mem = new Map<string, string>();
  const store = { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => void mem.set(k, v) };
  assert.equal(m.readFontPref(store), m.EDITOR_FONT_DEFAULT);
  m.writeFontPref(store, 99);
  assert.equal(m.readFontPref(store), m.EDITOR_FONT_MAX);
  mem.set("vicuna-editor-font-size", "junk");
  assert.equal(m.readFontPref(store), m.EDITOR_FONT_DEFAULT);
  assert.equal(m.clampEditorFont(2), m.EDITOR_FONT_MIN);
});

test("mediaKind covers common video and audio, never TypeScript", () => {
  for (const f of ["a.mp4", "x/B.MOV", "c.mkv", "d.webm", "e.m4v", "f.avi", "g.mpeg", "h.mpg", "i.ogv"]) assert.equal(mediaKind(f), "video", f);
  for (const f of ["a.mp3", "b.wav", "c.flac", "d.opus", "e.m4a", "f.ogg"]) assert.equal(mediaKind(f), "audio", f);
  for (const f of ["a.ts", "mp4", "a.mp4.txt", "b.png"]) assert.equal(mediaKind(f), null, f);
});

test("formatDuration", () => {
  assert.equal(formatDuration(7.4), "0:07");
  assert.equal(formatDuration(3725), "1:02:05");
  assert.equal(formatDuration(Infinity), "");
});
