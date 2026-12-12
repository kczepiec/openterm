import { useEffect, useState } from "react";
import { Bot, User } from "lucide-react";
import { useT } from "../i18n";
import { loadBrowserTabs, setViewingChat, useAgents, useBrowserUi } from "./agentChat";
import { tabLabel } from "./browserHandoff";
import { BrowserPane } from "./BrowserPane";
import "./AgentsView.css";
import "./BrowserPane.css";

/** The full-size browser. "Your browser" is the user's own tab (it starts only when this view opens);
 *  the agents' open tabs are listed beside it and each can be watched, and taken over, in the same place.
 *  `focus` is an agent's chat to show first. */
export default function BrowserView({ focus }: { focus?: string | null }) {
  const t = useT();
  const { chats, agents } = useAgents();
  const ui = useBrowserUi();
  const [sel, setSel] = useState<string>(focus ?? "user");
  useEffect(() => { loadBrowserTabs(); }, []);
  useEffect(() => { if (focus) setSel(focus); }, [focus]);
  // an agent's tab is shown as asked, listed or not (a handoff needs no tab). One that went away shows the
  // pane's own gone state: never the user's browser, which would start it.
  const shown = sel;
  // a chat that was deleted has no browser any more
  const deleted = shown !== "user" && !chats.some((c) => c.id === shown);
  // a chat shown here gets no mark
  useEffect(() => { setViewingChat(shown === "user" ? null : shown); return () => setViewingChat(null); }, [shown]);

  return (
    <div className="view ag-view chat bv">
      <div className="view-head">
        <div><h1>{t("browser.title")}</h1><p>{t("browser.subtitle")}</p></div>
      </div>
      <div className="ac bv-body">
        <aside className="ac-list">
          <ul>
            <li className={shown === "user" ? "on" : ""}>
              <button className="ac-item" onClick={() => setSel("user")} aria-current={shown === "user"}>
                <span className="ac-item-title"><User size={13} />{t("browser.mine")}</span>
                <span className="ac-item-sub"><span>{t("browser.mineHint")}</span></span>
              </button>
            </li>
          </ul>
          <div className="tm-section-head bv-head"><span>{t("browser.agentTabs")}</span></div>
          {ui.tabs.length === 0 ? <p className="tm-section-empty">{t("browser.noAgentTabs")}</p> : (
            <ul>
              {ui.tabs.map((x) => {
                const chat = chats.find((c) => c.id === x.chatId);
                const label = tabLabel(chat?.title || agents.find((a) => a.id === chat?.agentId)?.name || t("browser.chatFallback"), x.url);
                return (
                  <li key={x.chatId} className={shown === x.chatId ? "on" : ""}>
                    <button className="ac-item" onClick={() => setSel(x.chatId)} aria-current={shown === x.chatId}>
                      <span className="ac-item-title"><Bot size={13} />{label.name}</span>
                      <span className="ac-item-sub"><span>{label.host || t("browser.blank")}</span><span>{t(x.control === "user" ? "browser.you" : "browser.agent")}</span></span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </aside>
        <section className="ac-main bv-main">
          {shown === "user" ? <BrowserPane chatId="user" userOnly />
            : deleted ? <div className="bp"><div className="bp-stage"><div className="bp-empty"><p>{t("browser.gone")}</p></div></div></div>
            : <BrowserPane chatId={shown} />}
        </section>
      </div>
    </div>
  );
}
