import assert from "node:assert/strict";
import test from "node:test";
import { chatMessageCount, parseServerChatListResponse } from "../src/lib/chatList.ts";

test("chatMessageCount uses messageCount for compact partial chats and messages.length otherwise", () => {
  assert.equal(chatMessageCount(null), 0);
  assert.equal(chatMessageCount(undefined), 0);
  assert.equal(chatMessageCount({ messages: [{}, {}] }), 2);
  assert.equal(chatMessageCount({ messages: [], partial: true, messageCount: 42 }), 42);
  assert.equal(chatMessageCount({ messages: [], partial: true, messageCount: 0 }), 0);
  // Full chat ignores any stale messageCount
  assert.equal(chatMessageCount({ messages: [{}], partial: false, messageCount: 99 }), 1);
  // Legacy preview partial row without messageCount falls back to messages.length
  assert.equal(chatMessageCount({ messages: [{}, {}, {}], partial: true }), 3);
});

test("parseServerChatListResponse handles unchanged, compact, legacy array, and invalid payloads", () => {
  assert.deepEqual(
    parseServerChatListResponse({ unchanged: true, etag: "abc123" }),
    { rows: null, unchanged: true, etag: "abc123", compact: true }
  );
  assert.deepEqual(
    parseServerChatListResponse({ chats: [{ id: "1" }], etag: "def456" }),
    { rows: [{ id: "1" }], unchanged: false, etag: "def456", compact: true }
  );
  assert.deepEqual(
    parseServerChatListResponse([{ id: "1" }]),
    { rows: [{ id: "1" }], unchanged: false, etag: null, compact: false }
  );
  assert.deepEqual(
    parseServerChatListResponse(null),
    { rows: [], unchanged: false, etag: null, compact: false }
  );
});
