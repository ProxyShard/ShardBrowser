import { useEffect, useId, useRef, useState } from "react";
import { Button, Chip, Input, Popover, Switch, Tooltip } from "@proxyshard/shardx-ui-kit";
import {
  SCHEDULE_KINDS, automationScheduleNext, dayName, describeSchedule, newSchedule, nextRunText, parseTimes, resultText, sameRule, scheduleProblem,
  type Schedule, type ScheduleKind, type ScheduleView,
} from "../../entities/automation";
import { formatExactRun, formatRelativeRun } from "../../entities/profile";
import { ChevronDownIcon, ClockIcon } from "../../shared/icons";
import { intlLocale, useLang, useT, type T } from "../../shared/i18n";
import { NumField } from "../../shared/ui/NumField";
import { SelectField } from "../../shared/ui/SelectField";

/** What the fields hold: text as typed, so a half-written time stays on screen. */
type Form = { enabled: boolean; kind: ScheduleKind; date: string; time: string; every: number; hours: boolean; times: string; days: number[] };

function formOf(s: Schedule): Form {
  const [date = "", time = ""] = s.at.split("T");
  const hours = s.every_minutes >= 60 && s.every_minutes % 60 === 0;
  return { enabled: s.enabled, kind: s.kind, date, time, every: hours ? s.every_minutes / 60 : s.every_minutes, hours, times: s.times.join(", "), days: s.days };
}

/** The schedule the fields say, over `base` (its computer and `since` stay). */
function scheduleOf(f: Form, base: Schedule): Schedule {
  return {
    ...base,
    enabled: f.enabled,
    kind: f.kind,
    at: f.date && f.time ? `${f.date.trim()}T${f.time.trim().padStart(5, "0")}` : "",
    every_minutes: f.hours ? f.every * 60 : f.every,
    times: parseTimes(f.times) ?? [],
    days: [...f.days].sort((a, b) => a - b),
  };
}

function kindLabel(t: T, k: ScheduleKind): string {
  switch (k) {
    case "once": return t("schedule.kindOnce");
    case "interval": return t("schedule.kindInterval");
    case "daily": return t("schedule.kindDaily");
    case "weekly": return t("schedule.kindWeekly");
  }
}

function problemText(t: T, key: string): string {
  switch (key) {
    case "schedule.problemAt": return t("schedule.problemAt");
    case "schedule.problemPast": return t("schedule.problemPast");
    case "schedule.problemEvery": return t("schedule.problemEvery");
    case "schedule.problemTimes": return t("schedule.problemTimes");
    default: return t("schedule.problemDays");
  }
}

