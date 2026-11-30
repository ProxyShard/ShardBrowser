import { create } from "zustand";
import { t } from "../../../shared/i18n";
import { toast } from "../../../shared/model/toast";
import { storeBus } from "../../../shared/lib/storeBus";
import { onSpaceMoved, spaceEpoch } from "../../../shared/api/invoke";
import { explainError } from "../../../shared/lib/errors";
import { HOST_OS } from "../../../shared/lib/utils";
import { hostScreen, type HostScreen } from "../../../shared/lib/hostScreen";
import { AUTO_LANG, AUTO_TZ, matchesOs } from "../../../shared/constants";
import { useGpuCompat, verdictsLoaded } from "../../../shared/model/gpuCompat";
import { inFolder, inTeam, teamRefusal } from "../../../entities/space";
import {
  cookiesImport, editsSettled, forgetForm, isProtected, passwordProblem, profileGetForEdit, profileProtect, profileRefusal, enrichPicksForPreset, fromStored, resolveId,
  pickedPlatformVersion, selectVisible, useProfile, useProfileUi, type ProfileForm,
} from "../../../entities/profile";
import { askPassword } from "../../../shared/model/passwordAsk";
import type { FingerprintEntry } from "../../../entities/fingerprint";
import { proxyBulkParse, proxySave } from "../../../entities/proxy";
import { clean, useTags } from "../../../entities/tag";
import { useExtensions } from "../../../entities/extension";
import { cleanTemplateName, defaultTemplate, templateNameTaken, useTemplates, type ProfileTemplate } from "../../../entities/template";
import { confirmModal } from "../../../shared/model/confirm";
import { formOfTemplate, settingsOfForm, sourceOfForm, type SourceKind } from "./template";

/// The profile form (manual save, owner 2026-10-07): one dialog creates a
/// profile and edits one. Nothing is written until Create profile or Save;
/// the draft is the form's own copy, compared with what it opened with to
/// know what changed.

export type ProfileFormTab = "basics" | "proxy" | "fingerprint" | "extensions";
export const PROFILE_FORM_TABS: readonly ProfileFormTab[] = ["basics", "proxy", "fingerprint", "extensions"];

/** What the form edits: the profile's own fields, and the parts that live
 *  elsewhere (its Folder, its tags, a proxy to add from a pasted line).
 *  `newTags` are tag names no tag has yet: made on Save, like a new Folder. */
export type ProfileFormDraft = {
  form: ProfileForm; folder: string; tagIds: string[]; newTags: string[]; newProxyLine: string;
  /** A cookies file picked in the form, imported once the profile is saved. */
  cookies: { name: string; items: unknown[] } | null;
  /** A template's form (#145): where its profiles get their fingerprints. */
  sourceKind?: SourceKind;
};

export type ProfileFormStatus = "idle" | "saving" | "error" | "conflict" | "reading-conflict";

type ConflictVersion = { form: ProfileForm; folder?: string; backing?: unknown };

type ProfileFormState = {
  open: boolean;
  /** "template" edits a profile template (#145): its Save writes the template, no profile. */
  mode: "edit" | "create" | "template";
  /** The template a new profile's form started from (null: blank), or the one a
   *  template's form edits (null: a new one). */
  template: string | null;
  /** The profile edited; null while creating. */
  id: string | null;
  tab: ProfileFormTab;
  /** Null while it loads (or when it could not be read: `error`). */
  draft: ProfileFormDraft | null;
  /** What the form opened with: the draft differs from it when something changed. */
  saved: ProfileFormDraft | null;
  status: ProfileFormStatus;
  /** Why the last save, or the read, failed. */
  error: string | null;
  /** The backend's words for it (or a sentence for a failure it knows), under the line. */
  errorDetail: string | null;
  /** Each open is a session: a read or a save that lands after the form
   *  closed, or opened again, changes nothing. */
  session: number;
  /** The latest version read after a refused save. */
  theirs: ConflictVersion | null;
  /** Save was pressed: every invalid field says why. */
  tried: boolean;
  /** Number fields whose text is not a number now (a letter, an emptied
   *  field): the draft keeps their last good value, which is not what they
   *  show, so Save waits until none is left. */
  badFields: string[];
  /** This computer's screen, asked as a new profile's form opens; null when unknown. */
  host: HostScreen | null;
  /** The Screen field was set by hand in this form, "As in the fingerprint" too. */
  screenPicked: boolean;
  /** A new profile's password and its repeat (#127): set once everything else
   *  landed. Kept only while the form is open, never stored. */
  password: string;
  passwordRepeat: string;
  /** The password a protected profile was opened with: its saves carry it. Dropped on close. */
  unlocked: string | null;
};

export const useProfileForm = create<ProfileFormState>(() => ({
  open: false, mode: "edit", template: null, id: null, tab: "basics", draft: null, saved: null,
  status: "idle", error: null, errorDetail: null, session: 0, theirs: null, tried: false, badFields: [], host: null, screenPicked: false,
  password: "", passwordRepeat: "", unlocked: null,
}));

