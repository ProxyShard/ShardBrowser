import { useCallback, useEffect, useRef, useState } from "react";
import { automationRunLog, automationRuns } from "../model/api";
import type { RunSummary } from "../model/types";
import { mergeLog, nextLine, type LogView } from "./runLog";

/** How many profiles each project's run is on right now: its workers that
 *  are starting or running. A project with no run going is not in the map. */
export type RunningOn = ReadonlyMap<string, number>;

/** How a run that is over ended, when (ms), and whether its schedule started it. */
export type LastRun = { outcome: "finished" | "failed" | "stopped"; at: number; scheduled?: boolean };

/** Each project's last run since the launcher started: the fleet keeps a run
 *  after it ends, until the project runs again. A project with a run going,
 *  or none yet this session, is not in the map. */
export type LastRuns = ReadonlyMap<string, LastRun>;

const NONE: RunningOn = new Map();
const NO_RUNS: LastRuns = new Map();
/** How often the runs are asked for while none is going. */
const IDLE_MS = 3000;

/** A run that is over: failed if any worker failed, else stopped if the operator stopped it, else finished. It ended at its last log line (the start, when it has none). */
export function lastRunOf(r: RunSummary): LastRun {
  const outcome = r.workers.some((w) => w.status === "failed") ? "failed" : r.workers.some((w) => w.status === "stopped") ? "stopped" : "finished";
  return { outcome, at: (r.log_total > 0 ? r.last_at : r.started_at) * 1000, scheduled: r.trigger === "schedule" };
}

/** Asks for the runs every `busyMs` while one goes, every 3 s while none does, and not while
 *  the window is hidden (at once when it shows again). `onRuns` hears only a changed fleet. */
export function watchRuns(onRuns: (runs: RunSummary[]) => void, busyMs: number): { stop: () => void; now: () => void } {
  let rev: number | undefined;
  let busy = false;
  let alive = true;
  let asking = false;
  let again = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const arm = () => {
    clearTimeout(timer);
    timer = alive && !document.hidden ? setTimeout(ask, busy ? busyMs : IDLE_MS) : undefined;
  };
  const ask = () => {
    clearTimeout(timer);
    if (!alive) return;
    if (asking) { again = true; return; }
    asking = true;
    automationRuns(rev)
      .then((f) => {
        if (!alive) return;
        rev = f.rev;
        if (f.runs) { busy = f.runs.some((r) => r.running); onRuns(f.runs); }
      })
      .catch(() => {})
      .finally(() => {
        asking = false;
        if (again) { again = false; ask(); } else arm();
      });
  };
  const onVisibility = () => (document.hidden ? clearTimeout(timer) : ask());
  document.addEventListener("visibilitychange", onVisibility);
  ask();
  return { stop: () => { alive = false; clearTimeout(timer); document.removeEventListener("visibilitychange", onVisibility); }, now: ask };
}

const sameMap = <V>(a: ReadonlyMap<string, V>, b: ReadonlyMap<string, V>, eq: (x: V, y: V) => boolean) =>
  a.size === b.size && [...a].every(([k, v]) => b.has(k) && eq(v, b.get(k)!));

/// Which projects are running, and how the last run of the others ended, for
/// the project list: asked every 1.5 s while a run goes, and only while `on`.
/// It changes only when one of those does; `refresh` asks at once (right after
/// a Run or a Stop).
export function useRunningOn(on = true): { running: RunningOn; last: LastRuns; refresh: () => void } {
  const [seen, setSeen] = useState<{ running: RunningOn; last: LastRuns }>({ running: NONE, last: NO_RUNS });
  const watch = useRef<ReturnType<typeof watchRuns> | null>(null);
  useEffect(() => {
    if (!on) return;
    const w = watchRuns((runs) => {
      const live = runs.filter((r) => r.running);
      const over = runs.filter((r) => !r.running);
      const running: RunningOn = live.length === 0
        ? NONE
        : new Map(live.map((r) => [r.project_id, r.workers.filter((w) => w.status === "starting" || w.status === "running").length]));
      const last: LastRuns = over.length === 0 ? NO_RUNS : new Map(over.map((r) => [r.project_id, lastRunOf(r)]));
      setSeen((prev) => {
        const r = sameMap(prev.running, running, (x, y) => x === y) ? prev.running : running;
        const l = sameMap(prev.last, last, (x, y) => x.outcome === y.outcome && x.at === y.at && x.scheduled === y.scheduled) ? prev.last : last;
        return r === prev.running && l === prev.last ? prev : { running: r, last: l };
      });
    }, 1500);
    watch.current = w;
    return () => { w.stop(); watch.current = null; };
  }, [on]);
  const refresh = useCallback(() => watch.current?.now(), []);
  return { running: seen.running, last: seen.last, refresh };
}

/** `log` with the lines `run` added since, asked only for those, while `want`. */
async function logFor(id: string, run: RunSummary | null, log: LogView | null, want: boolean, keep: number): Promise<LogView | null> {
  if (!want || !run) return log;
  const have = log?.seq === run.seq ? log : null;
  if (have && nextLine(have) >= run.log_total) return log;
  const slice = await automationRunLog(id, run.seq, nextLine(have), keep).catch(() => null);
  return slice ? mergeLog(log, slice, keep) : log;
}

type Held = { id: string; run: RunSummary | null; log: LogView | null };

/// One project's run as the editor shows it, asked every 0.8 s while a run
/// goes, and while `logOn` the last `keep` lines of its log: only the lines
/// added since the last ask, drawn with the run in one render. Null when the
/// project has not run since the launcher started.
export function useProjectRun(projectId: string | undefined, logOn: boolean, keep = 200): { run: RunSummary | null; log: LogView | null; refresh: () => void } {
  const [held, setHeld] = useState<Held | null>(null);
  const last = useRef<Held | null>(null);
  const wantLog = useRef(logOn);
  const watch = useRef<ReturnType<typeof watchRuns> | null>(null);
  useEffect(() => {
    if (!projectId) return;
    let shown = "";
    let alive = true;
    let asked = 0;
    const w = watchRuns((runs) => {
      const run = runs.find((r) => r.project_id === projectId) ?? null;
      const json = JSON.stringify(run);
      if (json === shown) return;
      shown = json;
      const mine = ++asked;
      const prev = last.current?.id === projectId ? last.current.log : null;
      void logFor(projectId, run, prev, wantLog.current, keep).then((log) => {
        if (!alive || mine !== asked) return;
        last.current = { id: projectId, run, log };
        setHeld(last.current);
      });
    }, 800);
    watch.current = w;
    return () => { alive = false; w.stop(); watch.current = null; };
  }, [projectId, keep]);
  // The log shown: its lines now, not at the run's next change.
  useEffect(() => {
    wantLog.current = logOn;
    const cur = last.current;
    if (!logOn || !cur || cur.id !== projectId) return;
    let alive = true;
    void logFor(cur.id, cur.run, cur.log, true, keep).then((log) => {
      if (!alive || log === cur.log || last.current !== cur) return;
      last.current = { ...cur, log };
      setHeld(last.current);
    });
    return () => { alive = false; };
  }, [logOn, projectId, keep]);
  const refresh = useCallback(() => watch.current?.now(), []);
  const mine = held && held.id === projectId ? held : null;
  const run = mine?.run ?? null;
  return { run, log: run && mine?.log?.seq === run.seq ? mine.log : null, refresh };
}
