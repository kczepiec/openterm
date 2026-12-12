import { describe, expect, it } from "vitest";
import { dialogKey, dialogText, dialogs, mouseAnswer, strayPress, type PageDialog } from "./browserDialog";

const d = (dialog: number, chatId = "c", text = "Sure?"): PageDialog => ({ chatId, dialog, kind: "confirm", host: "shop.example", text, cut: false, preset: "", row: 1 });

describe("the dialogs that wait", () => {
  it("a tab has one at most: the newest, and only its own end takes it away", () => {
    let s = dialogs([], { type: "open", dialog: d(1) });
    s = dialogs(s, { type: "open", dialog: d(2, "other") });
    s = dialogs(s, { type: "open", dialog: d(3) });
    expect(s.map((x) => x.dialog)).toEqual([2, 3]);
    expect(dialogs(s, { type: "closed", dialog: 1 })).toBe(s);
    expect(dialogs(s, { type: "closed", dialog: 3 }).map((x) => x.dialog)).toEqual([2]);
    expect(dialogs(s, { type: "gone", chatId: "other" }).map((x) => x.dialog)).toEqual([3]);
    expect(dialogs(s, { type: "gone", chatId: "nope" })).toBe(s);
  });
  it("the list after a reload adds what no event told, and nothing that ended meanwhile", () => {
    const s = dialogs([], { type: "open", dialog: d(5) });
    const next = dialogs(s, { type: "list", list: [d(4), d(6, "b"), d(7, "x")], ended: [7] });
    expect(next.map((x) => x.dialog)).toEqual([5, 6]);
  });
});

describe("the page's words", () => {
  it("keep their lines, and show what cannot be seen", () => {
    expect(dialogText("a\r\nb\tc\u0007‮d​")).toBe("a\nb\tc \\u202ed\\u200b");
    expect(dialogText("x".repeat(5000)).length).toBe(5000);
  });
});

describe("keys in the card", () => {
  const key = (k: string, at: "box" | "field" | "button" = "box", more = {}) => dialogKey({ key: k, shiftKey: false, repeat: false, composing: false, at, ...more });
  it("Enter is OK and Escape is Cancel; a focused button does its own action", () => {
    expect([key("Enter"), key("Enter", "field"), key("Enter", "button"), key("Escape"), key("Escape", "field"), key("a")]).toEqual(["ok", "ok", null, "cancel", "cancel", null]);
  });
  it("a key held down, or one that ends a composition, answers nothing", () => {
    expect([key("Enter", "box", { repeat: true }), key("Enter", "button", { repeat: true }), key("Enter", "field", { composing: true }), key("Escape", "field", { composing: true })]).toEqual(["nothing", "nothing", "ime", "ime"]);
  });
});

it("a click counts only when the card was there before the hand moved", () => {
  expect([mouseAnswer(null, 9000), mouseAnswer(1000, 1400), mouseAnswer(1000, 1500)]).toEqual([false, false, true]);
});

it("the rest of a double click on the card is no press in the page", () => {
  // closed at 1000: what comes right after it, and a later second or third click with no first one in the page
  expect([strayPress(1, 1000, null, 1299), strayPress(2, 1000, 400, 1450), strayPress(3, 1000, null, 1900)]).toEqual([true, true, true]);
  // a first click after a rest, the second one of it, and a page that had no dialog
  expect([strayPress(1, 1000, 400, 1300), strayPress(2, 1000, 1300, 1500), strayPress(2, null, null, 1500)]).toEqual([false, false, false]);
});
