import { useCallback, useEffect, useState } from "react";
import {
  editsSettled, isPlaceholder, isProtected, onFormSaved, peekForm, readsSettings, resolveId, selectVisible, useProfile,
  type ProfileForm,
} from "../../entities/profile";
import { inTeam, useSpace } from "../../entities/space";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { whenIdle } from "../../shared/lib/idle";

/// The form Peek reads for the parts of a profile its list row does not
/// carry (the fingerprint). Peek only shows it: nothing here writes. A
/// profile Peek has seen shows at once from the form cache, and the
/// backend's copy follows (PERF-14). A save made anywhere (the profile
/// form, a card's fix) reads it again, so Peek never keeps the old values.
/// A protected profile's is never read: it opens only with its password (#127).
export function usePeekForm(given: string | null) {
  const loadForm = useProfile((s) => s.loadForm);
  const epoch = useSpace((s) => s.state?.epoch);
  const id = useProfile((s) => {
    if (!given) return null;
    const profile = s.profiles.find((p) => p.id === given);
    return profile && (isProtected(profile) || !readsSettings(profile)) ? null : given;
  });
  // A reply from a profile or workspace we left must never replace this form.
  const [read, setRead] = useState<{ id: string; epoch: number | undefined; form: ProfileForm } | null>(null);
  const [failed, setFailed] = useState<{ id: string; epoch: number | undefined; error: string } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [saves, setSaves] = useState(0);

  useEffect(() => {
    if (!id || isPlaceholder(id)) return;
    return onFormSaved((form) => { if (form.id === id) setSaves((n) => n + 1); });
  }, [id]);

  // A teammate can change settings without changing any fields the list shows.
  useStoreChanged(() => {
    if (id && !isPlaceholder(id) && inTeam() && useSpace.getState().state?.epoch === epoch) {
      setAttempt((n) => n + 1);
    }
  }, ["profiles"]);

  // A row still being created, or coming back from the Trash, is read once
  // it has its real id; an edit the list still has on its way lands first.
  useEffect(() => {
    if (!id || isPlaceholder(id)) return;
    let alive = true;
    const current = () => alive && useSpace.getState().state?.epoch === epoch;
    async function readForm(requested: string) {
      try {
        const real = await resolveId(requested);
        if (!real || !current()) return;
        await editsSettled(real);
        if (!current()) return;
        const form = await loadForm(real);
        if (!current()) return;
        setRead({ id: requested, epoch, form });
        setFailed(null);
      } catch (e) {
        if (current()) setFailed({ id: requested, epoch, error: String(e) });
      }
    }
    void readForm(id);
    return () => { alive = false; };
  }, [id, epoch, loadForm, attempt, saves]);

  // The rows above and below are where the arrows go next: their forms load
  // while the browser is idle, so the next move shows no skeleton (PERF-14).
  useEffect(() => {
    if (!id || isPlaceholder(id)) return;
    return whenIdle(() => {
      const shown = selectVisible();
      const at = shown.indexById.get(id);
      if (at === undefined) return;
      useProfile.getState().prefetchForms([shown.ids[at - 1], shown.ids[at + 1]].filter((x): x is string => !!x));
    });
  }, [id]);

  /** Reads the form again after a failure. */
  const retry = useCallback(() => { setFailed(null); setAttempt((n) => n + 1); }, []);

  // The first render on another profile already has its cached form, so no
  // frame shows the fingerprint without one.
  const form = id && !isPlaceholder(id) ? (read?.id === id && read.epoch === epoch ? read.form : peekForm(id) ?? null) : null;
  const loadError = failed?.id === id && failed.epoch === epoch && !form ? failed.error : null;
  return { form, loadError, retry };
}