const get = () => useProfileForm.getState();
const set = (s: Partial<ProfileFormState>) => useProfileForm.setState(s);
const copy = (d: ProfileFormDraft): ProfileFormDraft => structuredClone(d);
const busy = (s: ProfileFormState) => s.status === "saving" || s.status === "reading-conflict";
const awaitingTeamVersion = (s: ProfileFormState) => s.status === "conflict" && !s.theirs && inTeam();
/** A draft as compared: the order tags were given in does not count, and a
 *  picked cookies file counts by its name and size, not its (large) content. */
const key = (d: ProfileFormDraft) => JSON.stringify({
  ...d, tagIds: [...d.tagIds].sort(), newTags: [...d.newTags].sort(),
  cookies: d.cookies ? [d.cookies.name, d.cookies.items.length] : null,
});
const sameTags = (a: ProfileFormDraft, b: ProfileFormDraft) =>
  JSON.stringify([[...a.tagIds].sort(), [...a.newTags].sort()]) === JSON.stringify([[...b.tagIds].sort(), [...b.newTags].sort()]);

const BASICS = new Set<keyof ProfileForm>(["name", "color", "notes"]);
const PROXY = new Set<keyof ProfileForm>(["proxy_id"]);
const EXTENSIONS = new Set<keyof ProfileForm>(["extensions"]);
/** Not the person's to change: never counted as a change. */
const OWN = new Set<keyof ProfileForm>(["id", "rev", "cookies_file"]);

const settingsChanges = (opened: ProfileForm, draft: ProfileForm) => (Object.keys(draft) as (keyof ProfileForm)[])
  .filter((field) => !OWN.has(field) && JSON.stringify(opened[field]) !== JSON.stringify(draft[field]));

/** Use the latest team version as the base for fields the editor left alone. */
function reapplyEdits(opened: ProfileForm, draft: ProfileForm, latest: ProfileForm): ProfileForm {
  const changes = Object.fromEntries(settingsChanges(opened, draft).map((field) => [field, draft[field]]));
  return { ...latest, ...changes };
}
const tabOf = (k: keyof ProfileForm): ProfileFormTab =>
  BASICS.has(k) ? "basics" : PROXY.has(k) ? "proxy" : EXTENSIONS.has(k) ? "extensions" : "fingerprint";

export function isDirty(s: Pick<ProfileFormState, "draft" | "saved"> & Partial<Pick<ProfileFormState, "password" | "passwordRepeat">>): boolean {
  if (!s.draft || !s.saved) return false;
  // A password typed is a change: it is set on Save, and Cancel drops it.
  return key(s.draft) !== key(s.saved) || !!s.password || !!s.passwordRepeat;
}

/** The tabs holding unsaved changes. */
export function changedTabs(s: Pick<ProfileFormState, "draft" | "saved"> & Partial<Pick<ProfileFormState, "password" | "passwordRepeat">>): Set<ProfileFormTab> {
  const out = new Set<ProfileFormTab>();
  const { draft: d, saved: o } = s;
  if (!d || !o) return out;
  if (d.folder !== o.folder || !sameTags(d, o) || (d.cookies?.name ?? null) !== (o.cookies?.name ?? null) || s.password || s.passwordRepeat) out.add("basics");
  if (d.newProxyLine !== o.newProxyLine) out.add("proxy");
  if (d.sourceKind !== o.sourceKind) out.add("fingerprint");
  for (const k of Object.keys(d.form) as (keyof ProfileForm)[]) {
    if (OWN.has(k) || JSON.stringify(d.form[k]) === JSON.stringify(o.form[k])) continue;
    out.add(tabOf(k));
  }
  return out;
}

/** Why the form cannot be saved as it is, per field; empty when it can. A
 *  template's name is its own, and no two templates share one. */
export function problemsOf(d: ProfileFormDraft | null, s: Pick<ProfileFormState, "mode" | "template"> = get()): { name?: string } {
  if (!d) return {};
  if (s.mode !== "template") return d.form.name.trim() ? {} : { name: t("profileForm.nameRequired") };
  if (!cleanTemplateName(d.form.name)) return { name: t("templates.nameRequired") };
  return templateNameTaken(useTemplates.getState().templates, d.form.name, s.template ?? undefined)
    ? { name: t("templates.nameTaken", { name: cleanTemplateName(d.form.name) }) } : {};
}

/** Why the new password is not taken yet, in words; null when there is none or it is fine. */
export function passwordProblemOf(s: Pick<ProfileFormState, "password" | "passwordRepeat"> = get()): string | null {
  const problem = passwordProblem(s.password, s.passwordRepeat);
  return problem === "short" ? t("errors.passwordTooShort") : problem === "mismatch" ? t("profileLock.mismatch") : null;
}

/** The lowest "Profile N" nobody uses yet. */
function nextName(): string {
  const taken = new Set(useProfile.getState().profiles.map((p) => p.name));
  let n = 1;
  while (taken.has(t("useProfile.instantName", { n }))) n++;
  return t("useProfile.instantName", { n });
}

