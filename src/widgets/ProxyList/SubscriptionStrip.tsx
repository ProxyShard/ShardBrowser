import { Button } from "@proxyshard/shardx-ui-kit";
import { useProxy } from "../../entities/proxy";
import { inTeam, useRightsChange } from "../../entities/space";
import { AddIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";

/// Horizontal filter tabs above the Proxies list once at least one
/// subscription exists: All, Manual proxies (when any exist), and one tab per
/// subscription. Hidden in Team workspaces.
export function SubscriptionStrip() {
  const t = useT();
  useRightsChange();
  const subscriptions = useProxy((s) => s.subscriptions);
  const proxies = useProxy((s) => s.proxies);
  const active = useProxy((s) => s.activeSubscription);
  const setActive = useProxy((s) => s.setActiveSubscription);
  const openAdd = useProxy((s) => s.openAddSubscription);
  const refreshing = useProxy((s) => s.subRefreshing);

  if (inTeam() || subscriptions.length === 0) return null;

  const manualCount = proxies.filter((p) => !p.subscription_id).length;

  return (
    <div
      role="tablist"
      aria-label={t("proxySub.tabsLabel")}
      className="mb-2 flex flex-wrap items-center gap-1.5"
    >
      <Button
        role="tab"
        aria-selected={active === "all"}
        variant="neutral"
        mode={active === "all" ? "lighter" : "ghost"}
        size="2xsmall"
        onClick={() => setActive("all")}
      >
        <span className="flex items-center gap-1.5">
          <span>{t("proxySub.tabAll")}</span>
          <span className="tabular-nums text-text-soft-400">{proxies.length}</span>
        </span>
      </Button>

      {manualCount > 0 && (
        <Button
          role="tab"
          aria-selected={active === "manual"}
          variant="neutral"
          mode={active === "manual" ? "lighter" : "ghost"}
          size="2xsmall"
          onClick={() => setActive("manual")}
        >
          <span className="flex items-center gap-1.5">
            <span>{t("proxySub.tabManual")}</span>
            <span className="tabular-nums text-text-soft-400">{manualCount}</span>
          </span>
        </Button>
      )}

      {subscriptions.map((sub) => {
        const isActive = active === sub.id;
        const isRefreshing = !!refreshing[sub.id];
        return (
          <Button
            key={sub.id}
            role="tab"
            aria-selected={isActive}
            data-sub-tab={sub.id}
            variant="neutral"
            mode={isActive ? "lighter" : "ghost"}
            size="2xsmall"
            onClick={() => setActive(sub.id)}
          >
            <span className="flex items-center gap-1.5">
              {sub.last_error && (
                <span
                  className="h-[6px] w-[6px] flex-none rounded-full bg-error-base"
                  aria-hidden
                />
              )}
              <span className="max-w-[180px] truncate">{sub.name}</span>
              <span className="tabular-nums text-text-soft-400">
                {isRefreshing ? "…" : sub.node_count}
              </span>
            </span>
          </Button>
        );
      })}

      <div className="ml-auto">
        <Button
          variant="neutral"
          mode="stroke"
          size="2xsmall"
          leftIcon={<AddIcon className="size-3.5" />}
          onClick={() => openAdd()}
        >
          {t("proxySub.addAction")}
        </Button>
      </div>
    </div>
  );
}
