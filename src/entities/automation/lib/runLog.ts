import type { LogSlice } from "../model/types";

/** The lines of a run's log the screen holds: `lines[0]` is line number `first` of run `seq`. */
export type LogView = { seq: number; first: number; lines: string[] };

/** The number of the line after the last one held: where the next ask starts. */
export const nextLine = (v: LogView | null): number => (v ? v.first + v.lines.length : 0);

/** `prev` with what `slice` adds, cut to the last `keep` lines. A slice of another run, or one
 *  that skips lines, replaces it; one that adds nothing returns `prev` itself. */
export function mergeLog(prev: LogView | null, slice: LogSlice, keep: number): LogView {
  const end = nextLine(prev);
  if (prev && prev.seq === slice.seq && slice.start <= end) {
    const fresh = slice.lines.slice(end - slice.start);
    if (fresh.length === 0) return prev;
    const lines = prev.lines.concat(fresh);
    const cut = Math.max(0, lines.length - keep);
    return { seq: prev.seq, first: prev.first + cut, lines: cut ? lines.slice(cut) : lines };
  }
  const cut = Math.max(0, slice.lines.length - keep);
  return { seq: slice.seq, first: slice.start + cut, lines: cut ? slice.lines.slice(cut) : slice.lines };
}
