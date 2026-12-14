import assert from "node:assert/strict";
import test from "node:test";
import { dateJumpIndex, dateSeparators, dayLabels } from "../src/lib/dateSeparators.ts";

const at = (y: number, mo: number, d: number, h = 12, mi = 0): number =>
  new Date(y, mo, d, h, mi).getTime();

test("the first timestamped message gets a pill; the same local day does not repeat it", () => {
  const now = at(2026, 10, 6);
  const labels = dateSeparators(
    [
      { createdAt: at(2026, 10, 6, 9) },
      { createdAt: at(2026, 10, 6, 9, 5) },
      { createdAt: at(2026, 10, 6, 23, 59) }
    ],
    { now }
  );
  assert.deepEqual(labels, ["Today", null, null]);
});

test("a local midnight change starts a new pill (and formats as Yesterday)", () => {
  const now = at(2026, 10, 6);
  const labels = dateSeparators(
    [
      { createdAt: at(2026, 10, 5, 23, 59) },
      { createdAt: at(2026, 10, 6, 0, 1) }
    ],
    { now }
  );
  assert.deepEqual(labels, ["Yesterday", "Today"]);
});

test("older dates use Signal-style wording and append the year only when it differs", () => {
  const now = at(2026, 11, 12);
  const labels = dateSeparators(
    [
      { createdAt: at(2026, 10, 6) },
      { createdAt: at(2025, 11, 8) }
    ],
    { now }
  );
  assert.deepEqual(labels, ["Fri, 6 Nov", "Mon, 8 Dec 2025"]);
});

test("Today/Yesterday can be turned off", () => {
  const now = at(2026, 10, 6);
  const labels = dateSeparators(
    [
      { createdAt: at(2026, 10, 6, 9) },
      { createdAt: at(2026, 10, 5, 9) }
    ],
    { now, relative: false }
  );
  assert.deepEqual(labels, ["Fri, 6 Nov", "Thu, 5 Nov"]);
});

test("missing timestamps never invent a date and never crash", () => {
  const now = at(2026, 10, 6);
  const labels = dateSeparators(
    [
      { createdAt: null },
      { createdAt: undefined },
      {},
      { createdAt: Number.NaN },
      { createdAt: 0 }
    ],
    { now }
  );
  assert.deepEqual(labels, [null, null, null, null, null]);
});

test("the first timestamped row gets a pill even after old NULL rows", () => {
  const now = at(2026, 10, 6);
  const labels = dateSeparators(
    [{ createdAt: null }, {}, { createdAt: at(2026, 10, 6, 10) }, { createdAt: at(2026, 10, 6, 11) }],
    { now }
  );
  assert.deepEqual(labels, [null, null, "Today", null]);
});

test("a NULL row between timestamped rows does not suppress a day change", () => {
  const now = at(2026, 10, 6);
  const labels = dateSeparators(
    [
      { createdAt: at(2026, 10, 5, 10) },
      { createdAt: null },
      { createdAt: at(2026, 10, 6, 10) }
    ],
    { now }
  );
  assert.deepEqual(labels, ["Yesterday", null, "Today"]);
});

test("a rendered window compares against the message just before it", () => {
  const now = at(2026, 10, 6);
  const sameDay = dateSeparators([{ createdAt: at(2026, 10, 6, 10) }], {
    now,
    previous: { createdAt: at(2026, 10, 6, 8) }
  });
  assert.deepEqual(sameDay, [null], "an earlier page already showed this day");
  const nextDay = dateSeparators([{ createdAt: at(2026, 10, 6, 10) }], {
    now,
    previous: { createdAt: at(2026, 10, 5, 8) }
  });
  assert.deepEqual(nextDay, ["Today"]);
  const unknown = dateSeparators([{ createdAt: at(2026, 10, 6, 10) }], {
    now,
    previous: { createdAt: null }
  });
  assert.deepEqual(unknown, ["Today"], "first timestamped row in the loaded window");
});

test("custom Today/Yesterday labels are honored", () => {
  const now = at(2026, 10, 6);
  const labels = dateSeparators(
    [{ createdAt: at(2026, 10, 6) }, { createdAt: at(2026, 10, 5) }],
    { now, todayLabel: "Heute", yesterdayLabel: "Gestern" }
  );
  assert.deepEqual(labels, ["Heute", "Gestern"]);
});

test("dayLabels names every row's day, even when its separator lies above the window", () => {
  const now = at(2026, 10, 6);
  // the window starts mid-day: the previous message is today, so no pill renders
  const opts = { now, previous: { createdAt: at(2026, 10, 6, 8) } };
  const rows = [{ createdAt: at(2026, 10, 6, 9) }, {}, { createdAt: at(2026, 10, 6, 10) }];
  assert.deepEqual(dateSeparators(rows, opts), [null, null, null]);
  assert.deepEqual(dayLabels(rows, opts), ["Today", "Today", "Today"]);
  assert.deepEqual(
    dayLabels([{ createdAt: at(2026, 10, 5) }, {}, { createdAt: at(2026, 10, 6) }], { now }),
    ["Yesterday", "Yesterday", "Today"]
  );
  assert.deepEqual(dayLabels([{}, {}], { now }), [null, null]);
});

test("Jump to lands on the first message on or after the chosen day", () => {
  const now = at(2026, 11, 14, 15);
  const msgs = [
    { createdAt: at(2026, 9, 1) },   // 0: Oct 1
    { createdAt: null },             // 1: untimed
    { createdAt: at(2026, 10, 20) }, // 2: Nov 20
    { createdAt: at(2026, 11, 8) },  // 3: Dec 8
    { createdAt: at(2026, 11, 13, 23) }, // 4: yesterday
    { createdAt: at(2026, 11, 14, 0, 5) } // 5: today
  ];
  assert.equal(dateJumpIndex(msgs, "start", { now }), 0);
  assert.equal(dateJumpIndex(msgs, "today", { now }), 5);
  assert.equal(dateJumpIndex(msgs, "yesterday", { now }), 4);
  assert.equal(dateJumpIndex(msgs, "week", { now }), 3);
  assert.equal(dateJumpIndex(msgs, "month", { now }), 2);
  assert.equal(dateJumpIndex(msgs, "date", { now, date: "2026-11-01" }), 2);
  assert.equal(dateJumpIndex(msgs, "date", { now, date: "2027-01-01" }), "after", "all older");
  assert.equal(dateJumpIndex(msgs.slice(0, 5), "today", { now }), "after", "nothing today");
  assert.equal(dateJumpIndex(msgs, "date", { now, date: "nope" }), null);
  assert.equal(dateJumpIndex([{ createdAt: null }], "today", { now }), null);
});
