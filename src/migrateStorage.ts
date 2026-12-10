// One-time copy of settings saved under the pre-rename "auri." localStorage prefix. Imported first
// in main.tsx so every module reads the migrated keys. (The native app also changed its bundle
// identifier, which starts a fresh WebView store; this covers the browser preview and any store
// that carried over.)
const OLD = "auri.";
const NEW = "openterm.";
for (const key of Object.keys(localStorage)) {
  if (!key.startsWith(OLD)) continue;
  const next = NEW + key.slice(OLD.length);
  if (localStorage.getItem(next) === null) localStorage.setItem(next, localStorage.getItem(key) ?? "");
  localStorage.removeItem(key);
}
export {};
