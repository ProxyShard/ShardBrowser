import type { Schedule, ScheduleKind, ScheduleResult } from "../model/types";

/** Translates a key; the page passes its `t`. */
type Tr = (key: string, vars?: Record<string, string | number>) => string;

/** The longest interval the backend takes: 31 days. */
export const MAX_EVERY_MINUTES = 31 * 24 * 60;

const DAY = 86_400_000;
const pad = (n: number) => String(n).padStart(2, "0");

/** "9:05" or "09:05" on the 24-hour clock as "09:05"; null when it is not a time. */
export function parseTime(text: string): string | null {
  const m = /^(\d{1,2}):(\d{2})$/.exec(text.trim());
  if (!m) return null;
  const h = Number(m[1]);
  const min = Number(m[2]);
  return h < 24 && min < 60 ? `${pad(h)}:${m[2]}` : null;
}

/** "18:00, 9:00" as ["09:00", "18:00"], sorted and once each; null when empty or one does not read. */
export function parseTimes(text: string): string[] | null {
  const parts = text.split(/[\s,;]+/).filter(Boolean);
  if (parts.length === 0) return null;
  const times = parts.map(parseTime);
  if (times.some((x) => x === null)) return null;
  return [...new Set(times as string[])].sort();
}

/** A local time as the "YYYY-MM-DDTHH:MM" a one-time schedule keeps. */
export function localStamp(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** "YYYY-MM-DDTHH:MM" as local ms; null when it does not read. */
export function parseStamp(at: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(at.trim());
  if (!m) return null;
  const [y, mo, d, h, min] = m.slice(1).map(Number);
  const date = new Date(y, mo - 1, d, h, min);
  // 2026-02-31 rolls over in Date: not a date.
  return date.getMonth() === mo - 1 && date.getDate() === d && h < 24 && min < 60 ? date.getTime() : null;
}

/** A schedule to start from: weekdays at 09:00, off until it is turned on. */
export function newSchedule(nowMs: number): Schedule {
  return {
    enabled: false,
    kind: "daily",
    at: localStamp(nowMs + DAY),
    every_minutes: 30,
    times: ["09:00"],
    days: [1, 2, 3, 4, 5],
    device_id: "",
    device_name: "",
    since: 0,
  };
}

/** The same rule, whichever computer holds it: what a save compares. */
export function sameRule(a: Schedule | null | undefined, b: Schedule | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return a.enabled === b.enabled && a.kind === b.kind && a.at === b.at && a.every_minutes === b.every_minutes
    && a.times.join() === b.times.join() && a.days.join() === b.days.join();
}

/** Why an enabled schedule cannot be saved, as a message key; null when it can. */
export function scheduleProblem(s: Schedule, nowMs: number): string | null {
  if (!s.enabled) return null;
  switch (s.kind) {
    case "once": {
      const at = parseStamp(s.at);
      if (at === null) return "schedule.problemAt";
      return at <= nowMs ? "schedule.problemPast" : null;
    }
    case "interval":
      return Number.isInteger(s.every_minutes) && s.every_minutes >= 1 && s.every_minutes <= MAX_EVERY_MINUTES ? null : "schedule.problemEvery";
    case "daily":
    case "weekly":
      if (s.times.length === 0 || s.times.some((x) => parseTime(x) === null)) return "schedule.problemTimes";
      return s.kind === "weekly" && s.days.length === 0 ? "schedule.problemDays" : null;
  }
}

const formats = new Map<string, Intl.DateTimeFormat>();
function fmt(locale: string, options: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const key = `${locale}|${JSON.stringify(options)}`;
  let f = formats.get(key);
  if (!f) formats.set(key, (f = new Intl.DateTimeFormat(locale, options)));
  return f;
}

/** "09:00" in the reader's clock: "9:00 AM" in English, "09:00" in Russian. */
export function clockText(hhmm: string, locale: string): string {
  const [h, m] = hhmm.split(":").map(Number);
  return fmt(locale, { hour: "numeric", minute: "2-digit" }).format(new Date(2024, 0, 1, h, m));
}

/** A weekday's short name, 1 Monday to 7 Sunday. */
export function dayName(day: number, locale: string): string {
  // 2024-01-01 was a Monday.
  return fmt(locale, { weekday: "short" }).format(new Date(2024, 0, day));
}

/** "Monday to Friday" kinds of sets read better as a word. */
function daysText(days: number[], t: Tr, locale: string): string {
  const sorted = [...days].sort((a, b) => a - b);
  const d = sorted.join();
  if (d === "1,2,3,4,5,6,7") return t("schedule.everyDay");
  if (d === "1,2,3,4,5") return t("schedule.weekdays");
  if (d === "6,7") return t("schedule.weekends");
  return sorted.map((x) => dayName(x, locale)).join(", ");
}

/** The interval in the app's duration words: "45 min", "2 h", "1 h 30 min". */
function everyText(minutes: number, t: Tr): string {
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (h === 0) return t("format.durationMinutes", { m });
  return m === 0 ? t("format.durationHours", { h }) : t("format.durationHoursMinutes", { h, m });
}

/** The rule in one line: "Every day at 9:00 AM, 6:00 PM", "Every 30 min", "Once on Dec 24 at 9:30 AM". */
export function describeSchedule(s: Schedule, t: Tr, locale: string): string {
  const times = s.times.filter((x) => parseTime(x)).map((x) => clockText(x, locale)).join(", ");
  switch (s.kind) {
    case "once": {
      const at = parseStamp(s.at);
      return at === null ? t("schedule.kindOnce") : t("schedule.describeOnce", { when: fmt(locale, { dateStyle: "medium", timeStyle: "short" }).format(at) });
    }
    case "interval":
      return t("schedule.describeEvery", { every: everyText(s.every_minutes, t) });
    case "daily":
      return t("schedule.describeDays", { days: t("schedule.everyDay"), times });
    case "weekly":
      return t("schedule.describeDays", { days: daysText(s.days, t, locale), times });
  }
}

function startOfDay(ms: number): number {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** When the next run is, read from now: "today at 6:00 PM", "tomorrow at 9:00 AM", "Fri at 9:00 AM", "Dec 24 at 9:30 AM". */
export function nextRunText(atMs: number, nowMs: number, t: Tr, locale: string): string {
  const time = fmt(locale, { hour: "numeric", minute: "2-digit" }).format(atMs);
  // Calendar days apart, by the dates shown, not 24-hour spans.
  const days = Math.round((startOfDay(atMs) - startOfDay(nowMs)) / DAY);
  if (days <= 0) return t("schedule.whenToday", { time });
  if (days === 1) return t("schedule.whenTomorrow", { time });
  const day = days < 7
    ? fmt(locale, { weekday: "short" }).format(atMs)
    : fmt(locale, new Date(atMs).getFullYear() === new Date(nowMs).getFullYear() ? { month: "short", day: "numeric" } : { dateStyle: "medium" }).format(atMs);
  return t("schedule.whenDay", { day, time });
}

/** How the last scheduled run went, in a sentence; `when` is how long ago. */
export function resultText(result: ScheduleResult, when: string, t: Tr): string {
  switch (result) {
    case "running": return t("schedule.resultRunning", { when });
    case "finished": return t("schedule.resultFinished", { when });
    case "failed": return t("schedule.resultFailed", { when });
    case "stopped": return t("schedule.resultStopped", { when });
    case "skipped": return t("schedule.resultSkipped", { when });
    case "missed": return t("schedule.resultMissed", { when });
    case "refused": return t("schedule.resultRefused", { when });
  }
}

/** The kinds in the order the picker shows them. */
export const SCHEDULE_KINDS: readonly ScheduleKind[] = ["once", "interval", "daily", "weekly"];
