import { useRef, useState } from "react";
import { DialogModal, Input, Switch, useLatched } from "@proxyshard/shardx-ui-kit";
import { useProxy, type ProxySubscription } from "../../../entities/proxy";
import { useT } from "../../../shared/i18n";
import { commitFocusedField } from "../../../shared/lib/commitField";
import { useDialogLife } from "../../../shared/lib/useDialogLife";
import { Field } from "../../../shared/ui/Field";
import { SelectField } from "../../../shared/ui/SelectField";

const INTERVALS = [1, 3, 6, 12, 24, 72] as const;

/// Add or edit a proxy subscription. Opened from the subscription tab strip,
/// the Proxies header menu, the command palette, or the Bulk importer URL hint.
export function SubscriptionDialog() {
  const subDialog = useProxy((s) => s.subDialog);
  const close = useProxy((s) => s.closeSubscriptionDialog);
  const life = useDialogLife(subDialog != null);
  const shown = useLatched(subDialog);
  if (!life.mounted || !shown) return null;
  return (
    <SubscriptionDialogBody
      key={life.session}
      mode={shown}
      open={subDialog != null}
      onClose={close}
    />
  );
}

function SubscriptionDialogBody({
  mode,
  open,
  onClose,
}: {
  mode: { mode: "add"; initialUrl?: string } | { mode: "edit"; id: string };
  open: boolean;
  onClose: () => void;
}) {
  const t = useT();
  const subscriptions = useProxy((s) => s.subscriptions);
  const addSubscription = useProxy((s) => s.addSubscription);
  const updateSubscription = useProxy((s) => s.updateSubscription);
  const refreshSubscription = useProxy((s) => s.refreshSubscription);

  const existing: ProxySubscription | undefined =
    mode.mode === "edit" ? subscriptions.find((s) => s.id === mode.id) : undefined;

  const [url, setUrl] = useState(() =>
    mode.mode === "edit" ? existing?.url ?? "" : mode.initialUrl ?? "",
  );
  const [name, setName] = useState(() =>
    mode.mode === "edit" && existing?.name_override ? existing.name : "",
  );
  const [autoUpdate, setAutoUpdate] = useState(() =>
    mode.mode === "edit" ? existing?.auto_update ?? true : true,
  );
  const [intervalHours, setIntervalHours] = useState<number>(() => {
    const h = mode.mode === "edit" ? existing?.update_interval_hours ?? 12 : 12;
    return INTERVALS.includes(h as (typeof INTERVALS)[number]) ? h : 12;
  });
  const [saving, setSaving] = useState(false);
  const [touched, setTouched] = useState(false);
  const [blurred, setBlurred] = useState(false);
  const [tried, setTried] = useState(false);
  const urlRef = useRef<HTMLInputElement>(null);

  const trimmedUrl = url.trim();
  const urlOk = /^https?:\/\/\S+$/i.test(trimmedUrl);
  const urlValidHost = (() => {
    if (!urlOk) return false;
    try {
      const u = new URL(trimmedUrl);
      return (u.protocol === "http:" || u.protocol === "https:") && !!u.hostname;
    } catch {
      return false;
    }
  })();

  const dirty =
    mode.mode === "add"
      ? trimmedUrl.length > 0 || name.trim().length > 0
      : !!existing &&
        (trimmedUrl !== existing.url ||
          name.trim() !== (existing.name_override ? existing.name : "") ||
          autoUpdate !== existing.auto_update ||
          intervalHours !== existing.update_interval_hours);

  const canSave = !saving && urlValidHost && (mode.mode === "add" || dirty);

  const showUrlErr = tried || (blurred && touched);
  const note = saving
    ? null
    : !trimmedUrl && showUrlErr
      ? t("proxySub.urlRequired")
      : trimmedUrl && !urlValidHost
        ? t("proxySub.urlInvalid")
        : mode.mode === "edit" && !dirty
          ? t("editProxy.noChanges")
          : null;

  const save = async () => {
    setTried(true);
    if (!canSave) return;
    setSaving(true);
    try {
      if (mode.mode === "add") {
        const res = await addSubscription({
          url: trimmedUrl,
          name: name.trim() || null,
          autoUpdate,
          updateIntervalHours: intervalHours,
        });
        if (res && open) onClose();
      } else if (existing) {
        const urlChanged = trimmedUrl !== existing.url;
        const updated = await updateSubscription(existing.id, {
          url: urlChanged ? trimmedUrl : undefined,
          name: name.trim(),
          auto_update: autoUpdate,
          update_interval_hours: intervalHours,
        });
        if (updated) {
          if (urlChanged) void refreshSubscription(existing.id);
          if (open) onClose();
        }
      }
    } finally {
      setSaving(false);
    }
  };

  return (
    <DialogModal
      open={open}
      onOpenChange={(o) => {
        if (!o && !saving) onClose();
      }}
      title={
        mode.mode === "add"
          ? t("proxySub.dialogAddTitle")
          : t("proxySub.dialogEditTitle", { name: existing?.name ?? "" })
      }
      dirty={dirty}
      initialFocusRef={urlRef}
      onConfirm={() => {
        commitFocusedField();
        void save();
      }}
      confirmLabel={
        mode.mode === "add"
          ? saving
            ? t("proxySub.adding")
            : t("proxySub.addConfirm")
          : t("editProxy.save")
      }
      isLoading={saving}
      isDisabled={!canSave}
      footerNote={note}
    >
      <fieldset disabled={saving} className="m-0 min-w-0 border-0 p-0">
        <div className="flex flex-col gap-4 py-4">
          <Input
            ref={urlRef}
            label={t("proxySub.urlLabel")}
            inputSize="xsmall"
            wrapperClassName="gap-[6px]"
            className="mono"
            placeholder="https://…"
            value={url}
            onChange={(e) => { setTouched(true); setUrl(e.target.value); }}
            onBlur={() => setBlurred(true)}
            error={
              showUrlErr && !trimmedUrl
                ? t("proxySub.urlRequired")
                : trimmedUrl && !urlValidHost
                  ? t("proxySub.urlInvalid")
                  : undefined
            }
          />
          <Field
            label={t("proxySub.nameLabel")}
            placeholder={
              mode.mode === "edit" && existing ? existing.name : t("proxySub.namePlaceholder")
            }
            value={name}
            onChange={setName}
          />
          <div className="flex items-center justify-between gap-3">
            <div className="flex flex-col gap-0.5">
              <span className="text-ui text-text-strong-950">{t("proxySub.autoUpdateLabel")}</span>
              <span className="text-secondary text-text-soft-400">
                {t("proxySub.autoUpdateHint")}
              </span>
            </div>
            <Switch
              checked={autoUpdate}
              onChange={setAutoUpdate}
              aria-label={t("proxySub.autoUpdateLabel")}
            />
          </div>
          <SelectField
            label={t("proxySub.intervalLabel")}
            value={intervalHours}
            disabled={!autoUpdate}
            options={INTERVALS.map((hours) => ({
              value: hours,
              label: t("proxySub.everyHours", { hours }),
            }))}
            onChange={setIntervalHours}
          />
        </div>
      </fieldset>
    </DialogModal>
  );
}
