export interface SshConn {
  id: string;
  name: string;
  host: string;
  user?: string;
  port?: number;
  identity?: string;
  group?: string;
  favorite?: boolean;
  /** extra ssh args, e.g. "-L 8080:localhost:80" */
  extra?: string;
}

const q = (s: string) => (/^[\w@%+=:,./~-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);

/** Shell command that opens the connection. */
export function sshCommand(c: SshConn): string {
  const parts = ["ssh"];
  if (c.port && c.port !== 22) parts.push("-p", String(c.port));
  if (c.identity) parts.push("-i", q(c.identity));
  if (c.extra) parts.push(c.extra);
  parts.push(q(c.user ? `${c.user}@${c.host}` : c.host));
  return parts.join(" ");
}

export const sshAddress = (c: SshConn) =>
  `${c.user ? c.user + "@" : ""}${c.host}${c.port && c.port !== 22 ? ":" + c.port : ""}`;

/** Parses "user@host:port" / "host" typed into quick connect. */
export function parseQuick(input: string): SshConn | null {
  const s = input.trim().replace(/^ssh\s+/, "");
  const m = s.match(/^(?:([^@\s]+)@)?([^:\s@]+)(?::(\d+))?$/);
  if (!m) return null;
  return { id: crypto.randomUUID(), name: m[2], user: m[1], host: m[2], port: m[3] ? Number(m[3]) : undefined };
}
