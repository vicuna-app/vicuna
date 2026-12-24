/** Follow-ups typed while a Work turn runs. The server-side setting
 *  (`WorkEngineInfo.sendNow`, default on) decides whether the agent reads
 *  them once its running command ends, or only when it has finished. The
 *  chip's ↑ interrupts at once either way. */

/** Missing (older server) = on, the default. */
export function followUpSendsNow(info: { sendNow?: boolean } | null | undefined): boolean {
  return info?.sendNow ?? true;
}

/** `/send_now` (optionally followed by a message) typed into the composer
 *  while a turn runs. Returns the extra text, or null when it isn't the
 *  command. */
export function parseSendNow(text: string): { rest: string } | null {
  const m = /^\/send_now(?:@\S+)?(?:\s+([\s\S]*))?$/.exec(text.trim());
  return m ? { rest: (m[1] ?? "").trim() } : null;
}

export function runningPlaceholder(sendNow: boolean): string {
  return sendNow
    ? "Send a follow-up — the agent reads it once the current command finishes…"
    : "Queue a follow-up — it joins when the agent finishes (/send_now sends it now)…";
}

/** `afterStep`: every shown message goes in once the running command ends. */
export function queuedHint(sendNow: boolean, afterStep = false): string {
  if (sendNow) return "interrupting the agent…";
  return afterStep
    ? "waiting for the current command to finish · ↑ interrupts now"
    : "queued · joins when the agent finishes · ↑ interrupts now";
}

/** The session that queued a message into another session's running turn
 *  (vicuna-mcp `manage_sessions` send). Absent = the user's own follow-up. */
export type QueuedFrom = { id: string; title?: string };

/** Label of a queued chip sent by another session; null for the user's own. */
export function queuedFromLabel(from: QueuedFrom | null | undefined): string | null {
  if (!from || !from.id) return null;
  const title = (from.title ?? "").trim() || "another session";
  return `Queued from ${title} · the agent will read it`;
}

export type QueuedEntry<M> = { chatId: string; id: string; msg: M; from?: QueuedFrom; remote?: boolean; afterStep?: boolean };

/** Merge a server `queued` event (or a reattach snapshot's `pendingQueue`
 *  row) into the queued list: once per id, so the window that queued it
 *  locally never shows it twice. Rows arriving this way are `remote`. */
export function mergeQueued<M>(
  list: QueuedEntry<M>[],
  chatId: string,
  row: { id?: string; message?: M | null; from?: QueuedFrom | null; afterStep?: boolean }
): QueuedEntry<M>[] {
  if (!row.id || !row.message) return list;
  const at = list.findIndex((q) => q.id === row.id);
  if (at >= 0) {
    // the local copy may not know its sender yet
    if (!row.from || list[at].from) return list;
    const next = [...list];
    next[at] = { ...list[at], from: row.from };
    return next;
  }
  return [...list, { chatId, id: row.id, msg: row.message, ...(row.from?.id ? { from: row.from } : {}), ...(row.afterStep ? { afterStep: true } : {}), remote: true }];
}

/** Mark (or unmark) queued messages as going in after the current step. */
export function markAfterStep<M>(list: QueuedEntry<M>[], ids: string[], on = true): QueuedEntry<M>[] {
  return list.map((q) => (ids.includes(q.id) && !!q.afterStep !== on ? { ...q, afterStep: on } : q));
}
