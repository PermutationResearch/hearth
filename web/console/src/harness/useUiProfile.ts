import { useEffect, useRef, useState } from "react";
import { api, ApiError } from "../api";
import { BUNDLED_PROFILES, parseProfile, type UiProfile } from "./profile";

const key = (person: string) => `hearth.ui-profile.v1.${person}`;
function read(person: string): UiProfile {
  try { const saved = localStorage.getItem(key(person)); return saved ? parseProfile(JSON.parse(saved)) : BUNDLED_PROFILES[0]; }
  catch { return BUNDLED_PROFILES[0]; }
}
/** Local preference; the owning workspace is keyed by authenticated person. */
export function useUiProfile(person: string) {
  const [profile, setProfile] = useState(() => read(person));
  const [previous, setPrevious] = useState(profile);
  const [error, setError] = useState<string | null>(null);
  const [storage, setStorage] = useState<"loading" | "server" | "local" | "unavailable">("loading");
  const [saving, setSaving] = useState(false);
  const busy = useRef(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    let active = true;
    void Promise.all([
      api.get<{ profiles: { revision: string; profile: unknown }[] }>("/api/v1/ui-profiles"),
      api.get<{ profile_id: string; revision: string | null }>("/api/v1/me/ui-preferences"),
    ]).then(([saved, preference]) => {
      if (!active) return;
      const next = preference.revision
        ? saved.profiles.find(item => item.revision === preference.revision && (item.profile as UiProfile).id === preference.profile_id)?.profile
        : BUNDLED_PROFILES.find(item => item.id === preference.profile_id);
      if (next) setProfile(parseProfile(next));
      else if (preference.revision) throw new Error("Saved interface revision is unavailable.");
      setStorage("server");
    }).catch((cause: unknown) => {
      if (!active) return;
      if (cause instanceof ApiError && cause.status === 404) setStorage("local");
      else { setStorage("unavailable"); setError(cause instanceof Error ? cause.message : "Could not load saved appearance."); }
    });
    return () => { active = false; mounted.current = false; };
  }, [person]);
  async function apply(candidate: unknown) {
    if (busy.current) return;
    const next = parseProfile(candidate);
    busy.current = true;
    setSaving(true);
    setError(null);
    try { localStorage.setItem(key(person), JSON.stringify(next)); } catch { /* Still usable when local persistence is unavailable. */ }
    setPrevious(profile);
    setProfile(next);
    try {
      if (storage !== "local") {
        const bundled = BUNDLED_PROFILES.some(item => JSON.stringify(item) === JSON.stringify(next));
        const revision = bundled ? null : (await api.post<{ revision: string }>("/api/v1/ui-profiles", next)).revision;
        await api.put("/api/v1/me/ui-preferences", { profile_id: next.id, revision });
        if (mounted.current) setStorage("server");
      }
    } catch (cause) {
      if (mounted.current) setError(`Appearance changed locally but was not saved: ${cause instanceof Error ? cause.message : "request failed"}`);
    } finally {
      busy.current = false;
      if (mounted.current) setSaving(false);
    }
  }
  return { profile, apply, restore: () => apply(previous), error, storage, saving };
}
