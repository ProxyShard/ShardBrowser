import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { DialogModal, IconButton, Input, Switch, useLatched } from "@proxyshard/shardx-ui-kit";
import { EyeIcon, EyeOffIcon } from "../../../shared/icons";
import { isMod } from "../../../shared/lib/keyboard";
import { commitFocusedField } from "../../../shared/lib/commitField";
import { useDialogLife } from "../../../shared/lib/useDialogLife";
import { toast } from "../../../shared/model/toast";
import { useUnsaved } from "../../../shared/model/unsaved";
import { Field } from "../../../shared/ui/Field";
import { NumField } from "../../../shared/ui/NumField";
import { SelectField } from "../../../shared/ui/SelectField";
import { useT } from "../../../shared/i18n";
import {
  emptyVlessConfig,
  isValidUuid,
  normalizeVlessConfig,
  parseVlessUri,
  proxyRotationGet,
  proxyRotationSet,
  sameVlessConfig,
  useProxy,
  useRotation,
  VLESS_FINGERPRINTS,
  VLESS_FLOWS,
  VLESS_NETWORKS,
  VLESS_SECURITIES,
  type ProxyEntry,
  type VlessConfig,
} from "../../../entities/proxy";

const FIELDS = ["name", "kind", "host", "port", "username", "password", "country", "notes"] as const;

/// Edit proxy (manual save, owner 2026-10-07): one dialog changes a proxy,
/// and nothing is written until Save. Opened by the proxy panel's Edit;
/// `id` null is closed. The dialog's body is kept through its exit.
export function EditProxyDialog({ id, onClose }: { id: string | null; onClose: () => void }) {
  const life = useDialogLife(id != null);
  const shown = useLatched(id);
  if (!life.mounted || !shown) return null;
  // Keyed so each opening starts from the proxy as it is now.
  return <EditProxyBody key={life.session} id={shown} open={id != null} onClose={onClose} />;
}

