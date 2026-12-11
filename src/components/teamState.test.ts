import { describe, expect, it } from "vitest";
import type { Agent, ChatItem } from "./agentChat";
import { answerAfter, boardHowTo, lastAnswer, mayStart, memberReply, mentionTarget, mentions, takeIds, TEAM_MAX_ASKS, teamBrief, teamRole, validateGroup, type Group } from "./teamState";
import locales from "../locales/agents";

const agent = (id: string, name: string, pick = "kind:claude"): Agent =>
  ({ id, name, color: "", instructions: "", cwd: "", pick, mode: "default", model: "", memoryOn: false, memories: [], routines: [], created: 0 });
const agents = [agent("lead", "Lead"), agent("coder", "Coder"), agent("coder2", "Coder 2"), agent("rev", "Reviewer", "kind:codex"), agent("x", "Cx", "id:acc")];
const kindOf = (a: Agent) => (a.pick.startsWith("kind:") ? a.pick.slice(5) : a.pick === "id:acc" ? "claude" : undefined);
const group = (over: Partial<Group> = {}): Group => ({
  id: "g", name: "Team", orchestratorId: "lead", maxRounds: 4, allow: [], cwd: "/p",
  members: [{ agentId: "coder", role: "dev", edits: true }, { agentId: "rev", role: "review", edits: false }],
  ...over,
});

describe("validateGroup", () => {
  it("accepts a valid group", () => expect(validateGroup(group(), agents, kindOf)).toBeNull());
  it("accepts an id: pick that resolves to claude as lead", () => expect(validateGroup(group({ orchestratorId: "x" }), agents, kindOf)).toBeNull());
  it("rejects two editors", () => {
    const g = group({ members: [{ agentId: "coder", role: "", edits: true }, { agentId: "coder2", role: "", edits: true }] });
    expect(validateGroup(g, agents, kindOf)).toBe("agents.teamOneEditor");
  });
  it("rejects a codex orchestrator", () => expect(validateGroup(group({ orchestratorId: "rev", members: [{ agentId: "coder", role: "", edits: true }] }), agents, kindOf)).toBe("agents.teamClaudeLead"));
  it("rejects an orchestrator that is also a member", () => {
    expect(validateGroup(group({ members: [{ agentId: "lead", role: "", edits: false }] }), agents, kindOf)).toBe("agents.teamLeadNotMember");
  });
  it("rejects a missing agent", () => {
    expect(validateGroup(group({ members: [{ agentId: "gone", role: "", edits: false }] }), agents, kindOf)).toBe("agents.teamMissing");
    expect(validateGroup(group({ orchestratorId: "gone" }), agents, kindOf)).toBe("agents.teamMissing");
  });
  it("rejects two agents with the same name, ignoring case and spaces", () => {
    const dup = [...agents, agent("c3", " coder ")];
    const g = group({ members: [{ agentId: "coder", role: "", edits: true }, { agentId: "c3", role: "", edits: false }] });
    expect(validateGroup(g, dup, kindOf)).toBe("agents.teamDuplicateName");
  });
  it("rejects a refused allow pattern", () => expect(validateGroup(group({ allow: ["Bash(rm:*)"] }), agents, kindOf)).toBe("agents.teamBadAllow"));
  it("accepts a safe allow pattern", () => expect(validateGroup(group({ allow: ["Bash(git status:*)"] }), agents, kindOf)).toBeNull());
});

describe("teamRole", () => {
  it("tells the roles apart", () => {
    const g = group();
    expect(teamRole(g, "lead")).toBe("orchestrator");
    expect(teamRole(g, "coder")).toBe("editor");
    expect(teamRole(g, "rev")).toBe("reader");
    expect(teamRole(g, "nobody")).toBeNull();
  });
});

describe("mentionTarget", () => {
  const g = group({ members: [{ agentId: "coder", role: "", edits: true }, { agentId: "coder2", role: "", edits: false }] });
  it("finds a leading mention", () => expect(mentionTarget("@Coder fix it", g, agents)).toBe("coder"));
  it("prefers the longest name", () => expect(mentionTarget("@Coder 2 look", g, agents)).toBe("coder2"));
  it("needs the mention first", () => expect(mentionTarget("hi @Coder", g, agents)).toBeNull());
  it("ignores a name that is only a prefix", () => expect(mentionTarget("@Coders hi", g, agents)).toBeNull());
  it("ignores agents outside the group", () => expect(mentionTarget("@Cx hi", g, agents)).toBeNull());
});

describe("mentions", () => {
  const names = { Coder: "coder", "Coder 2": "coder2" };
  it("splits text into plain parts and chips", () => {
    expect(mentions("@Coder 2 and @Coder, go", names)).toEqual([
      { text: "@Coder 2", agentId: "coder2" }, { text: " and " }, { text: "@Coder", agentId: "coder" }, { text: ", go" },
    ]);
  });
  it("leaves unknown mentions plain", () => expect(mentions("@Nobody hi", names)).toEqual([{ text: "@Nobody hi" }]));
  it("returns nothing for empty text", () => expect(mentions("", names)).toEqual([]));
});

