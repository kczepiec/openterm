// Tiny i18n: flat per-namespace dictionaries in src/locales/<ns>.ts, a global language with
// subscribers, and a `useT()` hook that re-renders components when the language changes.
//
//   // src/locales/vault.ts
//   export default {
//     en: { title: "Vault", items_one: "{count} secret", items_other: "{count} secrets" },
//     pl: { title: "Vault", items_one: "{count} sekret", items_few: "{count} sekrety", items_many: "{count} sekretów" },
//   };
//
//   const t = useT();          // inside components (re-renders on language change)
//   t("vault.title");          // → "Vault"
//   t("vault.items", { count: 3 })  // plural form picked with Intl.PluralRules
//   tr("vault.title");         // outside React (value at call time)
import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";

export type Lang = "en" | "pl";
export type LangSetting = Lang | "auto";
export const LANGS: { id: Lang; label: string }[] = [
  { id: "en", label: "English" },
  { id: "pl", label: "Polski" },
];

type Dict = Record<string, string>;
type Locale = Partial<Record<Lang, Dict>>;

const dicts: Record<Lang, Dict> = { en: {}, pl: {} };
for (const [path, mod] of Object.entries(import.meta.glob<{ default: Locale }>("./locales/*.ts", { eager: true }))) {
  const ns = path.slice(path.lastIndexOf("/") + 1, -3);
  for (const lang of Object.keys(dicts) as Lang[]) {
    for (const [k, v] of Object.entries(mod.default[lang] ?? {})) dicts[lang][`${ns}.${k}`] = v;
  }
}

const STORE_KEY = "openterm.lang";
const systemLang = (): Lang => (navigator.language?.toLowerCase().startsWith("pl") ? "pl" : "en");

function readSetting(): LangSetting {
  try {
    const v = JSON.parse(localStorage.getItem(STORE_KEY) ?? '"auto"');
    return v === "en" || v === "pl" ? v : "auto";
  } catch {
    return "auto";
  }
}

let setting: LangSetting = readSetting();
let lang: Lang = setting === "auto" ? systemLang() : setting;
const listeners = new Set<() => void>();

function apply() {
  document.documentElement.lang = lang;
  invoke("app_set_lang", { lang }).catch(() => {}); // backend messages follow the UI language
}
apply();

export const getLang = () => lang;
export const getLangSetting = () => setting;
/** BCP 47 tag for Intl / toLocaleString. */
export const locale = () => (lang === "pl" ? "pl-PL" : "en-US");

export function setLang(next: LangSetting) {
  setting = next;
  localStorage.setItem(STORE_KEY, JSON.stringify(next));
  const resolved = next === "auto" ? systemLang() : next;
  if (resolved === lang) return;
  lang = resolved;
  apply();
  listeners.forEach((l) => l());
}

const plurals: Partial<Record<Lang, Intl.PluralRules>> = {};

/** Translate `ns.key` in the current language; falls back to English, then to the key itself. */
export function tr(key: string, vars?: Record<string, string | number>): string {
  let k = key;
  if (vars && typeof vars.count === "number") {
    const rules = (plurals[lang] ??= new Intl.PluralRules(locale()));
    const form = `${key}_${rules.select(vars.count)}`;
    if (dicts[lang][form] ?? dicts.en[form]) k = form;
    else if (dicts[lang][`${key}_other`] ?? dicts.en[`${key}_other`]) k = `${key}_other`;
  }
  let s = dicts[lang][k] ?? dicts.en[k];
  if (s === undefined) {
    if (import.meta.env.DEV) console.warn(`[i18n] missing key: ${k}`);
    return key;
  }
  if (vars) s = s.replace(/\{(\w+)\}/g, (m, name) => (name in vars ? String(vars[name]) : m));
  return s;
}

export type TFn = typeof tr;

const subscribe = (cb: () => void) => {
  listeners.add(cb);
  return () => listeners.delete(cb);
};

/** Current language; components using it re-render when it changes. */
export function useLang(): Lang {
  return useSyncExternalStore(subscribe, getLang);
}

/** Translation function bound to the current language (re-renders on change). */
export function useT(): TFn {
  useLang();
  return tr;
}
