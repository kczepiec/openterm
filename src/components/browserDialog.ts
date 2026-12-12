// Pure rules of a page's dialogs (alert, confirm, prompt) as the user answers them (browser_dialog.rs).
// No Tauri and no DOM. What the user types into a prompt is never here: it stays in the card.
import { escapeHidden } from "./approvalState";

/** A dialog a page waits at. `row` counts how many came in a row, this one among them. */
export type PageDialog = { chatId: string; dialog: number; kind: "alert" | "confirm" | "prompt"; host: string; text: string; cut: boolean; preset: string; row: number };
export type DialogEvent =
  | { type: "open"; dialog: PageDialog }
  | { type: "closed"; dialog: number }
  | { type: "gone"; chatId: string }
  /** The backend's list: it adds what no event told. `ended`: those that closed while it was loading. */
  | { type: "list"; list: PageDialog[]; ended: number[] };

/** The open dialogs, one per tab at most. A change that does nothing returns the same list. */
export function dialogs(state: PageDialog[], e: DialogEvent): PageDialog[] {
  const keep = (f: (d: PageDialog) => boolean) => (state.every(f) ? state : state.filter(f));
  switch (e.type) {
    case "open": return [...state.filter((d) => d.chatId !== e.dialog.chatId), e.dialog];
    case "closed": return keep((d) => d.dialog !== e.dialog);
    case "gone": return keep((d) => d.chatId !== e.chatId);
    case "list": {
      const add = e.list.filter((d) => !e.ended.includes(d.dialog) && !state.some((x) => x.chatId === d.chatId));
      return add.length ? [...state, ...add] : state;
    }
  }
}

/** From this many dialogs in a row the card offers to close the page. */
export const CLOSE_FROM = 3;
/** The longest answer to a prompt, as the backend takes it. */
export const ANSWER_MAX = 10_000;

/** What the page says, whole and with its lines; what cannot be seen shows as escapes. */
export const dialogText = (text: string): string =>
  // eslint-disable-next-line no-control-regex
  escapeHidden(text.replace(/\r\n?/g, "\n").replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/g, " "));

/** What a key asks for in the card; whether it may is `keysAnswer`. "nothing": ours, but a key held down
 *  answers nothing. "ime": it belongs to the text being composed. Null: a focused button does its own action. */
export function dialogKey(a: { key: string; shiftKey: boolean; repeat: boolean; composing: boolean; at: "box" | "field" | "button" }): "ok" | "cancel" | "nothing" | "ime" | null {
  if (a.key !== "Enter" && a.key !== "Escape") return null;
  if (a.composing) return "ime";
  if (a.repeat) return "nothing";
  if (a.key === "Escape") return "cancel";
  return a.at === "button" || a.shiftKey ? null : "ok";
}

/** A page chooses when its dialog appears, so a click already on its way (or the second of a double click)
 *  is no answer: the card must have been in view for half a second. */
export const mouseAnswer = (shownSince: number | null, now: number): boolean => shownSince !== null && now - shownSince >= 500;

/** The card goes with the first click of a double click on it, and the page lies under the hand then. So a
 *  press right after a dialog closed is not for the page, nor is a second click (`detail`) when the page got
 *  no first one (`pressedAt`, its last press) since. */
export const strayPress = (detail: number, closedAt: number | null, pressedAt: number | null, now: number): boolean =>
  closedAt !== null && (now - closedAt < 300 || (detail > 1 && (pressedAt ?? 0) < closedAt));
