// node --test: a run log kept as line numbers (`npm run test:unit`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { mergeLog, nextLine, type LogView } from "./runLog.ts";

const lines = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => `line ${from + i}`);
const slice = (seq: number, start: number, end: number) => ({ seq, start, total: end, lines: lines(start, end) });

test("the first slice is taken whole, cut to the last `keep` lines", () => {
  assert.deepEqual(mergeLog(null, slice(7, 1800, 2000), 200), { seq: 7, first: 1800, lines: lines(1800, 2000) });
  assert.deepEqual(mergeLog(null, slice(7, 0, 500), 200), { seq: 7, first: 300, lines: lines(300, 500) });
  assert.equal(nextLine(null), 0);
});

test("new lines are added after the held ones and the oldest fall off", () => {
  const held = mergeLog(null, slice(7, 1800, 2000), 200);
  assert.equal(nextLine(held), 2000);
  const next = mergeLog(held, slice(7, 2000, 2003), 200);
  assert.deepEqual(next, { seq: 7, first: 1803, lines: lines(1803, 2003) });
  // Fewer than `keep` held: nothing falls off.
  const small = mergeLog(mergeLog(null, slice(7, 0, 3), 200), slice(7, 3, 5), 200);
  assert.deepEqual(small, { seq: 7, first: 0, lines: lines(0, 5) });
});

test("a slice that adds nothing keeps the very same view (no re-render)", () => {
  const held = mergeLog(null, slice(7, 0, 10), 200);
  assert.equal(mergeLog(held, slice(7, 10, 10), 200), held);
  // A late answer that overlaps what is held adds only the lines after it.
  assert.equal(mergeLog(held, slice(7, 5, 10), 200), held);
  assert.deepEqual(mergeLog(held, slice(7, 5, 12), 200).lines, lines(0, 12));
});

test("another run, or a gap past the held lines, replaces the view", () => {
  const held: LogView = mergeLog(null, slice(7, 0, 10), 200);
  assert.deepEqual(mergeLog(held, slice(8, 0, 2), 200), { seq: 8, first: 0, lines: lines(0, 2) });
  // More than `max` lines came since the last ask: the server sends the last ones only.
  assert.deepEqual(mergeLog(held, slice(7, 900, 1100), 200), { seq: 7, first: 900, lines: lines(900, 1100) });
});
