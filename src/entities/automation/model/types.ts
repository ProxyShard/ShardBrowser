/** One recorded step. `kind` and `params` stay open so the palette can grow
 *  without a storage migration. */
/** Where the run goes after a step. A flat list cannot express "and if this is
 *  not there, do that instead", which is half of any real script. */
export type Branch =
  | "next"
  | "stop"
  | "endpass"
  | { goto: string }
  | { retry: number };

export type Block = {
  id: string;
  kind: string;
  label: string;
  params: Record<string, unknown>;
  enabled: boolean;
  /** Parameter names never written into an export. */
  secrets: string[];
  /** Where the block sits on the canvas. Layout only — the run follows the
   *  connections, never the coordinates. */
  x: number;
  y: number;
  on_done: Branch;
  /** Defaults to "stop": carrying on after a click that found nothing is how a
   *  run ends up typing into the wrong page. */
  on_fail: Branch;
};

export function branchKind(b: Branch): "next" | "stop" | "endpass" | "goto" | "retry" {
  if (typeof b === "string") return b;
  return "goto" in b ? "goto" : "retry";
}

export function branchLabel(b: Branch, steps: Block[]): string {
  const k = branchKind(b);
  if (k === "next") return "next step";
  if (k === "stop") return "stop this profile";
  if (k === "endpass") return "end the pass";
  if (k === "retry") return `retry ${(b as { retry: number }).retry}×`;
  const id = (b as { goto: string }).goto;
  const i = steps.findIndex((x) => x.id === id);
  return i >= 0 ? `go to step ${i + 1}` : "go to (missing step)";
}

export type RunSettings = {
  threads: number;
  /** Passes over the graph; 0 means run until `hours` is up. */
  loops: number;
  hours: number;
  /** Kept for projects saved before profiles became blocks. */
  profiles: string[];
  /** Which block the run starts at; empty means the first. */
  start: string;
};

export type ScheduleKind = "once" | "interval" | "daily" | "weekly";

/** When a project runs on its own, in this computer's local time (#220). It
 *  travels with the project and fires on one computer, the one a save names. */
export type Schedule = {
  enabled: boolean;
  kind: ScheduleKind;
  /** Once: local "YYYY-MM-DDTHH:MM". */
  at: string;
  /** Interval: minutes between runs. */
  every_minutes: number;
  /** Daily and weekly: local "HH:MM". */
  times: string[];
  /** Weekly: 1 Monday to 7 Sunday. */
  days: number[];
  /** The computer it fires on; empty asks the save to make it this one. */
  device_id: string;
  device_name: string;
  /** Unix seconds the rule last changed: an interval counts from here. */
  since: number;
};

/** What the timer did with a project's last scheduled run. */
export type ScheduleResult = "running" | "finished" | "failed" | "stopped" | "skipped" | "missed" | "refused";

export type ScheduleLast = { due: number; at: number; result: ScheduleResult; note: string };

/** A project's schedule as the backend sees it now (`automation_schedules`). */
export type ScheduleView = {
  project_id: string;
  enabled: boolean;
  /** It fires on this computer. */
  here: boolean;
  device_name: string;
  /** Unix seconds; null when off, on another computer, or nothing is ahead. */
  next_at: number | null;
  last: ScheduleLast | null;
};

export type Project = {
  id: string;
  name: string;
  notes: string;
  blocks: Block[];
  run: RunSettings;
  /** Request-interception rules mounted before the first navigation of every
   *  profile this project drives. */
  rules?: TrafficRule[];
  schedule?: Schedule | null;
  created_at: number;
  updated_at: number;
  /** A team's revision of it, as read; a save from an older one is refused as stale. None in the personal space. */
  revision?: number;
};

// ---- Request interception (Traffic domain) ----

export type TrafficHeaderOp = { name: string; value: string };

export type TrafficMatch = {
  url?: string;
  host?: string;
  method?: string;
  resource?: string;
  urlRegex?: string;
  hostRegex?: string;
};

export type TrafficActionType =
  | "continue"
  | "modify"
  | "block"
  | "redirect"
  | "fulfill";

