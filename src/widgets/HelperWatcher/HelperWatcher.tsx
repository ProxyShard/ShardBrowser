import { useEffect, useRef } from "react";
import { listen } from "@tauri-apps/api/event";
import { HELPER_CHANGED, helperProfiles, helperShow, helperClose } from "../../entities/profile/model/api";

/** Opens and closes the Shard Helper panel as pages come and go; lives here because the panel
 *  cannot watch for its own reason to exist. Asks once, then on each `helper-changed`: no timer. */
export function HelperWatcher() {
  const shownFor = useRef<string | null>(null);

  useEffect(() => {
    let alive = true;
    const ask = async () => {
      try {
        const profiles = await helperProfiles();
        if (!alive) return;
        // One panel, so one profile: two would fight for the same corner.
        const next = profiles[0] ?? null;
        if (next === shownFor.current) return;
        shownFor.current = next;
        if (next) await helperShow(next);
        else await helperClose();
      } catch { /* the bus may not be up yet */ }
    };
    // One question at a time; news that lands meanwhile is asked about once more after it.
    let asking = false;
    let again = false;
    const tick = async () => {
      if (asking) { again = true; return; }
      asking = true;
      do { again = false; await ask(); } while (again && alive);
      asking = false;
    };
    // The first question once the listener is on, so no news falls between the two.
    const off = listen(HELPER_CHANGED, () => void tick());
    const first = () => { if (alive) void tick(); };
    void off.then(first, first);
    return () => { alive = false; void off.then((un) => un()).catch(() => {}); };
  }, []);

  return null;
}