/** A new profile's fingerprint: one of `os` (this machine's) that its GPU can back, at random. */
function pickFingerprint(fingerprints: FingerprintEntry[], os: string = HOST_OS): FingerprintEntry | undefined {
  const compat = useGpuCompat.getState().byId;
  const hostOs = fingerprints.filter((f) => matchesOs(f.platform, os));
  const base = hostOs.length > 0 ? hostOs : fingerprints;
  const fitting = base.filter((f) => compat[f.id]?.compatible !== false);
  const pool = fitting.length > 0 ? fitting : base;
  return pool[Math.floor(Math.random() * pool.length)];
}

const desktopOs = (platform: string) => matchesOs(platform, "Windows") || matchesOs(platform, "Linux");

/** As launch.rs `claim_host_screen` decides: a desktop, and not a phone whose platform reads "Linux". */
function takesHostScreen(fp: FingerprintEntry): boolean {
  const p = fp.payload ?? {};
  const phone = p.client_hints?.mobile === true || /^android/i.test(p.client_hints?.platform ?? "")
    || /android/i.test(p.navigator?.user_agent ?? "");
  return desktopOs(fp.platform) && !phone;
}

/** A new profile's screen (owner 2026-10-23): Windows/Linux claim this
 *  computer's, macOS and phones (or an unknown host) the template's own. */
function screenFor(fp: FingerprintEntry, host: HostScreen | null): Partial<ProfileForm> {
  return takesHostScreen(fp) && host
    ? { screen_w: host[0], screen_h: host[1], screen_custom: false, screen_host: true, screen_dpr: host[2] ?? 0 }
    : { screen_w: 0, screen_h: 0, screen_custom: false, screen_host: false, screen_dpr: 0 };
}

const draftOf = (form: ProfileForm, folder?: string): ProfileFormDraft => ({
  form,
  folder: folder ?? useProfile.getState().profiles.find((p) => p.id === form.id)?.folder ?? "",
  tagIds: [...(useTags.getState().byProfile[form.id] ?? [])],
  newTags: [],
  newProxyLine: "",
  cookies: null,
});

/** The form's opened state, as both draft and what it compares with. */
const show = (draft: ProfileFormDraft) => set({ draft, saved: copy(draft), status: "idle", error: null, errorDetail: null, theirs: null, tried: false, badFields: [] });

async function loadEdit(session: number, id: string) {
  try {
    // A row still being created, or coming back from the Trash, is read
    // once it has its real id; an edit the list still has on its way lands first.
    const real = await resolveId(id);
    if (!real) throw t("profileForm.gone");
    await editsSettled(real);
    const form = await useProfile.getState().loadForm(real);
    if (get().session !== session) return;
    set({ id: real });
    show(draftOf(form));
  } catch (e) {
    if (get().session === session) set({ status: "error", error: String(e), errorDetail: null });
  }
}

/** The template's own library fingerprint while this computer has it, else none. */
const ownFingerprint = (tpl: ProfileTemplate | null) =>
  tpl?.source.library ? useProfile.getState().fingerprints.find((f) => f.id === tpl.source.library) : undefined;

/** What a template brings beside its settings: its Folder, the tags this space still has,
 *  its proxy and extensions while they are here. */
function fromTemplate(tpl: ProfileTemplate): { form: Partial<ProfileForm>; folder: string; tagIds: string[] } {
  const form = formOfTemplate(tpl.settings);
  if (form.proxy_id && !useProfile.getState().proxies.some((p) => p.id === form.proxy_id)) form.proxy_id = null;
  const ext = useExtensions.getState();
  if (form.extensions && ext.status === "ready") form.extensions = form.extensions.filter((id) => ext.items.some((e) => e.id === id));
  const known = new Set(useTags.getState().tags.map((x) => x.id));
  return { form, folder: tpl.folder, tagIds: tpl.tags.filter((id) => known.has(id)) };
}

/** The lowest "Template N" no template has yet. */
function nextTemplateName(): string {
  const list = useTemplates.getState().templates;
  let n = 1;
  while (templateNameTaken(list, t("templates.newName", { n }))) n++;
  return t("templates.newName", { n });
}

/** A new profile's draft, or a template's: a fingerprint drawn fresh (the caller's
 *  pick, the template's source, else one for this computer), then the template's
 *  settings over it. Null when the form moved on meanwhile or there is none to draw. */
