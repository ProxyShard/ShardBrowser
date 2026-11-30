import { useRef, useState } from "react";
import { DialogModal, Input, Switch, useLatched } from "@proxyshard/shardx-ui-kit";
import { useProxy, type ProxySubscription } from "../../../entities/proxy";
import { useT } from "../../../shared/i18n";
import { commitFocusedField } from "../../../shared/lib/commitField";
import { useDialogLife } from "../../../shared/lib/useDialogLife";
import { Field } from "../../../shared/ui/Field";
import { SelectField } from "../../../shared/ui/SelectField";

const INTERVALS = [1, 3, 6, 12, 24, 72] as const;

/// Edit an existing proxy subscription (opened via More -> Edit subscription on
/// a subscription header card). New subscriptions are added through Add proxies.
export function SubscriptionDialog() {
  const editingId = useProxy((s) => s.editingSubscriptionId);
  const close = useProxy((s) => s.closeSubscriptionDialog);
  const life = useDialogLife(editingId != null);
  const shown = useLatched(editingId);
  if (!life.mounted || !shown) return null;
  return (
    <SubscriptionDialogBody
      key={life.session}
      id={shown}
      open={editingId != null}
      onClose={close}
    />
  );
}

function SubscriptionDialogBody({
  id,
  open,
  onClose,
}: {
  id: string;
  open: boolean;
  onClose: () => void;
}) {
  const t = useT();
  const subscriptions = useProxy((s) => s.subscriptions);
  const updateSubscription = useProxy((s) => s.updateSubscription);
  const refreshSubscription = useProxy((s) => s.refreshSubscription);

  const existing: ProxySubscription | undefined = subscriptions.find((s) => s.id === id);

  const [url, setUrl] = useState(() => existing?.url ?? "");
  const [name, setName] = useState(() => (existing?.name_override ? existing.name : ""));
  const [autoUpdate, setAutoUpdate] = useState(() => existing?.auto_update ?? true);
  const [intervalHours, setIntervalHours] = useState<number>(() => {
    const h = existing?.update_interval_hours ?? 12;
    return INTERVALS.includes(h as (typeof INTERVALS)[number]) ? h : 12;
  });
  const [saving, setSaving] = useState(false);
  const [blurred, setBlurred] = useState(false);
  const [tried, setTried] = useState(false);
  const urlRef = useRef<HTMLInputElement>(null);

  if (!existing) return null;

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
    trimmedUrl !== existing.url ||
    name.trim() !== (existing.name_override ? existing.name : "") ||
    autoUpdate !== existing.auto_update ||
    intervalHours !== existing.update_interval_hours;

  const canSave = !saving && urlValidHost && dirty;

  const note = saving
    ? null
    : !trimmedUrl && (blurred || tried)
      ? t("proxySub.urlRequired")
      : trimmedUrl && !urlValidHost
        ? t("proxySub.urlInvalid")
        : !dirty
          ? t("editProxy.noChanges")
          : null;

  const save = async () => {
    setTried(true);
    if (!canSave) return;
    setSaving(true);
    try {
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
      title={t("proxySub.dialogEditTitle", { name: existing.name })}
      dirty={dirty}
      initialFocusRef={urlRef}
      onConfirm={() => {
        commitFocusedField();
        void save();
      }}
      confirmLabel={t("editProxy.save")}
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
            onChange={(e) => setUrl(e.target.value)}
            onBlur={() => setBlurred(true)}
            error={
              (blurred || tried) && !trimmedUrl
                ? t("proxySub.urlRequired")
                : trimmedUrl && !urlValidHost
                  ? t("proxySub.urlInvalid")
                  : undefined
            }
          />
          <Field
            label={t("proxySub.nameLabel")}
            placeholder={existing.name}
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
