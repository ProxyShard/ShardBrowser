// Scheduled runs in the mock (#220): stamped on save and given a next run, as schedule.rs does.
import { parseStamp, parseTime } from "../../entities/automation/lib/schedule";
import type { Project, Schedule, ScheduleLast, ScheduleView } from "../../entities/automation/model/types";
import type { MockState } from "./fixtures";

/** This computer, as the mock's team::device_id names it. */
export const MOCK_DEVICE = { id: "mock-device", name: "This Mac" };

const sameRule = (a: Schedule, b: Schedule) =>
  a.enabled === b.enabled && a.kind === b.kind && a.at === b.at && a.every_minutes === b.every_minutes && a.times.join() === b.times.join() && a.days.join() === b.days.join();

/** As schedule::settle: a changed rule, or one naming no computer, moves here; an unchanged one stays. */
export function stampSchedule(state: MockState, p: Project): Project {
  const s = p.schedule;
  if (!s) return p;
  const old = state.automation.find((x) => x.id === p.id)?.schedule;
  const now = Math.floor(Date.now() / 1000);
  if (old && sameRule(old, s) && s.device_id && old.device_id) return { ...p, schedule: { ...s, device_id: old.device_id, device_name: old.device_name, since: old.since } };
  const since = old && sameRule(old, s) && old.since ? old.since : now;
  return { ...p, schedule: { ...s, device_id: MOCK_DEVICE.id, device_name: MOCK_DEVICE.name, since } };
}

/** The first run strictly after `after` (ms), local time; null when none. */
export function nextRun(s: Schedule, after: number): number | null {
  if (s.kind === "once") {
    const at = parseStamp(s.at);
    return at !== null && at > after ? at : null;
  }
  if (s.kind === "interval") {
    const step = Math.max(1, s.every_minutes) * 60_000;
    const since = s.since * 1000;
    return since + (after < since ? 1 : Math.floor((after - since) / step) + 1) * step;
  }
  const times = s.times.map(parseTime).filter((x): x is string => !!x).sort();
  const start = new Date(after);
  for (let i = 0; i < 9; i++) {
    const day = new Date(start.getFullYear(), start.getMonth(), start.getDate() + i);
    const iso = day.getDay() === 0 ? 7 : day.getDay();
    if (s.kind === "weekly" && !s.days.includes(iso)) continue;
    for (const hhmm of times) {
      const [h, m] = hhmm.split(":").map(Number);
      const at = new Date(day.getFullYear(), day.getMonth(), day.getDate(), h, m).getTime();
      if (at > after) return at;
    }
  }
  return null;
}

/** Test knob: what the timer last did, by project id. */
const lasts = (): Record<string, ScheduleLast> => ((window as { __shardxMockScheduleLast?: Record<string, ScheduleLast> }).__shardxMockScheduleLast ??= {});

export function scheduleViews(state: MockState): ScheduleView[] {
  return state.automation.filter((p) => p.schedule).map((p) => {
    const s = p.schedule!;
    const here = s.device_id === MOCK_DEVICE.id;
    const next = s.enabled && here ? nextRun(s, Date.now()) : null;
    return { project_id: p.id, enabled: s.enabled, here, device_name: s.device_name, next_at: next === null ? null : Math.floor(next / 1000), last: lasts()[p.id] ?? null };
  });
}

/** As automation_schedule_next: the next run of an unsaved schedule, as if saved now. */
export function previewNext(s: Schedule): number | null {
  const now = Date.now();
  const next = nextRun({ ...s, since: Math.floor(now / 1000) }, now);
  return next === null ? null : Math.floor(next / 1000);
}