async function freshDraft(session: number, opts: { proxyId: string | null; preset?: Partial<ProfileForm>; tpl: ProfileTemplate | null; name: string }): Promise<ProfileFormDraft | null> {
  const { preset, tpl } = opts;
  const { fingerprints } = useProfile.getState();
  if (fingerprints.length === 0) { set({ status: "error", error: t("useProfile.noFingerprints") }); return null; }
  // A fingerprint the caller chose (the library's "New profile"), the template's own, else one at random.
  const chosen = preset?.gpu_preset_id ? fingerprints.find((f) => f.id === preset.gpu_preset_id) : ownFingerprint(tpl);
  if (!chosen) {
    // The random pick waits up to a second for this machine's GPU verdicts, then
    // goes on without them: the check can hang, the form must not (badges come later).
    await verdictsLoaded();
    if (get().session !== session) return null;
  }
  const fp = chosen ?? pickFingerprint(useProfile.getState().fingerprints, tpl?.source.os || HOST_OS);
  if (!fp) { set({ status: "error", error: t("useProfile.noFingerprints") }); return null; }
  // Every field as the template has it, as the backend's create from a
  // template makes it: timezone, language and location follow the proxy
  // at launch (lib.rs `merge_library_fingerprint`).
  // Cores, memory and platform version drawn for this computer from the same
  // tables the backend uses (lib.rs `enrich_picks_for_preset`), as a GPU pick
  // in the form does. The template's own values would give every profile made
  // from it the same pair, and on Windows/Linux one this computer may not have.
  let picks: { hardware_concurrency?: number; device_memory?: number; platform_version?: string } = {};
  try { picks = await enrichPicksForPreset(fp.id); } catch { /* the template's own values */ }
  const host = await hostScreen();
  if (get().session !== session) return null;
  set({ host });
  const templated = fromStored({ ...structuredClone(fp.payload ?? {}), _meta: { gpu_preset_id: fp.id } });
  const base = {
    ...templated,
    hardware_concurrency: picks.hardware_concurrency ?? templated.hardware_concurrency,
    device_memory: picks.device_memory ?? templated.device_memory,
    platform_version: pickedPlatformVersion(picks.platform_version, fp.payload),
    timezone: AUTO_TZ, language: AUTO_LANG, geo_mode: "auto" as const,
    // This computer's screen or the template's own, which the backend fits to this display.
    ...screenFor(fp, host),
  };
  const folder = useProfileUi.getState().folder;
  // A profile template's settings over the fresh fingerprint; a proxy the caller named still wins.
  const own = tpl ? fromTemplate(tpl) : null;
  return {
    form: { ...base, id: "", rev: 0, name: opts.name, proxy_id: opts.proxyId, ...own?.form, ...(opts.proxyId ? { proxy_id: opts.proxyId } : {}), ...preset, gpu_preset_id: fp.id },
    // The template's Folder, else the one the list shows; none from All profiles.
    folder: own ? own.folder : folder !== "all" ? folder : "",
    tagIds: own?.tagIds ?? [],
    newTags: [],
    newProxyLine: "",
    cookies: null,
  };
}

async function loadCreate(session: number, proxyId: string | null, preset: Partial<ProfileForm> | undefined, tpl: ProfileTemplate | null) {
  const draft = await freshDraft(session, { proxyId, preset, tpl, name: nextName() });
  if (draft && get().session === session) show(draft);
}

/** A template's form: its settings over a sample fingerprint from its source. */
async function loadTemplate(session: number, id: string | null) {
  await useTemplates.getState().load();
  const tpl = id ? useTemplates.getState().templates.find((x) => x.id === id) ?? null : null;
  if (id && !tpl) { set({ status: "error", error: t("templates.gone") }); return; }
  const draft = await freshDraft(session, { proxyId: null, tpl, name: tpl?.name ?? nextTemplateName() });
  if (!draft || get().session !== session) return;
  // Its own library fingerprint while this computer has it; a new template takes any of the OS.
  show({ ...draft, sourceKind: ownFingerprint(tpl) ? "library" : "os" });
}

/// Opens the form: on a profile (edit), or on a new one that exists only
/// once Create profile is pressed. `proxyId` starts a new profile on that
/// proxy (the setup checklist's step). `tab` is the tab it opens on. `preset`
/// starts a new profile with these fields set; a `gpu_preset_id` in it picks
/// that library fingerprint (all its fields come with it) instead of a random one.
/// `template` starts it from that profile template (null: blank); left out,
/// the space's default template, unless a preset or a proxy was given.
export function openProfileForm(opts: { mode: "edit"; id: string; tab?: ProfileFormTab } | { mode: "create"; tab?: ProfileFormTab; proxyId?: string | null; preset?: Partial<ProfileForm>; template?: string | null }): void {
  // A protected profile opens only once its password is given (#127).
  if (opts.mode === "edit" && isProtected(useProfile.getState().profiles.find((p) => p.id === opts.id))) { void openLocked(opts); return; }
  const session = get().session + 1;
  const tpl = opts.mode !== "create" ? null
    : opts.template !== undefined ? useTemplates.getState().templates.find((x) => x.id === opts.template) ?? null
    : opts.preset || opts.proxyId ? null : defaultTemplate();
  set({
    open: true, mode: opts.mode, template: tpl?.id ?? null, id: opts.mode === "edit" ? opts.id : null, tab: opts.tab ?? "basics",
    draft: null, saved: null, status: "idle", error: null, errorDetail: null, session, theirs: null, tried: false, badFields: [], screenPicked: false,
    password: "", passwordRepeat: "", unlocked: null,
  });
  if (opts.mode === "edit") void loadEdit(session, opts.id);
  else void loadCreate(session, opts.proxyId ?? null, opts.preset, tpl);
}

