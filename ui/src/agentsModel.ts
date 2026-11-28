// Multi-agent view: how sessions that are sub-agents of each other are listed and compared.
import type { Family, FamilyMember, Session } from "./api";

export type Row = { session: Session; depth: number };

/**
 * Sessions in tree order for the session list: each agent right under its parent, indented.
 * Roots keep the order given (newest first); children are oldest first, so a team reads in the
 * order its agents were started. A session whose parent is not in the list is a root, and a
 * loop in bad data cannot hang this.
 */
export function nestSessions(list: Session[]): Row[] {
  const ids = new Set(list.map((s) => s.id));
  const kids = new Map<string, Session[]>();
  const roots: Session[] = [];
  for (const s of list) {
    if (s.parent_id && ids.has(s.parent_id) && s.parent_id !== s.id) {
      kids.set(s.parent_id, [...(kids.get(s.parent_id) ?? []), s]);
    } else {
      roots.push(s);
    }
  }
  const out: Row[] = [];
  const seen = new Set<string>();
  const walk = (s: Session, depth: number) => {
    if (seen.has(s.id)) return;
    seen.add(s.id);
    out.push({ session: s, depth });
    [...(kids.get(s.id) ?? [])].sort((a, b) => a.created_at - b.created_at).forEach((k) => walk(k, depth + 1));
  };
  roots.forEach((r) => walk(r, 0));
  // Sessions only reachable through a loop still get listed.
  list.forEach((s) => walk(s, 0));
  return out;
}

/** What an agent is called in the tree: its label, else its session name. */
export const agentName = (m: Pick<FamilyMember, "id" | "name" | "agent">) => m.agent ?? m.name ?? m.id;

/** Share of the largest agent's current context, 0 to 1, for the bars. */
export function shares(f: Family): Map<string, number> {
  const max = Math.max(1, ...f.members.map((m) => m.request_tokens));
  return new Map(f.members.map((m) => [m.id, m.request_tokens / max]));
}

/** The agent holding the most context right now, if any holds any. */
export function heaviest(f: Family): FamilyMember | null {
  const top = [...f.members].sort((a, b) => b.request_tokens - a.request_tokens)[0];
  return top && top.request_tokens > 0 ? top : null;
}

/** True when the session is part of a team (it has a parent or sub-agents). */
export const isTeam = (f: Family | null | undefined) => !!f && f.members.length > 1;
