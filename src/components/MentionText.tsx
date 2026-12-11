import { Fragment } from "react";
import { splitFences, TextBlock } from "./AiPanel";
import { mentions } from "./teamState";

/** An @mention drawn as a chip in the agent's colour. */
export function MentionChip({ text, color }: { text: string; color: string }) {
  return <span className="tm-chip" style={{ ["--tm-c" as string]: color }}>{text}</span>;
}

/** Message text whose @mentions of team agents show as colour chips. `names` maps a name to its agent id.
 *  Paragraphs without a mention keep the usual formatting. */
export function MentionText({ text, names, colorOf }: { text: string; names: Record<string, string>; colorOf: (agentId: string) => string }) {
  return <>{splitFences(text).map((s, i) => s.kind === "code"
    ? <pre key={i} className="ac-code"><code>{s.code}</code></pre>
    : <Fragment key={i}>{s.text.split(/\n{2,}/).map((para, j) => {
        const parts = mentions(para, names);
        if (!parts.some((p) => p.agentId)) return <TextBlock key={j} text={para} />;
        return <p key={j} className="tm-para">{parts.map((p, k) => p.agentId
          ? <MentionChip key={k} text={p.text} color={colorOf(p.agentId)} />
          : <Fragment key={k}>{p.text}</Fragment>)}</p>;
      })}</Fragment>)}</>;
}