/// Opens the form on a profile template (#145): `id`'s, or a new one (null).
export function openTemplateForm(id: string | null, opts: { tab?: ProfileFormTab } = {}): void {
  const session = get().session + 1;
  set({
    open: true, mode: "template", template: id, id: null, tab: opts.tab ?? "basics",
    draft: null, saved: null, status: "idle", error: null, errorDetail: null, session, theirs: null, tried: false, badFields: [], screenPicked: false,
    password: "", passwordRepeat: "", unlocked: null,
  });
  void loadTemplate(session, id);
}

/// A new profile's form starts over from another template (null: blank),
/// once the person agrees to drop what they changed in it.
export async function chooseTemplate(id: string | null): Promise<void> {
  const s = get();
  if (s.mode !== "create" || !s.open || s.status === "saving" || id === s.template) return;
  if (isDirty(s)) {
    const name = id ? useTemplates.getState().templates.find((x) => x.id === id)?.name ?? "" : t("templates.blank");
    const ok = await confirmModal({ title: t("templates.startOverTitle", { name }), message: t("templates.startOverBody"), confirmLabel: t("templates.startOver") });
    if (!ok || get().session !== s.session) return;
  }
  openProfileForm({ mode: "create", tab: get().tab, template: id });
}

/// A protected profile's form: its password first, in the password dialog, which
/// reads the profile with it (`profile_unlock`) and stays for another try after a
/// wrong one. Cancel opens nothing. The password stays with the form until it closes.
async function openLocked(opts: { id: string; tab?: ProfileFormTab }): Promise<void> {
  const name = useProfile.getState().profiles.find((p) => p.id === opts.id)?.name ?? "";
  const real = await resolveId(opts.id);
  if (!real) return;
  await editsSettled(real);
  const answer = await askPassword({
    kind: "ask",
    title: t("profileLock.editTitle", { name }),
    message: t("profileLock.editMessage"),
    confirmLabel: t("profileLock.open"),
    attempt: async ({ password }) => ({ form: await useProfile.getState().unlockForm(real, password), password }),
  });
  if (!answer) return;
  set({
    open: true, mode: "edit", template: null, id: real, tab: opts.tab ?? "basics", draft: null, saved: null, status: "idle", error: null, errorDetail: null,
    session: get().session + 1, theirs: null, tried: false, badFields: [], screenPicked: false,
    password: "", passwordRepeat: "", unlocked: answer.value.password,
  });
  show(draftOf(answer.value.form));
}

/** Closes it; what was not saved is dropped (the dialog asked first), and any password with it. */
export function closeProfileForm(): void {
  set({ open: false, session: get().session + 1, status: "idle", theirs: null, password: "", passwordRepeat: "", unlocked: null });
}

/** The new profile's password or its repeat, as typed. */
export function setFormPassword(changes: Partial<Pick<ProfileFormState, "password" | "passwordRepeat">>): void {
  if (get().status === "saving") return;
  set(changes);
}

// Another space: a profile of the old one is not edited, or made, in it.
onSpaceMoved(() => { if (get().open) closeProfileForm(); });

export function setProfileFormTab(tab: ProfileFormTab): void {
  set({ tab });
}

/** Changes some of the profile's fields; several calls in a row all land. */
export function patchForm(changes: Partial<ProfileForm>): void {
  const s = get();
  const d = s.draft;
  if (!d || busy(s)) return;
  const form = { ...d.form, ...changes };
  // A new profile's screen follows another template's OS; a size picked by
  // hand stays only on Windows/Linux (macOS and phones keep their own).
  const fp = s.mode !== "edit" && changes.gpu_preset_id && changes.gpu_preset_id !== d.form.gpu_preset_id
    ? useProfile.getState().fingerprints.find((x) => x.id === changes.gpu_preset_id) : undefined;
  // A pick by hand ("As in the fingerprint" too) stays on another Windows/Linux one.
  let screenPicked = s.screenPicked || "screen_host" in changes;
  if (fp && !((screenPicked || form.screen_custom) && takesHostScreen(fp))) {
    Object.assign(form, screenFor(fp, s.host));
    screenPicked = false;
  }
  set({ draft: { ...d, form }, screenPicked });
}

/** A number field says its text is (or is no longer) not a number. */
export function setFieldInvalid(field: string, bad: boolean): void {
  const now = get().badFields;
  if (bad === now.includes(field)) return;
  set({ badFields: bad ? [...now, field] : now.filter((f) => f !== field) });
}

/** Changes the parts that live elsewhere: Folder, tags, new tag names, the new proxy line. */
export function patchDraft(changes: Partial<Omit<ProfileFormDraft, "form">>): void {
  const s = get();
  const d = s.draft;
  if (!d || busy(s)) return;
  set({ draft: { ...d, ...changes } });
}

/** The form's tags with a name typed in: the tag of that name if there is one
 *  (any case), else a new name the form keeps until Save. */
