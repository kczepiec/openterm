// Jira sync for the board, one workspace at a time. Each workspace can link one Jira project (site, email
// and project key here; the API token in the secret store, never in the page). Only the workspace in
// front is synced: when it comes to the front and every minute after. Issues become cards in that
// workspace; a card moved on the board moves its issue to a status of the matching kind; a card sent with
// "Send to Jira" becomes an issue. Cards deleted on the board stay deleted: their keys are remembered.
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { addCard, onCardMove, patchCard, type Card, type Column } from "./agentChat";

export type JiraLink = { site: string; email: string; project: string; on: boolean; ignored?: string[] };
type Status = { busy?: boolean; at?: number; error?: string };

const KEY = "openterm.jira.v1";
const EVERY_MS = 60_000;

let links: Record<string, JiraLink> = (() => { try { return JSON.parse(localStorage.getItem(KEY) ?? "{}"); } catch { return {}; } })();
const status: Record<string, Status> = {};
const subs = new Set<() => void>();
const changed = () => subs.forEach((f) => f());
let cardsNow: () => Card[] = () => [];

export function jiraLink(ws: string): JiraLink | undefined { return links[ws]; }

export function saveJiraLink(ws: string, link: JiraLink | null) {
  if (link) links = { ...links, [ws]: link }; else { const { [ws]: _, ...rest } = links; links = rest; }
  localStorage.setItem(KEY, JSON.stringify(links));
  changed();
}

export const issueUrl = (link: JiraLink, key: string) => `${link.site.replace(/\/+$/, "").replace(/^(?!https?:\/\/)/, "https://")}/browse/${key}`;

const args = (ws: string, l: JiraLink) => ({ ws, site: l.site, email: l.email });

/** Jira's kind of status to a column; in-progress statuses named like review land in review. */
const REVIEWISH = /review|test|qa|verif|przegl/i;
function columnOf(category: string, status: string): Column {
  if (category === "done") return "done";
  if (category === "indeterminate") return REVIEWISH.test(status) ? "review" : "doing";
  return "todo";
}

type Issue = { key: string; summary: string; description: string; status: string; category: string; updated: string };

/** Pulls the workspace's project into its cards. */
export async function syncJira(ws: string) {
  const l = links[ws];
  if (!l?.on || status[ws]?.busy) return;
  status[ws] = { ...status[ws], busy: true };
  changed();
  try {
    const issues = await invoke<Issue[]>("jira_issues", { ...args(ws, l), project: l.project });
    const ignored = new Set(l.ignored ?? []);
    for (const i of issues) {
      const card = cardsNow().find((c) => c.jira?.key === i.key);
      const column = columnOf(i.category, i.status);
      if (!card) {
        if (ignored.has(i.key)) continue;
        addCard({ title: i.summary, body: i.description, column, ws, by: "jira", jira: { key: i.key, status: i.status, seen: i.updated } });
        continue;
      }
      if (card.jira?.seen === i.updated && card.jira.status === i.status) continue;
      const patch: Partial<Card> = { jira: { key: i.key, status: i.status, seen: i.updated } };
      if (card.jira?.seen !== i.updated) { patch.title = i.summary; patch.body = i.description; }
      // follow Jira's status only when it changed there, so a move on the board is not undone
      if (card.jira?.status !== i.status && card.column !== column) patch.column = column;
      patchCard(card.id, patch, true);
    }
    status[ws] = { at: Date.now() };
  } catch (e) {
    status[ws] = { at: status[ws]?.at, error: String(e) };
  }
  changed();
}

/** Creates an issue for a card that has none and links them. */
export async function sendToJira(card: Card, ws: string) {
  const l = links[ws];
  if (!l?.on || card.jira) return;
  const key = await invoke<string>("jira_create", { ...args(ws, l), project: l.project, summary: card.title, description: card.body });
  patchCard(card.id, { jira: { key, status: "", seen: "" }, ws }, true);
  // put it in the card's column; the next sync reads its real status
  if (card.column !== "todo") await pushMove({ ...card, jira: { key, status: "", seen: "" }, ws });
  void syncJira(ws);
}

/** A card left on the board: Jira does not need to know, but the sync must not bring it back. */
export function forgetJiraCard(card: Card) {
  const ws = card.ws;
  const l = ws ? links[ws] : undefined;
  if (!ws || !l || !card.jira) return;
  saveJiraLink(ws, { ...l, ignored: [...new Set([...(l.ignored ?? []), card.jira.key])].slice(-500) });
}

async function pushMove(card: Card) {
  const ws = card.ws;
  const l = ws ? links[ws] : undefined;
  if (!ws || !l?.on || !card.jira) return;
  try {
    const now = await invoke<string>("jira_move", { ...args(ws, l), key: card.jira.key, column: card.column });
    patchCard(card.id, { jira: { ...card.jira, status: now } }, true);
  } catch (e) {
    status[ws] = { ...status[ws], error: String(e) };
    changed();
  }
}

/** Starts the sync loop; `current` says which workspace is in front. Returns a stop function. */
export function startJiraSync(current: () => string, cards: () => Card[]) {
  cardsNow = cards;
  const off = onCardMove((c) => { void pushMove(c); });
  const id = setInterval(() => { void syncJira(current()); }, EVERY_MS);
  void syncJira(current());
  return () => { off(); clearInterval(id); };
}

export function useJira(ws: string) {
  const [, bump] = useState(0);
  useEffect(() => {
    const f = () => bump((n) => n + 1);
    subs.add(f);
    return () => { subs.delete(f); };
  }, []);
  return { link: links[ws], status: status[ws] ?? {} };
}
