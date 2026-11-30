import { useSpace } from "./store";
import { activeTeam, type Space, type SpaceState } from "./types";

const suffix = (space: Space | undefined) => (space?.kind === "team" ? `@${space.team_id}` : "");

/** A key of this window's storage for the space the launcher works in: the
 *  personal space keeps the plain key, a team's has its id after it. */
export function spaceKey(base: string): string {
  return base + suffix(useSpace.getState().state?.space);
}

/** Runs `fn` each time the launcher moves to another space. */
export function onSpaceChange(fn: () => void): () => void {
  return useSpace.subscribe((s, prev) => {
    if (suffix(s.state?.space) !== suffix(prev.state?.space)) fn();
  });
}

/** A new edition or a rejoin as another member of the same team. */
export function onWorkspaceChange(fn: (state: SpaceState | null, previous: SpaceState | null) => void): () => void {
  return useSpace.subscribe(({ state }, previous) => {
    const team = activeTeam(state);
    const was = activeTeam(previous.state);
    if (state?.epoch !== previous.state?.epoch || suffix(state?.space) !== suffix(previous.state?.space)
      || team?.member_id !== was?.member_id || team?.perm_key !== was?.perm_key) fn(state, previous.state);
  });
}
