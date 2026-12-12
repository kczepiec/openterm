import { useEffect, useRef, useState } from "react";
import { Check, FilePen, Globe, Pencil, Plug, ShieldAlert, ShieldCheck, ShieldQuestion, SquareTerminal, X } from "lucide-react";
import { useT } from "../i18n";
import { answerApproval, isHeld, type ApprovalItem } from "./agentChat";
import type { BrowserBox } from "./approvalState";
import { ASK_TOOL, browserBox, browserHeadline, browserLines, browserVerb, approvalKey, isBrowserTool, isRefused, parsePatterns, patternLabel, suggestList } from "./approvalState";
import { boxShown } from "./boxVisible";
import { QuestionBox } from "./QuestionBox";
import "./ApprovalBox.css";

const EDITS = ["Edit", "Write", "MultiEdit", "NotebookEdit"];
const LINES = 40;
const str = (v: unknown) => (typeof v === "string" ? v : v === undefined ? "" : JSON.stringify(v, null, 2));

/** Page-supplied text cut at whole lines (three), with a button for the rest when there is more. */
function Clamp({ className, children }: { className: string; children: string }) {
  const t = useT();
  const ref = useRef<HTMLSpanElement>(null);
  const [all, setAll] = useState(false);
  const [more, setMore] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el || all) return;
    const measure = () => setMore(el.scrollHeight > el.clientHeight + 1);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [children, all]);
  return (
    <>
      <span ref={ref} className={`${className} apv-clamp${all ? " all" : ""}`}>{children}</span>
      {(more || all) && <button type="button" className="apv-clamp-more" aria-expanded={all} onClick={() => setAll(!all)}>{t(all ? "browser.showLess" : "browser.showAll")}</button>}
    </>
  );
}

/** What the agent asks to run, in a few readable lines. */
function What({ item }: { item: ApprovalItem }) {
  const t = useT();
  const [all, setAll] = useState(false);
  const i = item.input;
  let text: string;
  if (item.tool === "Bash") text = str(i.command);
  else if (EDITS.includes(item.tool)) {
    const parts = [str(i.file_path ?? i.notebook_path)];
    if (i.old_string !== undefined) parts.push(`- ${str(i.old_string)}`, `+ ${str(i.new_string)}`);
    else if (i.content !== undefined) parts.push(str(i.content));
    else if (Array.isArray(i.edits)) parts.push(...i.edits.map((e: { old_string?: string; new_string?: string }) => `- ${e.old_string ?? ""}\n+ ${e.new_string ?? ""}`));
    text = parts.join("\n");
  } else if (isBrowserTool(item.tool)) {
    // the user's yes covers the whole input: every field is shown
    text = browserLines(i).join("\n");
  } else {
    const cmd = i.command ?? i.text;
    text = typeof cmd === "string" ? cmd : str(i);
  }
  const lines = text.split("\n");
  const long = lines.length > LINES;
  return (
    <>
      <pre className="apv-code">{long && !all ? lines.slice(0, LINES).join("\n") : text}</pre>
      {long && <button className="apv-more" onClick={() => setAll(!all)}>{all ? t("agents.apvLess") : t("agents.apvAll", { n: lines.length })}</button>}
    </>
  );
}

function title(item: ApprovalItem, t: ReturnType<typeof useT>, page: BrowserBox | null) {
  if (item.tool === "Bash") return { Icon: SquareTerminal, text: t("agents.apvRun") };
  if (EDITS.includes(item.tool)) return { Icon: FilePen, text: t("agents.apvEdit") };
  if (isBrowserTool(item.tool)) return { Icon: Globe, text: browserHeadline(t, item.tool, page ?? { verb: browserVerb(item.tool) }, item.input) };
  const [, server = "", tool = item.tool] = item.tool.split("__");
  return { Icon: Plug, text: t("agents.apvTool", { server, tool }) };
}

/** An agent's question in its thread: allow once, always allow a pattern, or deny with a reason.
 *  An AskUserQuestion gets the question card instead. */
