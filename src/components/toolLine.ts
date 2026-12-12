/** A tool's name as people read it: "mcp__openterm_board__team_ask" is "team ask", another
 *  server's tool keeps the server in front ("github: create issue"); built-in names stay. */
export function toolLabel(name: string): string {
  const m = /^mcp__(.+?)__(.+)$/.exec(name);
  if (!m) return name;
  const tool = m[2].replace(/_+/g, " ").trim();
  return m[1] === "openterm_board" ? tool : `${m[1].replace(/_+/g, " ").trim()}: ${tool}`;
}

/** "Bash, Bash, Read" reads as "Bash ×2 · Read". */
export function toolLine(names: string[]): string {
  const runs: { name: string; n: number }[] = [];
  for (const n of names.map(toolLabel)) {
    const last = runs[runs.length - 1];
    if (last?.name === n) last.n++; else runs.push({ name: n, n: 1 });
  }
  return runs.map((r) => (r.n > 1 ? `${r.name} ×${r.n}` : r.name)).join(" · ");
}
