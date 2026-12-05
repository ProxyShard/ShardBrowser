import { invoke } from "../../../shared/api/invoke";
import type {
  BrowserTabInfo,
  Bundle,
  DisplayInfo,
  Fleet,
  LogSlice,
  ModuleInfo,
  Picked,
  Project,
  Schedule,
  ScheduleView,
  TrafficAction,
  TrafficRule,
} from "./types";

export const automationAvailable = () => invoke<boolean>("automation_available");
export const automationList = () => invoke<Project[]>("automation_list");
export const automationCreate = (name: string) => invoke<Project>("automation_create", { name });
export const automationSave = (project: Project) => invoke<Project>("automation_save", { project });
export const automationDelete = (id: string) => invoke("automation_delete", { id });
export const automationDuplicate = (id: string) => invoke<Project>("automation_duplicate", { id });

// ---- Live session ----

export const automationAttach = (profileId: string) =>
  invoke("automation_attach", { profileId });
export const automationDetach = (profileId: string) =>
  invoke("automation_detach", { profileId });
export const automationAttached = (profileId: string) =>
  invoke<boolean>("automation_attached", { profileId });
export const automationScreencast = (
  profileId: string,
  on: boolean,
  width: number,
  height: number,
) => invoke("automation_screencast", { profileId, on, width, height });
export const automationCall = <T = unknown>(
  profileId: string,
  method: string,
  params: Record<string, unknown> = {},
) => invoke<T>("automation_call", { profileId, method, params });

/** `restart`: a profile already open without automation is closed and started again with it. */
export const automationLaunch = (profileId: string, restart = false) =>
  invoke<number>("automation_launch", restart ? { profileId, restart } : { profileId });

export const automationPick = (profileId: string, x: number, y: number) =>
  invoke<Picked>("automation_pick", { profileId, x, y });

// ---- Tabs of the live profile ----

export const automationTabs = (profileId: string) =>
  invoke<BrowserTabInfo[]>("automation_tabs", { profileId });
/** The live view and the steps move to this tab; the one left keeps its page. */
export const automationTabActivate = (profileId: string, targetId: string) =>
  invoke("automation_tab_activate", { profileId, targetId });
export const automationTabOpen = (profileId: string, url?: string) =>
  invoke<string>("automation_tab_open", url ? { profileId, url } : { profileId });
/** Closing the current tab goes back to the one current before it. */
export const automationTabClose = (profileId: string, targetId: string) =>
  invoke("automation_tab_close", { profileId, targetId });

// ---- Runs ----

export const automationRun = (projectId: string) =>
  invoke("automation_run", { projectId });
export const automationRunStop = (projectId: string) =>
  invoke("automation_run_stop", { projectId });
/** Every run without its log; only the rev while `since` is still current. */
export const automationRuns = (since?: number) => invoke<Fleet>("automation_runs", since === undefined ? {} : { since });
/** A run's log from line `from` on, at most the last `max` lines; from its start when `seq` is another run's. */
export const automationRunLog = (projectId: string, seq: number, from: number, max: number) =>
  invoke<LogSlice | null>("automation_run_log", { projectId, seq, from, max });
export const automationFleetWindow = () => invoke("automation_fleet_window");
/** Each scheduled project of the space in use: where it fires, its next run, its last scheduled one. */
export const automationSchedules = () => invoke<ScheduleView[]>("automation_schedules");
/** When a schedule not saved yet would first run, as if saved now (unix seconds), or null. */
export const automationScheduleNext = (schedule: Schedule) => invoke<number | null>("automation_schedule_next", { schedule });

// ---- Modules, export, display ----

export const automationTlsFingerprints = () =>
  invoke<string[]>("automation_tls_fingerprints");
export const automationModules = () => invoke<ModuleInfo[]>("automation_modules");

/** What a module asks to be allowed to call, and what it was allowed. */
export type ModulePermissions = {
  asks: { modules: string[]; flows: string[]; vars: string[]; reason: string };
  granted: { decided_for: string; call_modules: string[]; call_flows: string[] };
};
export const automationModulePermissions = (id: string) =>
  invoke<ModulePermissions>("automation_module_permissions", { id });
export const automationModuleGrant = (id: string, modules: string[], flows: string[]) =>
  invoke("automation_module_grant", { id, modules, flows });
export const automationModuleInstall = (path: string) =>
  invoke<ModuleInfo>("automation_module_install", { path });
export const automationModuleRemove = (id: string) =>
  invoke("automation_module_remove", { id });
export const automationModulesDir = () => invoke<string>("automation_modules_dir");
export const automationExport = (projectId: string) =>
  invoke<Bundle>("automation_export", { projectId });
export const automationImport = (bundle: Bundle) =>
  invoke<Project>("automation_import", { bundle });
export const automationDisplay = () => invoke<DisplayInfo>("automation_display");

// ---- Request interception (Traffic domain) ----

/** Mounts rules on the live profile. targetId omitted = profile scope. Rules go
 *  as a JSON string, which is what the Traffic domain expects. */
export const trafficMount = (
  profileId: string,
  rules: TrafficRule[],
  targetId?: string,
) =>
  automationCall<{ ruleSetId: string }>(profileId, "Traffic.mount", {
    rules: JSON.stringify(rules),
    ...(targetId ? { targetId } : {}),
  });

/** Hot-swaps the live profile's proxy without a restart. Empty = direct. */
export const trafficSetProxy = (profileId: string, proxy?: string) =>
  automationCall(profileId, "Traffic.setProxy", proxy ? { proxy } : {});

export const trafficObserve = (profileId: string, enabled: boolean) =>
  automationCall(profileId, "Traffic.observe", { enabled });

export const trafficUnmount = (profileId: string, ruleSetId: string) =>
  automationCall(profileId, "Traffic.unmount", { ruleSetId });

export const trafficClear = (profileId: string, targetId?: string) =>
  automationCall(profileId, "Traffic.clear", targetId ? { targetId } : {});

export const trafficList = (profileId: string, targetId?: string) =>
  automationCall<{ rulesJson: string }>(
    profileId,
    "Traffic.list",
    targetId ? { targetId } : {},
  );

/** Answers a paused request. `action` omitted = let it continue unchanged. */
export const trafficResolve = (
  profileId: string,
  requestId: string,
  action?: TrafficAction,
) =>
  automationCall(profileId, "Traffic.resolve", {
    requestId,
    ...(action ? { action: JSON.stringify(action) } : {}),
  });

// ---- Script domain (isolated-world JS execution) ----

/** Runs JS in the page's isolated world (default) or main world. Returns the
 *  result serialized to JSON. */
export const scriptRun = (
  profileId: string,
  source: string,
  world?: "isolated" | "main",
) =>
  automationCall<{ result: string }>(profileId, "Script.run", {
    source,
    ...(world ? { world } : {}),
  });