export function addTagName(name: string): void {
  const d = get().draft;
  const n = clean(name);
  if (!d || !n) return;
  const lower = n.toLocaleLowerCase();
  const existing = useTags.getState().tags.find((tag) => tag.name.toLocaleLowerCase() === lower);
  if (existing) { if (!d.tagIds.includes(existing.id)) patchDraft({ tagIds: [...d.tagIds, existing.id] }); return; }
  if (!d.newTags.some((x) => x.toLocaleLowerCase() === lower)) patchDraft({ newTags: [...d.newTags, n] });
}

/** After a conflict: the profile as it is now, with nothing of this form's kept. */
export function reloadProfileForm(): void {
  const { status, theirs } = get();
  if (status === "conflict" && theirs) show(draftOf(theirs.form, theirs.folder));
}

async function readTeamConflict(id: string, session: number, epoch: number | undefined): Promise<void> {
  if (get().session !== session) return;
  set({ status: "reading-conflict", theirs: null, errorDetail: null });
  try {
    const backing = await profileGetForEdit(id, epoch);
    if (get().session === session) {
      set({ status: "conflict", theirs: { form: fromStored(backing), folder: backing._meta?.folder, backing } });
    }
  } catch (e) {
    if (get().session === session) set({ status: "conflict", errorDetail: explainError(e) ?? null });
  }
}

/** Read again after a failed conflict read. The draft stays in the form. */
export async function retryProfileConflict(): Promise<void> {
  const s = get();
  if (s.open && s.id && awaitingTeamVersion(s)) await readTeamConflict(s.id, s.session, spaceEpoch());
}

/** A team's profile this person may only read: the form opens to read. */
export function readOnlyWhy(s: Pick<ProfileFormState, "mode" | "id"> = get()): string | null {
  if (s.mode !== "edit") return null;
  const row = useProfile.getState().profiles.find((p) => p.id === s.id);
  return row ? profileRefusal(row, "edit") : null;
}

/** Why a team does not take the form as it is: Create where the profile goes, or for a new tag.
 *  A template is the team's own: Create for a new one, Edit for one it has. */
export function rightsProblem(s: Pick<ProfileFormState, "mode" | "id" | "draft" | "saved"> & Partial<Pick<ProfileFormState, "template">> = get()): string | null {
  const d = s.draft;
  if (!d) return null;
  if (s.mode === "template") return teamRefusal(s.template ? "edit" : "create") ?? (d.newTags.length > 0 ? teamRefusal("create") : null);
  const readOnly = readOnlyWhy(s);
  if (readOnly) return readOnly;
  if (s.mode === "create" || d.folder !== s.saved?.folder) {
    const where = teamRefusal("create", inFolder(d.folder));
    if (where) return where;
  }
  return d.newTags.length > 0 ? teamRefusal("create") : null;
}

/** True when Save or Create profile can run now. */
export function canSave(s: ProfileFormState = get()): boolean {
  if (!s.open || !s.draft || busy(s) || awaitingTeamVersion(s) || problemsOf(s.draft, s).name || s.badFields.length > 0 || passwordProblemOf(s)) return false;
  if (rightsProblem(s)) return false;
  return s.mode === "create" || (s.mode === "template" && !s.template) || isDirty(s);
}

/// Brings a cookies file picked in the form into the saved profile. A running
/// profile cannot take them (the backend writes its cookie store), and a
/// failure is said but does not undo the save: the profile's menu can import
/// them again later.
async function importPickedCookies(id: string, name: string, cookies: ProfileFormDraft["cookies"]): Promise<void> {
  if (!cookies) return;
  if (useProfile.getState().running[id] !== undefined) { toast.err(t("useProfile.stopBeforeCookieImport")); return; }
  try {
    const n = await cookiesImport(id, cookies.items);
    toast.ok(n === 1 ? t("useProfile.cookieImportedOne") : t("useProfile.cookiesImportedMany", { n }));
  } catch (e) {
    toast.fail({ title: t("useProfile.cookiesImportFailed", { name }), detail: e, subject: name });
  }
}

/// The last step of a new profile with a password (#127): sealed once all else
/// landed. A failure is said; the profile is there, open, and its menu sets one later.
async function protectNew(id: string, name: string, password: string): Promise<void> {
  try {
    useProfile.getState().applyRows([await profileProtect(id, password)]);
    // Peek's copy of the fingerprint goes: a sealed profile shows none.
    forgetForm(id);
  } catch (e) {
    toast.fail({ title: t("profileLock.createdOpen", { name }), detail: e, subject: name });
  }
}