function EditProxyBody({ id, open, onClose }: { id: string; open: boolean; onClose: () => void }) {
  const t = useT();
  const saveProxy = useProxy((s) => s.saveProxy);
  const stored = useProxy((s) => s.proxies.find((p) => p.id === id));
  // What it opened with: the draft is compared with it to know what changed.
  const [opened] = useState(() => useProxy.getState().proxies.find((p) => p.id === id));
  const [draft, setDraft] = useState(opened);
  const [status, setStatus] = useState<"idle" | "saving" | "error">("idle");
  // The host says why it is empty once it was left, or Save was pressed.
  const [blurred, setBlurred] = useState(false);
  const [tried, setTried] = useState(false);
  const [shownPassword, setShownPassword] = useState(false);
  const [shownUuid, setShownUuid] = useState(false);
  const [vlessPaste, setVlessPaste] = useState("");
  const [vlessPasteBad, setVlessPasteBad] = useState(false);
  // The port field shows text that is not a port (emptied, a letter): the
  // draft keeps the last good one, which is not what the field shows, so
  // Save waits until it is a port again.
  const [portBad, setPortBad] = useState(false);
  const nameRef = useRef<HTMLInputElement>(null);
  const busy = useRef(false);
  // #162: the change-IP link, kept on this computer apart from the proxy.
  const [openedLink, setOpenedLink] = useState<string | null>(null);
  const [link, setLink] = useState("");
  useEffect(() => {
    let alive = true;
    proxyRotationGet(id).then((l) => { if (alive) { setOpenedLink(l ?? ""); setLink(l ?? ""); } }, () => { if (alive) setOpenedLink(""); });
    return () => { alive = false; };
  }, [id]);
  const linkChanged = openedLink != null && link.trim() !== openedLink;
  const linkOk = link.trim() === "" || /^https?:\/\/\S+$/i.test(link.trim());

  const changed = opened && draft ? FIELDS.filter((k) => draft[k] !== opened[k]) : [];
  const vlessChanged = !!(
    opened &&
    draft &&
    (draft.kind === "vless" || opened.kind === "vless") &&
    !sameVlessConfig(draft.vless, opened.vless)
  );
  const entryDirty = changed.length > 0 || vlessChanged;
  const dirty = entryDirty || linkChanged;

  // Gone before it opened, or while it is open (deleted elsewhere): saving
  // would bring it back, so the dialog closes and says why. "Could not be
  // saved" only when there was something to save.
  const gone = !stored;
  useEffect(() => {
    if (!open || !gone || busy.current) return;
    const who = { name: opened ? opened.name || `${opened.host}:${opened.port}` : "" };
    toast.err(dirty ? t("editProxy.gone", who) : t("editProxy.goneClean", who));
    onClose();
  }, [open, gone, dirty, opened, onClose, t]);

  const vless = normalizeVlessConfig(draft?.vless);
  const hostOk = !!draft?.host.trim();
  const uuidEmpty = draft?.kind === "vless" && !draft.username.trim();
  const uuidFormatOk = draft?.kind !== "vless" || isValidUuid(draft.username);
  const uuidOk = !uuidEmpty && uuidFormatOk;
  const realityOk = draft?.kind !== "vless" || vless.security !== "reality" || (!!vless.public_key?.trim() && !!vless.sni?.trim());
  const httpRemoved = draft?.kind === "vless" && vless.network === "http";
  const insecurePinOk = draft?.kind !== "vless" || vless.security !== "tls" || !vless.allow_insecure || !!vless.pinned_peer_cert_sha256?.trim();
  const extraOk = (() => {
    if (draft?.kind !== "vless" || vless.network !== "xhttp" || !vless.extra?.trim()) return true;
    try {
      const val = JSON.parse(vless.extra);
      return val !== null && typeof val === "object" && !Array.isArray(val);
    } catch {
      return false;
    }
  })();
  const vlessPasteOk = !vlessPasteBad && (!vlessPaste.trim() || !!parseVlessUri(vlessPaste.trim()));
  const saving = status === "saving";
  const canSave = !!draft && hostOk && uuidOk && realityOk && !httpRemoved && insecurePinOk && extraOk && vlessPasteOk && !portBad && linkOk && dirty && !saving;
  const name = opened ? opened.name || `${opened.host}:${opened.port}` : "";

  const patch = (changes: Partial<ProxyEntry>) => {
    setDraft((d) => d && { ...d, ...changes });
    if (status === "error") setStatus("idle");
  };

  const patchVless = (changes: Partial<VlessConfig>) => {
    setDraft((d) => d && { ...d, vless: { ...(d.vless ?? emptyVlessConfig()), ...changes } });
    if (status === "error") setStatus("idle");
  };
  const optList = (
    items: readonly { value: string; label?: string }[],
    fallback: (value: string) => string = (value) => value,
  ) => items.map((o) => ({ value: o.value, label: o.label ?? fallback(o.value) }));

  const applyVlessUri = (raw: string) => {
    const trimmed = raw.trim();
    if (!trimmed) {
      setVlessPasteBad(false);
      return;
    }
    const parsed = parseVlessUri(trimmed);
    if (parsed && draft) {
      const prevDefaultName = `${draft.host}:${draft.port}`;
      const keepName = !!draft.name.trim() && draft.name.trim() !== prevDefaultName;
      const incoming = parsed.vless ?? emptyVlessConfig();
      const nonEmptyIncoming = Object.fromEntries(
        Object.entries(incoming).filter(([, val]) => val !== "" && val !== false && val !== undefined),
      ) as Partial<VlessConfig>;
      patch({
        host: parsed.host,
        port: parsed.port,
        username: parsed.username,
        password: "",
        name: keepName ? draft.name : parsed.name || draft.name,
        vless: normalizeVlessConfig({ ...(draft.vless ?? emptyVlessConfig()), ...nonEmptyIncoming }),
      });
      setVlessPaste("");
      setVlessPasteBad(false);
      toast.ok(t("editProxy.vlessPasted"));
    } else {
      setVlessPasteBad(true);
    }
  };

  /** Saves what was changed over the proxy as it is now, so a change made
   *  elsewhere meanwhile (a test filling in the country) survives. True when written. */
  const save = async (): Promise<boolean> => {
    if (!opened || !draft || busy.current) return false;
    if (!hostOk || !uuidOk || !realityOk || httpRemoved || !insecurePinOk || !extraOk || !vlessPasteOk || portBad || !linkOk) {
      setTried(true);
      return false;
    }
    if (!dirty) return true;
    const base = useProxy.getState().proxies.find((p) => p.id === id);
    if (!base) return false;
    busy.current = true;
    setStatus("saving");
    const merged = { ...base, ...Object.fromEntries(changed.map((k) => [k, draft[k]])) } as ProxyEntry;
    if (merged.kind === "vless") {
      if (vlessChanged || base.kind !== "vless") {
        merged.vless = { ...(base.vless ?? {}), ...normalizeVlessConfig(draft.vless) };
      }
      merged.password = "";
    } else {
      delete merged.vless;
    }
    // A pasted value often carries a stray space, and the proxy then fails
    // for no visible reason (WIG-03). The password stays as typed.
    const entry = { ...merged, host: merged.host.trim(), username: merged.username.trim(), country: merged.country.trim().toUpperCase() };
    let ok = !entryDirty || await saveProxy(entry);
    if (ok && linkChanged) {
      ok = await proxyRotationSet(id, link.trim() || null).then(() => true, () => false);
      void useRotation.getState().load();
    }
    busy.current = false;
    if (!ok) { setStatus("error"); return false; }
    toast.saved(t("editProxy.saved", { name: entry.name || `${entry.host}:${entry.port}` }));
    onClose();
    return true;
  };

  // Every exit the dialog cannot see (a page change, quitting) asks first.
  useUnsaved(open && dirty ? { id: "edit-proxy", label: name, save, discard: onClose } : null);

  // Cmd/Ctrl+S saves: an app command cannot run while a dialog has the
  // keyboard, so the dialog listens for it itself.
  const latest = useRef({ canSave, save });
  useLayoutEffect(() => { latest.current = { canSave, save }; });
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (!isMod(e) || e.altKey || e.shiftKey || e.key.toLowerCase() !== "s") return;
      // Never the browser's own Save page; with nothing to save, nothing happens.
      e.preventDefault();
      // The field that has the keyboard commits first; `latest` is the dialog as it draws after that.
      commitFocusedField();
      if (!e.repeat && latest.current.canSave) void latest.current.save();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open]);

  if (!draft) return null;
  const note = status === "error" ? (
    <span role="alert" className="text-error-text">{t("editProxy.saveFailed")}</span>
  ) : saving ? null
    : !hostOk ? t("editProxy.hostRequired")
    : uuidEmpty ? t("editProxy.uuidRequired")
    : !uuidFormatOk ? t("editProxy.uuidInvalid")
    : !realityOk ? t("editProxy.vlessRealityRequired")
    : httpRemoved ? t("editProxy.vlessHttpRemoved")
    : !insecurePinOk ? t("editProxy.vlessPinRequiredForInsecure")
    : !extraOk ? t("editProxy.vlessExtraInvalid")
    : !vlessPasteOk ? t("editProxy.vlessPasteBad")
    : portBad ? t("numField.invalidRange", { min: 1, max: 65535 })
    : !dirty ? t("editProxy.noChanges")
    : null;

  return (
    <DialogModal
      open={open}
      onOpenChange={(o) => { if (!o) onClose(); }}
      title={t("editProxy.title", { name })}
      dirty={dirty}
      initialFocusRef={nameRef}
      onConfirm={() => { commitFocusedField(); void latest.current.save(); }}
      confirmLabel={t("editProxy.save")}
      isLoading={saving}
      isDisabled={!canSave}
      footerNote={note}
    >
      <fieldset disabled={saving} className="m-0 min-w-0 border-0 p-0">
        <div className="flex flex-col gap-4 py-4">
          <Input
            ref={nameRef}
            label={t("proxyEditor.nameLabel")}
            inputSize="xsmall"
            wrapperClassName="gap-[6px]"
            placeholder={`${draft.host}:${draft.port}`}
            value={draft.name}
            onChange={(e) => patch({ name: e.target.value })}
          />
          <div className="grid grid-cols-2 gap-stack-md">
            <SelectField
              label={t("proxyEditor.typeLabel")}
              value={draft.kind}
              onChange={(kind) => patch(kind === "vless" ? { kind, vless: draft.vless ?? emptyVlessConfig() } : { kind })}
              options={[
                { value: "socks5" as const, label: "SOCKS5" },
                { value: "http" as const, label: "HTTP" },
                { value: "https" as const, label: "HTTPS" },
                { value: "vless" as const, label: "VLESS" },
              ]}
            />
            <Field label={t("proxyEditor.countryLabel")} value={draft.country} onChange={(country) => patch({ country })} />
          </div>
          {draft.kind === "vless" && (
            <Input
              label={t("editProxy.vlessPasteLabel")}
              inputSize="xsmall"
              wrapperClassName="gap-[6px]"
              className="mono"
              placeholder={t("editProxy.vlessPastePlaceholder")}
              value={vlessPaste}
              error={vlessPasteBad ? t("editProxy.vlessPasteBad") : undefined}
              onChange={(e) => { setVlessPaste(e.target.value); setVlessPasteBad(false); }}
              onPaste={(e) => {
                const pasted = e.clipboardData.getData("text");
                if (pasted.trim()) {
                  e.preventDefault();
                  setVlessPaste(pasted);
                  applyVlessUri(pasted);
                }
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && vlessPaste.trim()) {
                  e.preventDefault();
                  applyVlessUri(vlessPaste);
                }
              }}
              onBlur={() => { if (vlessPaste.trim()) applyVlessUri(vlessPaste); }}
            />
          )}
          <div className="grid grid-cols-[1fr_96px] gap-stack-md">
            <Input
              label={t("proxyEditor.hostLabel")}
              inputSize="xsmall"
              wrapperClassName="gap-[6px]"
              className="mono"
              required
              aria-invalid={!hostOk || undefined}
              value={draft.host}
              error={!hostOk && (blurred || tried) ? t("editProxy.hostRequired") : undefined}
              onChange={(e) => patch({ host: e.target.value })}
              onBlur={() => setBlurred(true)}
            />
            <NumField label={t("proxyEditor.portLabel")} value={draft.port} min={1} max={65535} onChange={(port) => patch({ port })} onInvalid={setPortBad} />
          </div>
          {draft.kind === "vless" ? (
            <>
              <Input
                label={t("proxyEditor.uuidLabel")}
                inputSize="xsmall"
                wrapperClassName="gap-[6px]"
                className="mono [&:has(button:focus)]:outline-hidden"
                secret
                required
                aria-invalid={!uuidOk || undefined}
                type={shownUuid ? "text" : "password"}
                value={draft.username}
                error={uuidEmpty && tried ? t("editProxy.uuidRequired") : !uuidFormatOk && tried ? t("editProxy.uuidInvalid") : undefined}
                onChange={(e) => patch({ username: e.target.value })}
                rightIcon={
                  <IconButton
                    size="3xsmall"
                    className="focus-ring-inset"
                    label={t("proxyPeek.showUuid")}
                    aria-pressed={shownUuid}
                    icon={shownUuid ? <EyeOffIcon className="size-3.5" /> : <EyeIcon className="size-3.5" />}
                    onClick={() => setShownUuid((v) => !v)}
                  />
                }
              />
              <div className="grid grid-cols-2 gap-stack-md">
                <SelectField
                  label={t("proxyEditor.vlessSecurity")}
                  value={vless.security || "none"}
                  onChange={(security) => patchVless({ security })}
                  options={optList(VLESS_SECURITIES, () => t("proxyPeek.none"))}
                />
                <SelectField
                  label={t("proxyEditor.vlessTransport")}
                  value={vless.network || "tcp"}
                  onChange={(network) => patchVless({ network })}
                  options={optList(VLESS_NETWORKS)}
                />
              </div>
              {vless.security !== "none" && (
                <div className="grid grid-cols-2 gap-stack-md">
                  <Field label={t("proxyEditor.vlessSni")} mono value={vless.sni ?? ""} onChange={(sni) => patchVless({ sni })} />
                  <SelectField
                    label={t("proxyEditor.vlessFingerprint")}
                    value={vless.fingerprint ?? ""}
                    onChange={(fingerprint) => patchVless({ fingerprint })}
                    options={optList(VLESS_FINGERPRINTS, (v) =>
                      v === "random" ? t("proxyEditor.optRandom")
                      : v === "randomized" ? t("proxyEditor.optRandomized")
                      : t("proxyEditor.optDefault"),
                    )}
                  />
                </div>
              )}
              {vless.security === "reality" && (
                <>
                  <div className="grid grid-cols-2 gap-stack-md">
                    <Field label={t("proxyEditor.vlessPublicKey")} mono value={vless.public_key ?? ""} onChange={(public_key) => patchVless({ public_key })} />
                    <Field label={t("proxyEditor.vlessShortId")} mono value={vless.short_id ?? ""} onChange={(short_id) => patchVless({ short_id })} />
                  </div>
                  <div className="grid grid-cols-2 gap-stack-md">
                    <Field label={t("proxyEditor.vlessSpiderX")} mono value={vless.spider_x ?? ""} onChange={(spider_x) => patchVless({ spider_x })} />
                    <Field label={t("proxyEditor.vlessPqv")} mono value={vless.pqv ?? ""} onChange={(pqv) => patchVless({ pqv })} />
                  </div>
                </>
              )}
              {vless.security === "tls" && (
                <>
                  <div className="grid grid-cols-2 items-center gap-stack-md">
                    <Field label={t("proxyEditor.vlessAlpn")} mono placeholder="h2,http/1.1" value={vless.alpn ?? ""} onChange={(alpn) => patchVless({ alpn })} />
                    <div className="pt-4">
                      <Switch
                        label={t("proxyEditor.vlessAllowInsecure")}
                        checked={!!vless.allow_insecure}
                        onChange={(allow_insecure) => patchVless({ allow_insecure })}
                      />
                    </div>
                  </div>
                  <div className="grid grid-cols-2 gap-stack-md">
                    <Field
                      label={t("proxyEditor.vlessPinnedCert")}
                      mono
                      error={!insecurePinOk ? t("editProxy.vlessPinRequiredForInsecure") : undefined}
                      value={vless.pinned_peer_cert_sha256 ?? ""}
                      onChange={(pinned_peer_cert_sha256) => patchVless({ pinned_peer_cert_sha256 })}
                    />
                    <Field
                      label={t("proxyEditor.vlessVerifyCertName")}
                      mono
                      value={vless.verify_peer_cert_by_name ?? ""}
                      onChange={(verify_peer_cert_by_name) => patchVless({ verify_peer_cert_by_name })}
                    />
                  </div>
                </>
              )}
              {httpRemoved && (
                <p className="m-0 text-secondary text-error-text">{t("editProxy.vlessHttpRemoved")}</p>
              )}
              {vless.network === "tcp" && (
                <div className="grid grid-cols-2 gap-stack-md">
                  <SelectField
                    label={t("proxyEditor.vlessFlow")}
                    value={vless.flow ?? ""}
                    onChange={(flow) => patchVless({ flow })}
                    options={optList(VLESS_FLOWS, () => t("proxyPeek.none"))}
                  />
                  <Field label={t("proxyEditor.vlessHeaderType")} mono placeholder="none" value={vless.header_type ?? ""} onChange={(header_type) => patchVless({ header_type })} />
                </div>
              )}
              {(vless.network === "ws" || vless.network === "httpupgrade" || vless.network === "xhttp" || vless.network === "http" || (vless.network === "tcp" && vless.header_type === "http")) && (
                <div className="grid grid-cols-2 gap-stack-md">
                  <Field label={t("proxyEditor.vlessHost")} mono value={vless.host ?? ""} onChange={(host) => patchVless({ host })} />
                  <Field label={t("proxyEditor.vlessPath")} mono placeholder="/" value={vless.path ?? ""} onChange={(path) => patchVless({ path })} />
                </div>
              )}
              {vless.network === "xhttp" && (
                <div className="grid grid-cols-2 gap-stack-md">
                  <Field label={t("proxyEditor.vlessMode")} mono placeholder="auto" value={vless.mode ?? ""} onChange={(mode) => patchVless({ mode })} />
                  <Field
                    label={t("proxyEditor.vlessExtra")}
                    mono
                    error={!extraOk ? t("editProxy.vlessExtraInvalid") : undefined}
                    placeholder='{"xhttpSettings":{}}'
                    value={vless.extra ?? ""}
                    onChange={(extra) => patchVless({ extra })}
                  />
                </div>
              )}
              {vless.network === "grpc" && (
                <div className="grid grid-cols-2 gap-stack-md">
                  <Field label={t("proxyEditor.vlessServiceName")} mono value={vless.service_name ?? ""} onChange={(service_name) => patchVless({ service_name })} />
                  <Field label={t("proxyEditor.vlessAuthority")} mono value={vless.authority ?? ""} onChange={(authority) => patchVless({ authority })} />
                  <Field label={t("proxyEditor.vlessMode")} mono placeholder="gun" value={vless.mode ?? ""} onChange={(mode) => patchVless({ mode })} />
                </div>
              )}
              {vless.network === "kcp" && (
                <div className="grid grid-cols-2 gap-stack-md">
                  <Field label={t("proxyEditor.vlessHeaderType")} mono placeholder="none" value={vless.header_type ?? ""} onChange={(header_type) => patchVless({ header_type })} />
                  <Field label={t("proxyEditor.vlessSeed")} mono value={vless.seed ?? ""} onChange={(seed) => patchVless({ seed })} />
                </div>
              )}
              <Field label={t("proxyEditor.vlessEncryption")} mono placeholder="none" value={vless.encryption ?? "none"} onChange={(encryption) => patchVless({ encryption })} />
            </>
          ) : (
            <div className="grid grid-cols-2 gap-stack-md">
              <Field label={t("proxyEditor.usernameLabel")} value={draft.username} onChange={(username) => patch({ username })} />
              {/* The eye sits inside the field, so the field keeps the column's
                  trailing edge (LAYOUT-15). One name, "Show password"; whether it
                  is shown is `aria-pressed` (PC-073). One ring, never cut off
                  (Pair 18 review, I2): while the eye has focus the field's own
                  ring stands down, and the eye draws the 2 px ring inside its box,
                  within the field's frame. */}
              <Input
                label={t("proxyEditor.passwordLabel")}
                inputSize="xsmall"
                wrapperClassName="gap-[6px]"
                className="[&:has(button:focus)]:outline-hidden"
                secret
                type={shownPassword ? "text" : "password"}
                value={draft.password}
                onChange={(e) => patch({ password: e.target.value })}
                rightIcon={
                  <IconButton
                    size="3xsmall"
                    className="focus-ring-inset"
                    label={t("proxyPeek.showPassword")}
                    aria-pressed={shownPassword}
                    icon={shownPassword ? <EyeOffIcon className="size-3.5" /> : <EyeIcon className="size-3.5" />}
                    onClick={() => setShownPassword((v) => !v)}
                  />
                }
              />
            </div>
          )}
          <Field label={t("proxyPeek.notes")} value={draft.notes} onChange={(notes) => patch({ notes })} />
          {/* #162: kept on this computer only, like a password; never sent to a team. */}
          <Field
            label={t("editProxy.changeIpLink")}
            value={link}
            mono
            secret
            placeholder="https://"
            error={!linkOk ? t("editProxy.changeIpLinkBad") : undefined}
            onChange={(v) => { setLink(v); if (status === "error") setStatus("idle"); }}
          />
          <p className="m-0 -mt-2 text-secondary text-text-soft-400">{t("editProxy.changeIpLinkHelp")}</p>
        </div>
      </fieldset>
    </DialogModal>
  );
}
