import { useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Badge, Button, cn, IconButton, Menu, ProgressBar, Tooltip } from "@proxyshard/shardx-ui-kit";
import { useProxy } from "../../entities/proxy";
import { inTeam, useRightsChange } from "../../entities/space";
import {
  CopyIcon,
  DeleteIcon,
  EditIcon,
  ExternalLinkIcon,
  GlobeIcon,
  HelpCircleIcon,
  InfoIcon,
  MoreIcon,
  RefreshIcon,
} from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { copySecret } from "../../shared/lib/clipboard";
import { explainError } from "../../shared/lib/errors";
import { fmtBytes } from "../../shared/lib/format";
import { fmtDay, fmtRelative, fmtTs } from "../../shared/lib/utils";
import { confirmModal } from "../../shared/model/confirm";
import { toast } from "../../shared/model/toast";

/// Dedicated header card rendered directly above the Proxies table when a
/// subscription tab is selected. Displays provider metadata, traffic quota,
/// expiration countdown, collapsible provider announcements, and actions.
export function SubscriptionHeader() {
  const t = useT();
  useRightsChange();
  const active = useProxy((s) => s.activeSubscription);
  const subscriptions = useProxy((s) => s.subscriptions);
  const proxies = useProxy((s) => s.proxies);
  const refreshingMap = useProxy((s) => s.subRefreshing);
  const refreshSubscription = useProxy((s) => s.refreshSubscription);
  const openEdit = useProxy((s) => s.openEditSubscription);
  const deleteSubscription = useProxy((s) => s.deleteSubscription);
  const bulkTest = useProxy((s) => s.bulkTest);

  const [menuOpen, setMenuOpen] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const menuAnchor = useRef<HTMLButtonElement>(null);

  if (inTeam() || active === "all" || active === "manual") return null;
  const sub = subscriptions.find((s) => s.id === active);
  if (!sub) return null;

  const refreshing = !!refreshingMap[sub.id];
  const subProxyIds = proxies.filter((p) => p.subscription_id === sub.id).map((p) => p.id);
  const usedBytes = (sub.upload_bytes ?? 0) + (sub.download_bytes ?? 0);
  const hasTotal = sub.total_bytes != null && sub.total_bytes > 0;
  const hasTrafficRow = hasTotal || usedBytes > 0 || sub.expire_at != null;

  const pct = hasTotal ? Math.min(100, (usedBytes / sub.total_bytes!) * 100) : 0;
  const barColor = pct >= 95 ? "error" : pct >= 80 ? "warning" : "primary";

  const now = Date.now();
  const expireDays =
    sub.expire_at != null ? Math.ceil((sub.expire_at * 1000 - now) / 86_400_000) : null;
  const isLongAnnounce = !!sub.announce && (sub.announce.includes("\n") || sub.announce.length > 140);

  const handleOpenExternal = (url: string) => {
    openUrl(url).catch(() => toast.err(t("proxySub.openLinkFailed")));
  };

  const handleCopyUrl = () => {
    copySecret(sub.url).then(
      () => toast.ok(t("proxySub.linkCopied"), { detail: t("clipboard.clearsSoon") }),
      (e) => toast.fail({ title: t("commands.copyFailed"), detail: e }),
    );
  };

  const handleDelete = async () => {
    const choice = await confirmModal({
      title: t("proxySub.deleteTitle", { name: sub.name }),
      message: t("proxySub.deleteMessage", { n: subProxyIds.length }),
      buttons: [
        { label: t("confirm.cancel"), value: null },
        { label: t("proxySub.deleteKeepProxies"), value: "keep" },
        { label: t("proxySub.deleteWithProxies"), value: "remove", danger: true, primary: true },
      ],
    });
    if (choice === "keep") await deleteSubscription(sub.id, false);
    else if (choice === "remove") await deleteSubscription(sub.id, true);
  };

  const cadenceText = sub.auto_update
    ? t("proxySub.autoCadence", { hours: sub.update_interval_hours })
    : t("proxySub.manualCadence");

  return (
    <section
      data-subscription-header={sub.id}
      aria-label={sub.name}
      className="mb-2.5 flex flex-none flex-col gap-2.5 rounded-panel bg-bg-raised p-3 shadow-(--shadow-xs)"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <h2 className="m-0 min-w-0 truncate text-panel-title text-text-strong-950">
              {sub.name}
            </h2>
            <Badge color="gray" size="small">
              {sub.node_count === 1
                ? t("proxySub.nodeCountOne")
                : t("proxySub.nodeCount", { n: sub.node_count })}
            </Badge>
            {sub.skipped_count > 0 && (
              <Tooltip content={t("proxySub.skippedHint", { n: sub.skipped_count })}>
                <Badge color="warning" size="small">
                  {t("proxySub.skippedBadge", { n: sub.skipped_count })}
                </Badge>
              </Tooltip>
            )}
            {sub.last_error && (
              <Tooltip content={explainError(sub.last_error) ?? sub.last_error}>
                <Badge color="error" size="small" dot>
                  {t("proxySub.syncError")}
                </Badge>
              </Tooltip>
            )}
          </div>
          <div className="flex flex-wrap items-center text-secondary text-text-soft-400">
            <span>
              {cadenceText}
              {sub.last_updated ? ",\u00a0" : ""}
            </span>
            {sub.last_updated && (
              <Tooltip content={fmtTs(sub.last_updated)}>
                <span>{t("proxySub.updatedAgo", { when: fmtRelative(sub.last_updated, now, false) })}</span>
              </Tooltip>
            )}
          </div>
        </div>

        <div className="flex flex-none items-center gap-1.5">
          <Button
            variant="primary"
            mode="lighter"
            size="3xsmall"
            leftIcon={<RefreshIcon className="size-3.5" />}
            isLoading={refreshing}
            onClick={() => void refreshSubscription(sub.id)}
          >
            {t("proxySub.updateNow")}
          </Button>
          {subProxyIds.length > 0 && (
            <Button
              variant="neutral"
              mode="stroke"
              size="3xsmall"
              onClick={() => void bulkTest(subProxyIds)}
            >
              {t("proxySub.testAll")}
            </Button>
          )}
          {sub.web_page_url && (
            <Tooltip content={t("proxySub.openWebsite")}>
              <IconButton
                size="3xsmall"
                mode="stroke"
                label={t("proxySub.openWebsite")}
                icon={<GlobeIcon className="size-3.5" />}
                onClick={() => handleOpenExternal(sub.web_page_url!)}
              />
            </Tooltip>
          )}
          {sub.support_url && (
            <Tooltip content={t("proxySub.openSupport")}>
              <IconButton
                size="3xsmall"
                mode="stroke"
                label={t("proxySub.openSupport")}
                icon={<HelpCircleIcon className="size-3.5" />}
                onClick={() => handleOpenExternal(sub.support_url!)}
              />
            </Tooltip>
          )}
          <IconButton
            ref={menuAnchor}
            size="3xsmall"
            mode="stroke"
            label={t("pageHeader.more")}
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            icon={<MoreIcon className="size-3.5" />}
            onClick={() => setMenuOpen((v) => !v)}
          />
          <Menu
            open={menuOpen}
            onOpenChange={setMenuOpen}
            anchor={menuAnchor}
            align="end"
            aria-label={t("pageHeader.more")}
            items={[
              {
                label: t("proxySub.editAction"),
                icon: <EditIcon className="size-3.5" />,
                onSelect: () => openEdit(sub.id),
              },
              {
                label: t("proxySub.copyLink"),
                icon: <CopyIcon className="size-3.5" />,
                onSelect: handleCopyUrl,
              },
              { type: "separator" },
              {
                label: t("proxySub.deleteAction"),
                icon: <DeleteIcon className="size-3.5" />,
                danger: true,
                onSelect: () => void handleDelete(),
              },
            ]}
          />
        </div>
      </div>

      {hasTrafficRow && (
        <div className="flex flex-col gap-1.5">
          <div className="flex flex-wrap items-center justify-between gap-2 text-secondary">
            <span className="tabular-nums text-text-sub-600">
              {hasTotal
                ? t("proxySub.trafficUsedOf", {
                    used: fmtBytes(usedBytes),
                    total: fmtBytes(sub.total_bytes!),
                  })
                : t("proxySub.trafficUsedOnly", { used: fmtBytes(usedBytes) })}
            </span>
            {sub.expire_at != null && (
              <span
                className={
                  expireDays !== null && expireDays <= 0
                    ? "text-error-text"
                    : expireDays !== null && expireDays <= 7
                      ? "text-warning-text"
                      : "text-text-sub-600"
                }
              >
                {expireDays !== null && expireDays <= 0
                  ? t("proxySub.expiredOn", { date: fmtDay(`@${sub.expire_at}`) })
                  : t("proxySub.expiresOn", {
                      date: fmtDay(`@${sub.expire_at}`),
                      days: Math.max(0, expireDays ?? 0),
                    })}
              </span>
            )}
          </div>
          {hasTotal && (
            <ProgressBar
              value={usedBytes}
              max={sub.total_bytes!}
              color={barColor}
              showValue
              aria-label={t("proxySub.trafficLabel")}
            />
          )}
        </div>
      )}

      {sub.announce && (
        <div className="flex items-start gap-2 rounded-control bg-bg-weak-50 px-2.5 py-2">
          <InfoIcon className="mt-0.5 size-3.5 flex-none text-text-soft-400" />
          <div className="min-w-0 flex-1 text-secondary text-text-sub-600">
            <p className={cn("m-0 whitespace-pre-line break-words", !expanded && "line-clamp-2")}>
              {sub.announce}
            </p>
            {isLongAnnounce && (
              <Button
                variant="neutral"
                mode="link"
                size="3xsmall"
                className="mt-0.5"
                onClick={() => setExpanded((v) => !v)}
              >
                {expanded ? t("proxySub.showLess") : t("proxySub.showMore")}
              </Button>
            )}
          </div>
          {sub.announce_url && (
            <Tooltip content={t("proxySub.openAnnouncement")}>
              <IconButton
                size="3xsmall"
                mode="ghost"
                label={t("proxySub.openAnnouncement")}
                icon={<ExternalLinkIcon className="size-3.5" />}
                onClick={() => handleOpenExternal(sub.announce_url!)}
              />
            </Tooltip>
          )}
        </div>
      )}
    </section>
  );
}
