// Pure helpers for compact server chat lists (`chats_list { compact: true }`)
// and conditional ETag responses. Zero runtime imports so plain Node tests can
// import this module directly.

export interface ServerChatListResult {
  rows: any[] | null;
  unchanged: boolean;
  etag: string | null;
  compact: boolean;
}

/** Message count for both full chats and compact partial server rows. */
export function chatMessageCount(
  c: { messages: unknown[]; partial?: boolean; messageCount?: number } | null | undefined
): number {
  if (!c) return 0;
  return c.partial && typeof c.messageCount === "number" ? c.messageCount : c.messages.length;
}

/** Pure parser for `chats_list` responses: handles conditional `{ unchanged: true, etag }`,
 *  compact `{ chats, etag }`, and legacy `Chat[]` arrays. */
export function parseServerChatListResponse(raw: unknown): ServerChatListResult {
  if (Array.isArray(raw)) {
    return { rows: raw, unchanged: false, etag: null, compact: false };
  }
  if (raw && typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const etag = typeof obj.etag === "string" && obj.etag ? obj.etag : null;
    if (obj.unchanged === true) {
      return { rows: null, unchanged: true, etag, compact: true };
    }
    if (Array.isArray(obj.chats)) {
      return { rows: obj.chats, unchanged: false, etag, compact: true };
    }
  }
  return { rows: [], unchanged: false, etag: null, compact: false };
}
