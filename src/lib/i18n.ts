import { createContext, useContext } from "react";

export type Lang = "en" | "zh";

/** Resolves the preference ("system" follows the OS language). */
export function resolveLang(pref: string | undefined): Lang {
  if (pref === "zh-CN") return "zh";
  if (pref === "en") return "en";
  return navigator.language?.toLowerCase().startsWith("zh") ? "zh" : "en";
}

export const LangContext = createContext<Lang>("en");

/** Two-language strings live next to where they're used: `t("Refresh", "刷新")`. */
export type T = (en: string, zh: string) => string;

export function useT(): T {
  const lang = useContext(LangContext);
  return (en, zh) => (lang === "zh" ? zh : en);
}

export function useLang(): Lang {
  return useContext(LangContext);
}