export function ApprovalBox({ item, chatId }: { item: ApprovalItem; chatId: string }) {
  if (item.tool === ASK_TOOL) return <QuestionBox item={item} chatId={chatId} />;
  return <Approval item={item} chatId={chatId} />;
}

function Approval({ item, chatId }: { item: ApprovalItem; chatId: string }) {
  const t = useT();
  const box = useRef<HTMLDivElement>(null);
  const [mode, setMode] = useState<"ask" | "always" | "deny">("ask");
  const offered = suggestList(item.suggest);
  const [pattern, setPattern] = useState(offered.join(", "));
  const edited = parsePatterns(pattern);
  const editedOk = edited.length > 0 && !edited.some(isRefused);
  const [reason, setReason] = useState("");
  const open = item.state === "pending";
  const waitingSlot = open && isHeld(item.request);
  const page = isBrowserTool(item.tool) ? browserBox(item.tool, item.browser) : null;
  const head = title(item, t, page);

  // when the box became visible (null: it is not); the second before Enter allows counts from here
  const visibleSince = useRef<number | null>(null);
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    if (!open) return;
    const look = () => {
      const now = box.current ? boxShown(box.current) : false;
      if (now && visibleSince.current === null) visibleSince.current = Date.now();
      if (!now) visibleSince.current = null;
      setVisible(now);
    };
    look();
    const i = window.setInterval(look, 200);
    return () => window.clearInterval(i);
  }, [open]);
  // the box takes the focus when it becomes visible, never out of a field the user is typing in
  useEffect(() => {
    const busy = document.activeElement?.matches("input, textarea, [contenteditable=true]");
    if (open && visible && !busy) box.current?.focus({ preventScroll: true });
  }, [open, visible]);
  // leaving the reason or edit field: back to the box, with a fresh second
  const back = useRef(false);
  useEffect(() => {
    if (mode !== "ask") { back.current = true; return; }
    if (!back.current) return;
    back.current = false;
    if (visibleSince.current !== null) visibleSince.current = Date.now();
    box.current?.focus({ preventScroll: true });
  }, [mode]);

  if (!open) {
    const done = {
      allowed: [Check, t("agents.apvAllowed")],
      always: [ShieldCheck, t("agents.apvAlways", { pattern: (item.saved ?? suggestList(item.suggest)).map(patternLabel).join(", ") })],
      denied: [X, item.reason ? t("agents.apvDeniedWhy", { reason: item.reason }) : t("agents.apvDenied")],
      stopped: [X, t("agents.apvStopped")],
    }[item.state as "allowed" | "always" | "denied" | "stopped"];
    const [Icon, label] = done as [typeof Check, string];
    return (
      <div className={`apv-done ${item.state}`}>
        <Icon size={12} /><span className="apv-done-label">{label}</span>
        <code>{(page ? [head.text, page.target].filter(Boolean).join(" ") : str(item.input.command ?? item.input.file_path ?? item.tool)).split("\n")[0]}</code>
      </div>
    );
  }

  const allow = () => answerApproval(chatId, item.request, "allowed");
  const deny = () => answerApproval(chatId, item.request, "denied", { reason: reason.trim() || undefined });
  const always = (patterns: string[]) => answerApproval(chatId, item.request, "always", { patterns });
  const RiskIcon = item.risk === "high" ? ShieldAlert : ShieldQuestion;

  return (
    <div ref={box} className={`apv ${item.risk}`} tabIndex={-1} role="group" aria-label={head.text}
      onKeyDown={(e) => {
        if (mode !== "ask" || waitingSlot) return;
        // looked at now, not at the last poll: a box that was covered a moment ago starts a fresh second
        const shown = box.current ? boxShown(box.current) : false;
        if (shown && visibleSince.current === null) visibleSince.current = Date.now();
        if (!shown) visibleSince.current = null;
        const act = approvalKey({ key: e.key, shiftKey: e.shiftKey, repeat: e.repeat, onBox: e.target === e.currentTarget, risk: item.risk, visibleSince: visibleSince.current, now: Date.now() });
        if (act === "allow") { e.preventDefault(); allow(); }
        if (act === "deny") { e.preventDefault(); e.stopPropagation(); deny(); }
        // Enter on the box that does not allow (high risk, too soon) is still not typed into anything
        else if (e.key === "Enter" && !e.shiftKey && e.target === e.currentTarget) e.preventDefault();
      }}>
      <div className="apv-head">
        <head.Icon size={13} /><span>{head.text}</span>
        {/* what the page calls the element: its words, quoted, and never styled as ours */}
        {page?.target && <Clamp className="apv-target">{page.target}</Clamp>}
        <span className={`apv-risk ${item.risk}`}><RiskIcon size={11} />{t(`agents.apvRisk_${item.risk}`)}
          {item.reasons.length > 0 && ` · ${item.reasons.map((r) => t(`agents.apvWhy_${r.replace(/ /g, "_")}`)).join(", ")}`}</span>
      </div>
      {page && (page.host || page.url) && (
        <div className="apv-where apv-page">
          {page.host && <span className="apv-pagehost">{page.host}</span>}
          {page.url && <Clamp className="apv-pageurl">{page.url}</Clamp>}
        </div>
      )}
      <What item={item} />
      {(item.cwd || item.host) && (
        <div className="apv-where">
          {item.cwd && <span>{t("agents.apvIn", { path: item.cwd.replace(/^\/Users\/[^/]+/, "~") })}</span>}
          {item.host && <span className="apv-host">{t("agents.apvHost", { host: item.host })}</span>}
        </div>
      )}
      {waitingSlot ? <div className="apv-note">{t("agents.apvSlot")}</div>
        : mode === "always" ? (
          <div className="apv-row">
            <input className="apv-input mono" value={pattern} spellCheck={false} autoFocus onChange={(e) => setPattern(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter" && !e.repeat && editedOk) always(edited); if (e.key === "Escape") { e.stopPropagation(); setMode("ask"); } }} />
            <button className="btn sm ghost" onClick={() => setMode("ask")}>{t("agents.apvBack")}</button>
            <button className="btn sm primary" disabled={!editedOk} onClick={() => always(edited)}>{t("agents.apvSave")}</button>
          </div>
        ) : mode === "deny" ? (
          <div className="apv-row">
            <input className="apv-input" value={reason} placeholder={t("agents.apvReasonPh")} autoFocus onChange={(e) => setReason(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter" && !e.repeat) deny(); if (e.key === "Escape") { e.stopPropagation(); setMode("ask"); } }} />
            <button className="btn sm ghost" onClick={() => setMode("ask")}>{t("agents.apvBack")}</button>
            <button className="btn sm danger" onClick={deny}>{t("agents.apvDeny")}</button>
          </div>
        ) : (
          <div className="apv-row">
            <button className="btn sm ghost" onClick={() => setMode("deny")} title="Esc">{t("agents.apvDeny")}</button>
            {offered.length > 0 && <button className="btn sm ghost apv-edit" onClick={() => setMode("always")} title={t("agents.apvEditTip")} aria-label={t("agents.apvEditTip")}><Pencil size={12} /></button>}
            <span className="apv-acts">
            {offered.length > 0 && <>
              <button className="btn sm apv-always" onClick={() => always(offered)} title={t("agents.apvAlwaysTip", { patterns: offered.join(", ") })}>
                <ShieldCheck size={13} />{t("agents.apvAlwaysBtn")}
                {offered.map((p) => <code key={p}>{patternLabel(p)}</code>)}
              </button>
            </>}
            <button className="btn sm primary" onClick={allow} title={item.risk === "high" ? undefined : "Enter"}>{t("agents.apvOnce")}</button>
            </span>
          </div>
        )}
    </div>
  );
}
