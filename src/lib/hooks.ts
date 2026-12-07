import { useEffect, useState } from "react";
import { api, isTauri, type Catalog, type UiState } from "./api";
import { resolveLang } from "./i18n";

export function useNow(intervalMs: number) {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const id = setInterval(() => setNow(new Date()), intervalMs);
    return () => clearInterval(id);
  }, [intervalMs]);
  return now;
}

/** Live app state: initial fetch plus every `tokenbar://state` push. */
export function useAppState() {
  const [state, setState] = useState<UiState | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.getState().then(setState).catch((e) => setError(String(e)));
    const unlisten = api.onState(setState);
    return () => {
      unlisten.then((f) => f()).catch(() => {});
    };
  }, []);
  const lang = resolveLang(state?.prefs.language);
  useEffect(() => {
    if (state && isTauri()) api.setLocale(lang === "zh" ? "zh-CN" : "en").catch(() => {});
  }, [lang, state === null]); // eslint-disable-line react-hooks/exhaustive-deps
  return { state, setState, error, lang };
}

let catalogPromise: Promise<Catalog> | null = null;

export function useCatalog(): Catalog | null {
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  useEffect(() => {
    catalogPromise ??= api.getCatalog();
    catalogPromise.then(setCatalog).catch(() => {
      catalogPromise = null;
    });
  }, []);
  return catalog;
}

/** Account label shown to the user; privacy mode hides folder-derived names. */
export function accountLabel(account: string | null, index: number, privacy: boolean): string | null {
  if (!account) return null;
  return privacy ? `#${index + 1}` : account;
}
