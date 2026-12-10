import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";

let granted: boolean | null = null;

/** Native OS notification; asks for permission once. Silently does nothing when denied. */
export async function notify(title: string, body: string) {
  try {
    if (granted === null) granted = (await isPermissionGranted()) || (await requestPermission()) === "granted";
    if (granted) sendNotification({ title, body });
  } catch {
    /* not available (browser preview) */
  }
}
