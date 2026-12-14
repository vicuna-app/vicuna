// Signal-style date pills for the transcript. Pure and timezone-aware: the
// local calendar day comes from `Date`'s local components, never UTC.
//
// Only messages that actually carry a `createdAt` (epoch ms) participate.
// Rows saved before per-message timestamps existed stay NULL: they never get
// a date invented for them, and a transcript whose rows all predate the
// column simply shows no separators.

export interface DatedMessage {
  createdAt?: number | null;
}

export interface DateSeparatorOptions {
  /** Clock used for Today/Yesterday and "current year". Default `Date.now()`. */
  now?: number;
  /** Message immediately before the first rendered row (windowed history). */
  previous?: DatedMessage | null;
  /** Use "Today"/"Yesterday" instead of the date (default true). */
  relative?: boolean;
  todayLabel?: string;
  yesterdayLabel?: string;
}

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** A timestamp we can trust. Missing/nonsense values stay undefined rather
 *  than becoming 1970 (which would invent a date for an old row). */
function timestampOf(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null;
}

/** Local calendar day as a UTC-based ordinal: DST-safe and comparable. */
function localDay(ms: number): number {
  const d = new Date(ms);
  return Math.floor(Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86_400_000);
}

function formatDateLabel(ts: number, now: number, opts: DateSeparatorOptions): string {
  const d = new Date(ts);
  const day = localDay(ts);
  const today = localDay(now);
  if (opts.relative !== false) {
    if (day === today) return opts.todayLabel ?? "Today";
    if (day === today - 1) return opts.yesterdayLabel ?? "Yesterday";
  }
  const year = d.getFullYear() === new Date(now).getFullYear() ? "" : ` ${d.getFullYear()}`;
  return `${WEEKDAYS[d.getDay()]}, ${d.getDate()} ${MONTHS[d.getMonth()]}${year}`;
}

/**
 * One label per message, aligned by index: the text to show above that row,
 * or null for no pill. A pill appears before the first timestamped message
 * and whenever the local day differs from the previous timestamped message.
 */
export function dateSeparators(
  messages: readonly DatedMessage[],
  opts: DateSeparatorOptions = {}
): Array<string | null> {
  const now = opts.now ?? Date.now();
  const labels: Array<string | null> = new Array(messages.length).fill(null);
  let previous = timestampOf(opts.previous?.createdAt);
  let seen = previous != null;
  for (let i = 0; i < messages.length; i++) {
    const ts = timestampOf(messages[i]?.createdAt);
    if (ts == null) continue;
    if (!seen || (previous != null && localDay(ts) !== localDay(previous))) {
      labels[i] = formatDateLabel(ts, now, opts);
    }
    seen = true;
    previous = ts;
  }
  return labels;
}

/**
 * The day label of every row, aligned by index: a row without its own
 * timestamp inherits the last known day (starting from `previous`). Used by
 * the floating pill, which must name the visible day even when that day's
 * separator lies outside the rendered window.
 */
export function dayLabels(
  messages: readonly DatedMessage[],
  opts: DateSeparatorOptions = {}
): Array<string | null> {
  const now = opts.now ?? Date.now();
  let previous = timestampOf(opts.previous?.createdAt);
  let current = previous != null ? formatDateLabel(previous, now, opts) : null;
  return messages.map((m) => {
    const ts = timestampOf(m?.createdAt);
    if (ts != null && (previous == null || localDay(ts) !== localDay(previous))) current = formatDateLabel(ts, now, opts);
    if (ts != null) previous = ts;
    return current;
  });
}

export type DateJump = "today" | "yesterday" | "week" | "month" | "start" | "date";

/** Local midnight of the day `daysAgo` before `now` (or of `date` = YYYY-MM-DD). */
function jumpDayStart(kind: DateJump, now: number, date?: string): number | null {
  const d = new Date(now);
  if (kind === "date") {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date ?? "");
    return m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])).getTime() : null;
  }
  const back = kind === "today" ? 0 : kind === "yesterday" ? 1 : kind === "week" ? 7 : 0;
  const start = new Date(d.getFullYear(), d.getMonth() - (kind === "month" ? 1 : 0), d.getDate() - back);
  return start.getTime();
}

/**
 * The message index a "Jump to" pick lands on: the first timestamped message
 * on or after the chosen day. "start" is always the first message. "after"
 * when the whole transcript is older than that day (nothing to land on: the
 * caller goes to the latest message and says so); null when no message
 * carries a timestamp (nothing to anchor a date to).
 */
export function dateJumpIndex(
  messages: readonly DatedMessage[],
  kind: DateJump,
  opts: { now?: number; date?: string } = {}
): number | "after" | null {
  if (!messages.length) return null;
  if (kind === "start") return 0;
  const from = jumpDayStart(kind, opts.now ?? Date.now(), opts.date);
  if (from == null) return null;
  let dated = false;
  for (let i = 0; i < messages.length; i++) {
    const ts = timestampOf(messages[i]?.createdAt);
    if (ts == null) continue;
    if (ts >= from) return i;
    dated = true;
  }
  return dated ? "after" : null;
}