/// Saves the form (edit) or creates the profile (create), once: a second
/// press while one runs is ignored. True when it was written; on a failure
/// the form stays open with every value as typed and says why.
export async function saveProfileForm(): Promise<boolean> {
  const s = get();
  if (!s.open || !s.draft || busy(s) || awaitingTeamVersion(s)) return false;
  if (problemsOf(s.draft, s).name) { set({ tried: true, tab: "basics" }); return false; }
  if (s.mode === "template") return saveTemplateForm();
  // A number field shows text that is not a number: it is on screen, so nothing is saved behind it.
  if (s.badFields.length > 0) return false;
  if (passwordProblemOf(s)) { set({ tried: true, tab: "basics" }); return false; }
  if (s.mode === "edit" && !isDirty(s)) return true;
  // A team's rights refuse it: the form says why, and nothing is sent.
  if (rightsProblem(s)) return false;
  const session = s.session;
  const here = () => get().session === session;
  const team = inTeam();
  const epoch = spaceEpoch();
  set({ status: "saving", error: null, tried: true });
  let draft = s.draft;
  let name = draft.form.name.trim();
  // A protected profile is read again with the password it was opened with.
  const reread = (id: string) => (s.unlocked !== null ? useProfile.getState().unlockForm(id, s.unlocked) : useProfile.getState().loadForm(id));
  const readSavedDraft = (id: string) => team
    ? profileGetForEdit(id, epoch).then((stored) => draftOf(fromStored(stored), stored._meta?.folder))
    : reread(id).then((form) => draftOf(form));
  // Closed: the password goes with the form.
  const close = () => { if (here()) closeProfileForm(); };
  const failed = (error: string, title: string, detail?: unknown) => {
    if (here()) set({ status: "error", error, errorDetail: explainError(detail) ?? null });
    toast.fail({ title, detail, subject: name });
    return false;
  };

  const tagsFailed = async (id: string, baseline: ProfileFormDraft, error: unknown) => {
    if (!here()) return false;
    const latest = await readSavedDraft(id).catch(() => null);
    if (!here()) return false;
    // Keep the original tag baseline so retry still sends only the requested changes.
    const saved = { ...(latest ?? { ...baseline, form: draft.form }), tagIds: baseline.tagIds };
    const folder = draft.folder === baseline.folder ? saved.folder : draft.folder;
    set({
      mode: "edit", id, saved, draft: { ...draft, form: saved.form, folder },
      status: "error", error: t("profileForm.tagsSaveFailed"), errorDetail: explainError(error) ?? null, theirs: null,
    });
    return false;
  };

  // A partial create continues as an edit of the profile that already exists.
  const partlyCreated = async (id: string, line: string, why: unknown) => {
    const stored = await reread(id).catch(() => null);
    if (!here()) return false;
    if (!stored) { closeProfileForm(); return false; }
    const opened = { ...draftOf(stored), tagIds: [] };
    set({
      mode: "edit", id, saved: opened,
      draft: { ...draft, form: { ...draft.form, name, id: stored.id, rev: stored.rev } },
      status: "error", error: line, errorDetail: explainError(why) ?? null, theirs: null,
    });
    return false;
  };

  // 1. A proxy from a pasted line is added now, and the profile takes it.
  if (draft.newProxyLine) {
    try {
      const [entry] = await proxyBulkParse(draft.newProxyLine, "socks5");
      if (!entry) throw t("proxySelect.parseFailed");
      const proxy = await proxySave(entry);
      // The Proxies page keeps its own copy; the profile store reads its own.
      storeBus.emit("proxies", "profiles");
      await useProfile.getState().reload();
      draft = { ...draft, newProxyLine: "", form: { ...draft.form, proxy_id: proxy.id } };
      // A retry after a later failure must not add it twice.
      if (here()) set({ draft });
    } catch (e) {
      return failed(t("profileForm.proxyFailed"), t("proxySelect.addFailed"), e);
    }
  }
  if (!here()) return false;

  if (s.mode === "create") {
    const made = await useProfile.getState().createProfile({ ...draft, form: { ...draft.form, name } });
    if (!here()) return false;
    if (!made.meta) return failed(t("profileForm.createFailed"), t("useProfile.createFailed"), made.error);
    const meta = made.meta;
    if (made.failed) {
      // It exists: never made twice. The form goes on as its edit form, with
      // what did not land still to save, and says what that was.
      const line = made.failed.step === "folder" ? t("profileForm.createdNoFolder", { folder: draft.folder })
        : made.failed.step === "proxy" ? t("profileForm.createdNoProxy")
        : t("profileForm.createdNoFingerprint");
      toast.fail({ title: t("profileForm.createdPartly", { name: meta.name }), detail: made.failed.error, subject: meta.name });
      return partlyCreated(meta.id, line, made.failed.error);
    }
    if (draft.tagIds.length > 0 || draft.newTags.length > 0) {
      try {
        await useTags.getState().saveSelection(meta.id, draft.tagIds, draft.newTags, []);
      } catch (error) {
        draft = { ...draft, folder: meta.folder, form: { ...draft.form, name: meta.name, id: meta.id, proxy_id: meta.proxy_id } };
        return tagsFailed(meta.id, { ...draftOf(draft.form, meta.folder), tagIds: [] }, error);
      }
      if (!here()) return false;
    }
    await importPickedCookies(meta.id, meta.name, draft.cookies);
    if (s.password) await protectNew(meta.id, meta.name, s.password);
    close();
    const ui = useProfileUi.getState();
    // The list brought it into view already (or said that it hides it).
    if (selectVisible(ui).indexById.has(meta.id)) toast.saved(t("profileForm.created", { name: meta.name }));
    ui.openPeek(meta.id);
    return true;
  }

  // 2. After a team conflict, apply the editor's changes at the revision just read.
  const id = s.id!;
  const opened = s.saved!;
  const form = team && s.theirs ? reapplyEdits(opened.form, draft.form, s.theirs.form) : draft.form;
  name = form.name.trim();
  const rev = s.theirs?.form.rev ?? form.rev;
  if (settingsChanges(opened.form, draft.form).length > 0) {
    let why: unknown;
    const result = await useProfile.getState().saveProfile({ ...form, name, rev }, {
      onFailed: (e) => { why = e; }, password: s.unlocked ?? undefined, backing: s.theirs?.backing,
    });
    if (!here()) return false;
    if (result === "conflict") {
      if (team) await readTeamConflict(id, session, epoch);
      else {
        const latest = await reread(id).catch(() => null);
        if (here()) set({ status: "conflict", theirs: latest ? { form: latest } : null });
      }
      return false;
    }
    if (result === "failed") return failed(t("profileForm.saveFailed"), t("useProfile.saveFailed", { name }), why);
  }
  draft = { ...draft, form: { ...form, name, rev } };

  // Finish the tag write before moving the profile out of its current Folder.
  if (!sameTags(draft, opened)) {
    try {
      await useTags.getState().saveSelection(id, draft.tagIds, draft.newTags, opened.tagIds);
    } catch (error) {
      return tagsFailed(id, opened, error);
    }
    if (!here()) return false;
  }
  if (draft.folder !== opened.folder) {
    const store = useProfile.getState();
    if (draft.folder && !store.folderRegistry.includes(draft.folder)) store.rememberFolder(draft.folder);
    // Quiet: this form's own "saved" says it. A move that fails has told why
    // already; the form stays open with the Folder still to save.
    if (!(await store.moveMany([id], draft.folder, { quiet: true }))) {
      if (!here()) return false;
      const latest = await readSavedDraft(id).catch(() => null);
      if (!here()) return false;
      if (latest?.folder !== draft.folder) {
        // The settings step already settled. Keep its version on both sides
        // even if the server cannot answer a read while the move is failing.
        const saved = latest ?? draftOf(draft.form, opened.folder);
        set({
          saved, draft: { ...draft, form: saved.form, tagIds: saved.tagIds, newTags: [] },
          status: "error", error: t("profileForm.savedNoFolder", { folder: draft.folder }), errorDetail: null, theirs: null,
        });
        return false;
      }
      name = latest.form.name;
    }
    if (!here()) return false;
  }

  // 5. Cookies picked in the form, now that it is saved.
  await importPickedCookies(id, name, draft.cookies);
  // 6. The password of a new profile whose create stopped short, as its last step.
  if (s.password) await protectNew(id, name, s.password);

  // 7.
  toast.saved(t("profileForm.saved", { name }));
  close();
  return true;
}