export type TrafficAction = {
  type: TrafficActionType;
  // request stage
  setHeaders?: TrafficHeaderOp[];
  removeHeaders?: string[];
  setMethod?: string;
  setUrl?: string;
  setBody?: string;
  delayMs?: number;
  blockReason?: string;
  // fulfill (synthetic response)
  status?: number;
  responseHeaders?: TrafficHeaderOp[];
  responseBody?: string;
  // response stage (edit the real response)
  setResponseHeaders?: TrafficHeaderOp[];
  removeResponseHeaders?: string[];
  setStatus?: number;
  setResponseBody?: string;
};

export type TrafficRule = {
  match: TrafficMatch;
  action: TrafficAction;
  await?: boolean;
};

/** A request the core paused because it matched an await rule. */
export type TrafficPaused = {
  requestId: string;
  request: {
    url: string;
    method: string;
    resource: string;
    headers: Record<string, string>;
  };
};

/** One screencast frame, as the backend forwards it. */
export type Frame = {
  profile_id: string;
  /** base64 JPEG. */
  data: string;
  width: number;
  height: number;
  offset_top: number;
  page_scale: number;
  scroll_x: number;
  scroll_y: number;
};

/** One of the live profile's open tabs (cdp.rs `Tab`). */
export type BrowserTabInfo = {
  /** The browser's target id. */
  id: string;
  /** 1-based, in the order the tabs opened: what a "Switch tab" step counts. */
  index: number;
  url: string;
  title: string;
  /** The tab whose page opened this one, when the browser says. */
  opener: string;
  /** The tab the live view shows and steps drive. */
  active: boolean;
  seq: number;
  seen: boolean;
};

/** `automation:tabs`: what changed, and the tabs as they are now. */
export type TabsEvent = {
  profile_id: string;
  method: string;
  params: { targetInfo?: { targetId?: string; openerId?: string; url?: string }; targetId?: string };
  tabs: BrowserTabInfo[];
};

/** What a recorded right-click resolved to, resolved natively in the browser. */
export type Picked = {
  /** Empty when nothing unique was found; the step falls back to the point. */
  selector: string;
  tag: string;
  label: string;
  x: number;
  y: number;
  /** Candidates that were tried, and why each was turned down. */
  tried: string[];
};

export type WorkerState = {
  profile_id: string;
  profile_name: string;
  pass: number;
  step: number;
  steps_total: number;
  status: "queued" | "starting" | "running" | "done" | "failed" | "stopped";
  note: string;
};

export type RunState = {
  project_id: string;
  project_name: string;
  started_at: number;
  running: boolean;
  workers: WorkerState[];
  log: string[];
  /** What started it: Run or the local API, or the project's schedule. */
  trigger?: "manual" | "schedule";
};

/** A run without its log. `seq` tells it from the project's earlier runs; `log_total` counts every line it logged. */
export type RunSummary = Omit<RunState, "log"> & { seq: number; log_total: number; last_at: number };

/** Every run as of `rev`; `runs` is null when nothing changed since the rev asked with. */
export type Fleet = { rev: number; runs: RunSummary[] | null };

/** Part of a run's log: `lines[0]` is line number `start` of the `total` logged. */
export type LogSlice = { seq: number; start: number; total: number; lines: string[] };

export type NeedsSecret = { block_id: string; label: string; params: string[] };

export type Bundle = {
  format: number;
  exported_at: number;
  project: Project;
  /** Module ids the project's steps call. */
  modules: string[];
  /** Those modules' files, travelling inside the bundle. */
  module_files?: { id: string; wasm: string }[];
  needs: NeedsSecret[];
};

export type ModuleInfo = {
  id: string;
  name: string;
  path: string;
  blocks: BlockSpecJson[];
  /** Empty when the module loaded. */
  error: string;
};

/** A module's block descriptor: the same shape as the built-in palette. */
export type BlockSpecJson = {
  kind: string;
  label: string;
  about?: string;
  /** Which picker group this action joins. A built-in group's name or id
   *  ("Navigation", "data", "Flow"…) drops it in there; any other name makes a
   *  new group with that title; omitted, it lands in the module's own group. */
  group?: string;
  params?: {
    name: string;
    label: string;
    kind?: string;
    hint?: string;
    default?: unknown;
    /** Offers the "secret" toggle — a password or a token, not a selector. */
    secret?: boolean;
  }[];
};

export type DisplayInfo = {
  server: string;
  limited: boolean;
  note: string;
  /** Browsers can be placed, so arranging them works (X11, or XWayland). */
  browser_placement: boolean;
  /** The launcher's own panels can sit on top and be positioned. */
  panels: boolean;
};
