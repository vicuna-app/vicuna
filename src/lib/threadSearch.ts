// In-session search (Telegram-style "search in chat"): pure rules, node-tested
// via node-tests/threadSearch.test.ts. Results are newest first; the UI
// scrolls to `index` and flashes that message row.

export interface SearchableMsg {
  role: string;
  content: string;
  createdAt?: number;
}

export interface ThreadHit {
  /** index into the session's messages */
  index: number;
  role: string;
  snippet: string;
  createdAt?: number;
}

/** Visible text of a stored message: tool-card HTML/markdown markup collapsed
 *  to plain words, so a search for "exec" finds the card's summary text but
 *  never matches tag or attribute names. */
export function plainMessageText(content: string): string {
  return content
    .replace(/<summary[^>]*>/gi, "▸ ")
    .replace(/<[^>]+>/g, " ")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ")
    .trim();
}

/** ~`width` chars around the first match, with ellipses where cut. */
export function hitSnippet(text: string, q: string, width = 140): string {
  const at = text.toLowerCase().indexOf(q.toLowerCase());
  if (at < 0 || text.length <= width) return text.slice(0, width) + (text.length > width ? "…" : "");
  const start = Math.max(0, Math.min(at - Math.floor(width / 3), text.length - width));
  const end = Math.min(text.length, start + width);
  return (start > 0 ? "…" : "") + text.slice(start, end) + (end < text.length ? "…" : "");
}

/** Case-insensitive substring search over user + assistant messages, newest
 *  first. Blank queries return nothing. */
export function searchThread(messages: readonly SearchableMsg[], query: string, limit = 500): ThreadHit[] {
  const q = query.trim();
  if (!q) return [];
  const ql = q.toLowerCase();
  const hits: ThreadHit[] = [];
  for (let i = messages.length - 1; i >= 0 && hits.length < limit; i--) {
    const m = messages[i];
    if (m.role !== "user" && m.role !== "assistant") continue;
    const text = plainMessageText(m.content ?? "");
    if (!text.toLowerCase().includes(ql)) continue;
    hits.push({ index: i, role: m.role, snippet: hitSnippet(text, q), createdAt: m.createdAt });
  }
  return hits;
}

/** Short Telegram-style time label: time today, weekday this week, else date. */
export function hitTime(at: number | undefined, now = Date.now()): string {
  if (!at) return "";
  const d = new Date(at);
  const n = new Date(now);
  if (d.toDateString() === n.toDateString()) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (now - at < 6 * 86400000) return d.toLocaleDateString([], { weekday: "short" });
  return d.toLocaleDateString([], { month: "short", day: "numeric", ...(d.getFullYear() !== n.getFullYear() ? { year: "numeric" } : {}) });
}

/** Split `text` into alternating plain/match parts for highlighting. */
export function markParts(text: string, q: string): { t: string; hit: boolean }[] {
  const needle = q.trim().toLowerCase();
  if (!needle) return [{ t: text, hit: false }];
  const out: { t: string; hit: boolean }[] = [];
  const low = text.toLowerCase();
  let pos = 0;
  for (let at = low.indexOf(needle); at >= 0; at = low.indexOf(needle, at + needle.length)) {
    if (at > pos) out.push({ t: text.slice(pos, at), hit: false });
    out.push({ t: text.slice(at, at + needle.length), hit: true });
    pos = at + needle.length;
  }
  if (pos < text.length) out.push({ t: text.slice(pos), hit: false });
  return out;
}