/// Saves a template's form (#145): its settings as a profile would be saved,
/// cut to what a template keeps; where its fingerprints come from; its Folder
/// and tags. A tag name typed in becomes a tag now, as on a profile's Save.
async function saveTemplateForm(): Promise<boolean> {
  const s = get();
  const d = s.draft;
  if (!d || s.badFields.length > 0) return false;
  if (rightsProblem(s)) return false;
  if (s.template && !isDirty(s)) return true;
  const session = s.session;
  const here = () => get().session === session;
  set({ status: "saving", error: null, tried: true });
  const tags = useTags.getState();
  const made = d.newTags.map((n) => tags.create(n)?.id).filter((x): x is string => !!x);
  const lib = useProfile.getState().fingerprints.find((f) => f.id === d.form.gpu_preset_id) ?? null;
  const was = s.template ? useTemplates.getState().templates.find((x) => x.id === s.template) : undefined;
  const name = cleanTemplateName(d.form.name);
  try {
    const saved = await useTemplates.getState().save({
      id: s.template ?? "",
      name,
      source: sourceOfForm(d.form, lib, d.sourceKind ?? "library", HOST_OS),
      settings: settingsOfForm(d.form, lib),
      folder: d.folder,
      tags: [...new Set([...d.tagIds, ...made])],
      is_default: was?.is_default ?? false,
      updated_at: 0,
    });
    const store = useProfile.getState();
    if (d.folder && !store.folderRegistry.includes(d.folder)) store.rememberFolder(d.folder);
    if (here()) set({ open: false, status: "idle", session: get().session + 1 });
    toast.saved(was ? t("templates.saved", { name: saved.name }) : t("templates.created", { name: saved.name }));
    return true;
  } catch (e) {
    if (here()) set({ status: "error", error: t("templates.saveFailed", { name }), errorDetail: explainError(e) ?? null, draft: { ...d, tagIds: [...d.tagIds, ...made], newTags: [] } });
    toast.fail({ title: t("templates.saveFailed", { name }), detail: e, subject: name });
    return false;
  }
}

/** How a template's profiles get their fingerprints, in its form. */
export function setSourceKind(kind: SourceKind): void {
  const d = get().draft;
  if (!d || get().status === "saving" || get().mode !== "template") return;
  set({ draft: { ...d, sourceKind: kind } });
}
