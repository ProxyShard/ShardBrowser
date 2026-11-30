import { useEffect, useMemo, useRef, useState } from "react";
import { Combobox, Popover, type ComboboxOption } from "@proxyshard/shardx-ui-kit";
import { t as translate, useT } from "../../../shared/i18n";
import { spaceEpoch } from "../../../shared/api/invoke";
import { toast } from "../../../shared/model/toast";
import { TAG_NAME_MAX, tagsChanged, useTags, type TagToggle } from "../../../entities/tag";
import { teamRefusal, useRightsChange } from "../../../entities/space";
import { TagChip } from "../../../shared/ui/TagChip";

/// Gives and takes tags for one or many profiles (EMIL-08): type to filter, the
/// first match is highlighted, the arrows move it, Enter toggles the
/// highlighted tag; "Create “x”" is the last row, highlighted only when
/// nothing matches, and Cmd/Ctrl+Enter creates at once (6.2). A tag is
/// checked when every profile has it and mixed when some do; the whole row
/// is the target (FEEL-25). Each tag is the tinted chip a row shows (owner
/// feedback 5t: one look for a tag everywhere). It opens under `anchorRef`,
/// or at `anchorPoint` (a key, a cell) with `triggerRef` the control that
/// toggles it. Each pick applies at once and is quiet; closing it after a
/// confirmed net change says "Tags saved" once (manual save, Ruling 2).
export function TagPicker({ open, profileIds, anchorRef, anchorPoint, triggerRef, onClose }: {
  open: boolean;
  profileIds: string[];
  anchorRef?: React.RefObject<HTMLElement | null>;
  anchorPoint?: { x: number; y: number };
  triggerRef?: React.RefObject<HTMLElement | null>;
  onClose: () => void;
}) {
  const t = useT();
  // A team's tags are made with Create in the team.
  useRightsChange();
  const noCreate = !!teamRefusal("create");
  const tags = useTags((s) => s.tags);
  const byProfile = useTags((s) => s.byProfile);
  const create = useTags((s) => s.create);
  const toggle = useTags((s) => s.toggle);
  const [query, setQuery] = useState("");

  const opening = useRef<{ picks: TagToggle[]; refused: boolean } | null>(null);
  useEffect(() => {
    if (!open) return;
    const epoch = spaceEpoch();
    const session = { picks: [] as TagToggle[], refused: false };
    opening.current = session;
    return () => {
      opening.current = null;
      if (session.refused || session.picks.length === 0) return;
      // Normal dismissal can unmount the picker before the last write settles.
      void Promise.all(session.picks.map((pick) => pick.saved)).then((results) => {
        if (epoch === spaceEpoch() && results.every(Boolean) && tagsChanged(session.picks)) {
          toast.saved(translate("tagPicker.saved"));
        }
      });
    };
  }, [open]);

  const pick = (id: string) => {
    const receipt = toggle(profileIds, id);
    if (receipt) opening.current?.picks.push(receipt);
  };
  const count = (tagId: string) => profileIds.filter((pid) => byProfile[pid]?.includes(tagId)).length;
  const options = useMemo<ComboboxOption[]>(
    () => tags.map((tag) => ({ value: tag.id, label: tag.name, content: <TagChip tag={tag} /> })),
    [tags],
  );
  const all = tags.filter((tag) => profileIds.length > 0 && count(tag.id) === profileIds.length).map((tag) => tag.id);
  const some = tags.filter((tag) => { const n = count(tag.id); return n > 0 && n < profileIds.length; }).map((tag) => tag.id);

  return (
    <Popover
      open={open}
      onOpenChange={(o) => { if (!o) onClose(); }}
      anchorRef={anchorRef}
      anchorPoint={anchorPoint}
      triggerRef={triggerRef}
      align="start"
      aria-label={t("tagPicker.label")}
      className="w-[260px] p-0"
    >
      <Combobox
        multiple
        aria-label={t("tagPicker.find")}
        placeholder={noCreate ? t("tagPicker.findOnly") : t("tagPicker.find")}
        options={options}
        value={all}
        mixed={some}
        query={query}
        // The name a tag would get, cleaned as the store cleans it, so the
        // comparison with the existing names is the real one (PC-085).
        onQueryChange={(q) => setQuery(q.replace(/\s+/g, " ").slice(0, TAG_NAME_MAX))}
        // A mixed tag goes to every profile; a checked one comes off all.
        onChange={pick}
        onCreate={noCreate ? undefined : (name) => {
          const tag = create(name);
          if (tag && count(tag.id) < profileIds.length) pick(tag.id);
          if (!tag && opening.current) opening.current.refused = true;
          setQuery("");
        }}
        createLabel={(name) => t("tagPicker.create", { name })}
        emptyText={tags.length === 0 ? (noCreate ? t("tagPicker.emptyNoCreate") : t("tagPicker.empty")) : undefined}
      />
    </Popover>
  );
}
