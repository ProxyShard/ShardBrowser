import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useStoreChanged } from "../../../shared/hooks/useStoreChanged";
import { automationSchedules } from "../model/api";
import type { ScheduleView } from "../model/types";

/** Each scheduled project's view, by project id. */
export type Schedules = ReadonlyMap<string, ScheduleView>;

const NONE: Schedules = new Map();
/** How often the views are asked for while nothing else asks: the next run moves on after one. */
const EVERY_MS = 60_000;

/// The schedules of the space in use, while `on`: asked at once, when a project
/// is saved, when the timer acts (`automation:schedule`), when `runs` changes
/// (a run started or ended) and every minute. `refresh` asks now.
export function useSchedules(on: boolean, runs?: unknown): { schedules: Schedules; refresh: () => void } {
  const [schedules, setSchedules] = useState<Schedules>(NONE);
  const asked = useRef(0);
  const refresh = useCallback(() => {
    const mine = ++asked.current;
    automationSchedules()
      .then((list) => {
        if (mine !== asked.current) return;
        const next = new Map(list.map((v) => [v.project_id, v]));
        setSchedules((prev) => (JSON.stringify([...prev]) === JSON.stringify([...next]) ? prev : next));
      })
      .catch(() => {});
  }, []);
  useEffect(() => {
    if (!on) return;
    const timer = setInterval(refresh, EVERY_MS);
    let un: (() => void) | undefined;
    let gone = false;
    listen("automation:schedule", () => refresh()).then((fn) => (gone ? fn() : (un = fn)), () => {});
    return () => { gone = true; clearInterval(timer); un?.(); };
  }, [on, refresh]);
  useEffect(() => { if (on) refresh(); }, [on, refresh, runs]);
  useStoreChanged(() => { if (on) refresh(); }, ["automation"]);
  return { schedules, refresh };
}