describe("mayStart", () => {
  const g = group({ members: [{ agentId: "coder", role: "", edits: true }, { agentId: "rev", role: "", edits: false }, { agentId: "rev2", role: "", edits: false }] });
  it("blocks a reader while the editor runs", () => expect(mayStart(g, "rev", new Set(["coder"]))).toBe(false));
  it("lets readers run together", () => expect(mayStart(g, "rev", new Set(["rev2"]))).toBe(true));
  it("blocks the editor while a reader runs", () => expect(mayStart(g, "coder", new Set(["rev"]))).toBe(false));
  it("lets the editor run alone", () => expect(mayStart(g, "coder", new Set())).toBe(true));
  it("lets the orchestrator run beside members", () => expect(mayStart(g, "lead", new Set(["coder"]))).toBe(true));
  it("refuses a member that already runs", () => {
    expect(mayStart(g, "coder", new Set(["coder"]))).toBe(false);
    expect(mayStart(g, "rev", new Set(["rev"]))).toBe(false);
  });
  it("refuses a non-member", () => expect(mayStart(g, "nobody", new Set())).toBe(false));
});

describe("lastAnswer", () => {
  const items: ChatItem[] = [
    { role: "agent", agentId: "coder", text: "old" },
    { role: "handoff", from: "lead", to: "coder", task: "do it" },
    { role: "tool", name: "Read" },
    { role: "agent", agentId: "coder", text: "first" },
    { role: "agent", agentId: "rev", text: "other" },
    { role: "agent", agentId: "coder", text: "done" },
  ];
  it("returns the agent's last answer after the index", () => expect(lastAnswer(items, "coder", 1)).toBe("done"));
  it("ignores answers up to the index", () => expect(lastAnswer(items.slice(0, 3), "coder", 1)).toBe(""));
  it("ignores other agents", () => expect(lastAnswer(items.slice(0, 5), "rev", 4)).toBe(""));
  it("returns empty when nothing came", () => expect(lastAnswer([], "coder", -1)).toBe(""));
});

describe("answerAfter", () => {
  const old: ChatItem = { role: "agent", agentId: "coder", text: "old" };
  const mark: ChatItem = { role: "handoff", from: "lead", to: "coder", task: "do it" };
  it("reads only after the mark", () => expect(answerAfter([old, mark, { role: "tool", name: "Read" }], "coder", mark)).toBe(""));
  it("finds the answer after the mark", () => expect(answerAfter([old, mark, { role: "agent", agentId: "coder", text: "new" }], "coder", mark)).toBe("new"));
  it("finds the mark by identity, not by an equal item", () =>
    expect(answerAfter([{ ...mark }, old, mark], "coder", mark)).toBe(""));
  it("reads everything when the mark was trimmed off the front", () =>
    expect(answerAfter([{ role: "agent", agentId: "coder", text: "new" }], "coder", mark)).toBe("new"));
  it("reads everything when there was no mark", () => expect(answerAfter([old], "coder", undefined)).toBe("old"));
});

describe("memberReply", () => {
  it("passes the answer on", () => expect(memberReply("Coder", { answer: "done", stopped: false })).toBe("done"));
  it("says the member stopped", () => expect(memberReply("Coder", { answer: "half", stopped: true })).toBe("Coder stopped."));
  it("passes the error on", () => expect(memberReply("Coder", { answer: "", error: "boom", stopped: false })).toBe("boom"));
  it("never replies empty", () => {
    expect(memberReply("Coder", { answer: "", stopped: false })).toBe("Coder gave no answer.");
    expect(memberReply("Coder", { answer: "  \n", stopped: false })).toBe("Coder gave no answer.");
  });
});

describe("board in team turns", () => {
  it("doesn't tell a team turn to take cards", () => {
    expect(boardHowTo(false)).toContain("board_take_card");
    expect(boardHowTo(false)).toContain("<take");
    expect(boardHowTo(true)).not.toContain("board_take_card");
    expect(boardHowTo(true)).not.toContain("<take");
    expect(boardHowTo(true)).toContain("board_add_card");
  });
  it("ignores <take> tags in a team turn", () => {
    const reply = 'Done. <take card="c1"/> and <take card="c2"></take>';
    expect(takeIds(reply, false)).toEqual(["c1", "c2"]);
    expect(takeIds(reply, true)).toEqual([]);
  });
});

describe("teamBrief", () => {
  it("states the shared ask limit", () => {
    const brief = teamBrief(group(), agents);
    expect(brief).toContain(`${TEAM_MAX_ASKS} in total`);
    expect(brief).toContain("Coder (dev, model default, edits files: yes)");
  });
});

describe("team locale strings", () => {
  it("has the not-in-group error in English and Polish", () => {
    expect(locales.en.teamNotInGroup).toContain("{name}");
    expect(locales.pl.teamNotInGroup).toContain("{name}");
  });
});