/// The project's schedule behind one button in the editor's header, beside the
/// run settings: on or off, how it repeats, and what the timer did. A change is
/// part of the project's draft, saved with Save; one that cannot run stays in
/// the fields with the reason and never reaches the draft.
export function ScheduleButton({ schedule, saved, view, readOnly, onChange }: {
  /** The draft's schedule. */
  schedule: Schedule | null | undefined;
  /** As saved: a draft that differs shows when it would run once saved. */
  saved: Schedule | null | undefined;
  /** The backend's view of the saved one. */
  view: ScheduleView | undefined;
  readOnly: boolean;
  onChange: (next: Schedule) => void;
}) {
  const t = useT();
  const lang = useLang((s) => s.lang);
  const locale = intlLocale(lang);
  const uid = useId();
  const anchor = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const base = schedule ?? newSchedule(Date.now());
  const [form, setForm] = useState<Form>(() => formOf(base));

  const next = scheduleOf(form, base);
  const problem = scheduleProblem(next, Date.now());
  const update = (patch: Partial<Form>) => {
    const f = { ...form, ...patch };
    setForm(f);
    const s = scheduleOf(f, base);
    if (!scheduleProblem(s, Date.now())) onChange(s);
  };

  // When an unsaved rule would first run, asked of the backend (its clock and zone).
  const unsaved = !!schedule && !sameRule(schedule, saved);
  const [preview, setPreview] = useState<number | null>(null);
  const draftJson = JSON.stringify(schedule ?? null);
  useEffect(() => {
    const draft = JSON.parse(draftJson) as Schedule | null;
    if (!open || !unsaved || !draft?.enabled) { setPreview(null); return; }
    let alive = true;
    automationScheduleNext(draft).then((at) => { if (alive) setPreview(at); }, () => { if (alive) setPreview(null); });
    return () => { alive = false; };
  }, [open, unsaved, draftJson]);

  const now = Date.now();
  const on = !!saved?.enabled && !!view?.enabled;
  const elsewhere = on && !!view && !view.here && !!view.device_name;
  const label = schedule?.enabled ? t("schedule.buttonOn") : t("schedule.button");
  const tip = schedule?.enabled
    ? [describeSchedule(schedule, t, locale), view?.next_at && !unsaved ? t("schedule.next", { when: nextRunText(view.next_at * 1000, now, t, locale) }) : null].filter(Boolean).join(". ")
    : t("schedule.enable");
  const when = (s: number) => {
    const text = formatRelativeRun(s * 1000, now, lang);
    return text === t("profileRow.statusJustNow") || text === t("profileRow.statusYesterday") ? text.toLocaleLowerCase(lang) : text;
  };

  return (
    <>
      <Tooltip content={tip}>
        <Button
          ref={anchor}
          variant="neutral" mode="stroke" size="xsmall"
          data-schedule-button=""
          data-on={schedule?.enabled ? "" : undefined}
          leftIcon={<ClockIcon className="size-3.5" />}
          rightIcon={<ChevronDownIcon className="size-3.5" />}
          aria-haspopup="dialog"
          aria-expanded={open}
          onClick={() => {
            // The fields start from the draft each time the popover opens.
            if (!open) setForm(formOf(base));
            setOpen((v) => !v);
          }}
        >
          {label}
        </Button>
      </Tooltip>
      <Popover open={open} onOpenChange={setOpen} anchorRef={anchor} align="end" aria-label={t("schedule.button")} className="w-[300px] p-3">
        <fieldset disabled={readOnly} className="m-0 flex min-w-0 flex-col gap-3 border-0 p-0">
          <Switch label={t("schedule.enable")} checked={form.enabled} onChange={(enabled) => update({ enabled })} />
          <SelectField<ScheduleKind>
            label={t("schedule.repeat")}
            value={form.kind}
            options={SCHEDULE_KINDS.map((k) => ({ value: k, label: kindLabel(t, k) }))}
            onChange={(kind) => update({ kind })}
          />
          {form.kind === "once" && (
            <div className="grid grid-cols-2 gap-2">
              <Input label={t("schedule.date")} inputSize="xsmall" wrapperClassName="gap-[6px]" technical placeholder="2026-12-24" value={form.date} onChange={(e) => update({ date: e.target.value })} />
              <Input label={t("schedule.time")} inputSize="xsmall" wrapperClassName="gap-[6px]" technical placeholder="09:30" value={form.time} onChange={(e) => update({ time: e.target.value })} />
            </div>
          )}
          {form.kind === "interval" && (
            <div className="grid grid-cols-2 items-end gap-2">
              <NumField label={t("schedule.every")} value={form.every} min={1} onChange={(every) => update({ every })} />
              <SelectField<"m" | "h">
                aria-label={t("schedule.unit")}
                value={form.hours ? "h" : "m"}
                options={[{ value: "m", label: t("schedule.unitMinutes") }, { value: "h", label: t("schedule.unitHours") }]}
                onChange={(u) => update({ hours: u === "h" })}
              />
            </div>
          )}
          {form.kind === "weekly" && (
            <div role="group" aria-labelledby={`${uid}-days`} className="flex flex-col gap-[6px]">
              <span id={`${uid}-days`} className="text-secondary text-text-sub-600">{t("schedule.days")}</span>
              <div className="flex flex-wrap gap-1">
                {[1, 2, 3, 4, 5, 6, 7].map((d) => (
                  <Chip key={d} size="xsmall" selected={form.days.includes(d)} onClick={() => update({ days: form.days.includes(d) ? form.days.filter((x) => x !== d) : [...form.days, d] })}>
                    {dayName(d, locale)}
                  </Chip>
                ))}
              </div>
            </div>
          )}
          {(form.kind === "daily" || form.kind === "weekly") && (
            <Input label={t("schedule.times")} hint={t("schedule.timesHelp")} inputSize="xsmall" wrapperClassName="gap-[6px]" technical placeholder="09:00, 18:30" value={form.times} onChange={(e) => update({ times: e.target.value })} />
          )}
          {problem && <p role="alert" data-schedule-problem className="m-0 text-secondary text-error-text">{problemText(t, problem)}</p>}
        </fieldset>

        <div data-schedule-status className="mt-3 flex flex-col gap-1.5 border-t border-stroke-soft-200 pt-3 text-secondary">
          {elsewhere ? (
            <>
              <p className="m-0 text-text-sub-600">{t("schedule.elsewhere", { device: view!.device_name })}</p>
              {!readOnly && (
                <Button variant="neutral" mode="stroke" size="2xsmall" className="self-start" onClick={() => onChange({ ...(schedule ?? base), device_id: "" })}>
                  {t("schedule.moveHere")}
                </Button>
              )}
            </>
          ) : unsaved && next.enabled && !problem ? (
            <p data-schedule-next className="m-0 text-text-sub-600">
              {preview ? t("schedule.unsavedNext", { when: nextRunText(preview * 1000, now, t, locale) }) : t("schedule.noNext")}
            </p>
          ) : on && !unsaved ? (
            <Tooltip content={view?.next_at ? formatExactRun(view.next_at * 1000, lang) : undefined}>
              <p data-schedule-next className="m-0 text-text-sub-600">
                {view?.next_at ? t("schedule.next", { when: nextRunText(view.next_at * 1000, now, t, locale) }) : t("schedule.noNext")}
              </p>
            </Tooltip>
          ) : null}
          {view?.last && (
            <div data-schedule-last data-result={view.last.result}>
              <p className={view.last.result === "failed" || view.last.result === "refused" ? "m-0 text-error-text" : "m-0 text-text-sub-600"}>
                {resultText(view.last.result, when(view.last.result === "running" ? view.last.due : view.last.at), t)}
              </p>
              {view.last.note && <p className="m-0 break-words text-help text-text-soft-400">{view.last.note}</p>}
            </div>
          )}
          <p className="m-0 text-help text-text-soft-400">{t("schedule.help")} {t("schedule.helpSkip")}</p>
        </div>
      </Popover>
    </>
  );
}
