// node --test: a schedule's words and checks (`npm run test:unit`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { describeSchedule, localStamp, newSchedule, nextRunText, parseStamp, parseTime, parseTimes, resultText, sameRule, scheduleProblem } from "./schedule.ts";
import type { Schedule } from "../model/types.ts";

// Keys with their values, so a sentence can be read in the assertion; ICU's narrow spaces as plain ones.
const tr = (key: string, vars: Record<string, string | number> = {}) =>
  `${key}(${Object.entries(vars).map(([k, v]) => `${k}=${String(v).replace(/[\u202f\u00a0]/g, " ")}`).join(";")})`;
const local = (y: number, mo: number, d: number, h = 0, m = 0) => new Date(y, mo - 1, d, h, m).getTime();
const base = (over: Partial<Schedule>): Schedule => ({ ...newSchedule(local(2026, 12, 5)), enabled: true, ...over });

test("times read on the 24-hour clock, sorted and once each", () => {
  assert.equal(parseTime("9:05"), "09:05");
  assert.equal(parseTime(" 23:59 "), "23:59");
  for (const bad of ["24:00", "9:5", "9", "09:60", "noon", "-1:00", ""]) assert.equal(parseTime(bad), null, bad);
  assert.deepEqual(parseTimes("18:00, 9:00 09:00;12:30"), ["09:00", "12:30", "18:00"]);
  assert.equal(parseTimes(""), null);
  assert.equal(parseTimes("9:00, lunch"), null);
});

test("a one-time stamp is local and a date that does not exist is refused", () => {
  const at = local(2026, 12, 24, 9, 30);
  assert.equal(localStamp(at), "2026-12-24T09:30");
  assert.equal(parseStamp("2026-12-24T09:30"), at);
  assert.equal(parseStamp("2026-02-31T09:30"), null);
  assert.equal(parseStamp("2026-12-24 09:30"), null);
});

test("an enabled schedule says what is missing; an off one never does", () => {
  const now = local(2026, 12, 5, 12);
  assert.equal(scheduleProblem(base({ enabled: false, kind: "weekly", days: [] }), now), null);
  assert.equal(scheduleProblem(base({ kind: "once", at: "soon" }), now), "schedule.problemAt");
  assert.equal(scheduleProblem(base({ kind: "once", at: "2026-12-05T11:00" }), now), "schedule.problemPast");
  assert.equal(scheduleProblem(base({ kind: "once", at: "2026-12-05T13:00" }), now), null);
  assert.equal(scheduleProblem(base({ kind: "interval", every_minutes: 0 }), now), "schedule.problemEvery");
  assert.equal(scheduleProblem(base({ kind: "interval", every_minutes: 1.5 }), now), "schedule.problemEvery");
  assert.equal(scheduleProblem(base({ kind: "interval", every_minutes: 90 }), now), null);
  assert.equal(scheduleProblem(base({ kind: "daily", times: [] }), now), "schedule.problemTimes");
  assert.equal(scheduleProblem(base({ kind: "weekly", days: [] }), now), "schedule.problemDays");
  assert.equal(scheduleProblem(base({ kind: "weekly", days: [1] }), now), null);
});

test("a rule is the same whatever computer holds it", () => {
  const a = base({ device_id: "a", device_name: "Office", since: 1 });
  assert.ok(sameRule(a, { ...a, device_id: "b", since: 99 }));
  assert.ok(!sameRule(a, { ...a, times: ["10:00"] }));
  assert.ok(!sameRule(a, { ...a, enabled: false }));
  assert.ok(sameRule(null, undefined));
  assert.ok(!sameRule(a, null));
});

test("the rule in words", () => {
  const en = "en-US";
  assert.equal(describeSchedule(base({ kind: "interval", every_minutes: 30 }), tr, en), "schedule.describeEvery(every=format.durationMinutes(m=30))");
  assert.equal(describeSchedule(base({ kind: "interval", every_minutes: 90 }), tr, en), "schedule.describeEvery(every=format.durationHoursMinutes(h=1;m=30))");
  assert.equal(describeSchedule(base({ kind: "daily", times: ["09:00", "18:00"] }), tr, en), "schedule.describeDays(days=schedule.everyDay();times=9:00 AM, 6:00 PM)");
  assert.equal(describeSchedule(base({ kind: "weekly", days: [5, 1, 2, 3, 4], times: ["09:00"] }), tr, en), "schedule.describeDays(days=schedule.weekdays();times=9:00 AM)");
  assert.equal(describeSchedule(base({ kind: "weekly", days: [7, 6], times: ["09:00"] }), tr, en), "schedule.describeDays(days=schedule.weekends();times=9:00 AM)");
  assert.equal(describeSchedule(base({ kind: "weekly", days: [5, 1, 3], times: ["09:00"] }), tr, en), "schedule.describeDays(days=Mon, Wed, Fri;times=9:00 AM)");
  assert.equal(describeSchedule(base({ kind: "once", at: "2026-12-24T09:30" }), tr, en), "schedule.describeOnce(when=Dec 24, 2026, 9:30 AM)");
  // Russian keeps the 24-hour clock.
  assert.equal(describeSchedule(base({ kind: "daily", times: ["18:00"] }), tr, "ru-RU"), "schedule.describeDays(days=schedule.everyDay();times=18:00)");
});

test("the next run read from now, by calendar day", () => {
  const now = local(2026, 12, 5, 23, 0);
  assert.equal(nextRunText(local(2026, 12, 5, 23, 30), now, tr, "en-US"), "schedule.whenToday(time=11:30 PM)");
  // Half an hour away, but past midnight: tomorrow.
  assert.equal(nextRunText(local(2026, 12, 6, 0, 30), now, tr, "en-US"), "schedule.whenTomorrow(time=12:30 AM)");
  assert.equal(nextRunText(local(2026, 12, 11, 9, 0), now, tr, "en-US"), "schedule.whenDay(day=Fri;time=9:00 AM)");
  assert.equal(nextRunText(local(2026, 12, 24, 9, 30), now, tr, "en-US"), "schedule.whenDay(day=Dec 24;time=9:30 AM)");
  assert.equal(nextRunText(local(2027, 1, 20, 9, 30), now, tr, "en-US"), "schedule.whenDay(day=Jan 20, 2027;time=9:30 AM)");
});

test("each result has its own words", () => {
  assert.equal(resultText("finished", "2 h ago", tr), "schedule.resultFinished(when=2 h ago)");
  assert.equal(resultText("missed", "just now", tr), "schedule.resultMissed(when=just now)");
});
