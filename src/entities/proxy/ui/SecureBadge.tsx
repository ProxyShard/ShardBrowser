import { Badge, Tooltip } from "@proxyshard/shardx-ui-kit";
import { useT } from "../../../shared/i18n";
import { LockedIcon } from "../../../shared/icons";

/// Beside the UDP badge when the proxy's TLS check passed: traffic to it can be encrypted.
export function SecureBadge() {
  const t = useT();
  return (
    <Tooltip content={t("proxyPeek.secureHint")}>
      <Badge data-proxy-secure color="success" size="small" lead={<LockedIcon className="size-3.5" />}>
        {t("proxyPeek.secure")}
      </Badge>
    </Tooltip>
  );
}
