import { describe, expect, it } from "vitest";
import type { Family, FamilyMember, Session } from "./api";
import { agentName, heaviest, isTeam, nestSessions, shares } from "./agentsModel";

const session = (id: string, over: Partial<Session> = {}): Session => ({
  id,
  name: id,
  provider: "Anthropic",
  model: "m",
  mode: "Observe",
  budget_tokens: 0,
  turns: 1,
  nodes: 1,
  saved_tokens: 0,
  created_at: 0,
  parent_id: null,
  agent: null,
  ...over,
});

const member = (id: string, request_tokens: number, over: Partial<FamilyMember> = {}): FamilyMember => ({
  id,
  name: id,
  parent_id: null,
  agent: null,
  depth: 0,
  model: "m",
  mode: "Observe",
  turns: 1,
  nodes: 1,
  request_tokens,
  sent_tokens: request_tokens,
  saved_tokens: 0,
  ...over,
});

const family = (members: FamilyMember[]): Family => ({
  root: members[0]?.id ?? "",
  members,
  totals: { sessions: members.length, turns: 0, request_tokens: 0, sent_tokens: 0, saved_tokens: 0 },
});

describe("nestSessions", () => {
  it("puts each agent under its parent, indented, children oldest first", () => {
    const rows = nestSessions([
      session("solo", { created_at: 50 }),
      session("lead", { created_at: 10 }),
      session("late", { parent_id: "lead", created_at: 30 }),
      session("early", { parent_id: "lead", created_at: 20 }),
      session("deep", { parent_id: "early", created_at: 25 }),
    ]);
    expect(rows.map((r) => [r.session.id, r.depth])).toEqual([
      ["solo", 0],
      ["lead", 0],
      ["early", 1],
      ["deep", 2],
      ["late", 1],
    ]);
  });

  it("keeps roots in the order given", () => {
    expect(nestSessions([session("b"), session("a")]).map((r) => r.session.id)).toEqual(["b", "a"]);
  });

  it("treats a session whose parent is not listed as a root", () => {
    expect(nestSessions([session("orphan", { parent_id: "gone" })])).toEqual([{ session: session("orphan", { parent_id: "gone" }), depth: 0 }]);
  });

  it("lists every session exactly once even if the data has a loop or a self-parent", () => {
    const rows = nestSessions([session("a", { parent_id: "b" }), session("b", { parent_id: "a" }), session("c", { parent_id: "c" })]);
    expect(rows.map((r) => r.session.id).sort()).toEqual(["a", "b", "c"]);
  });

  it("handles an empty list", () => {
    expect(nestSessions([])).toEqual([]);
  });
});

describe("family helpers", () => {
  const f = family([member("lead", 1000), member("search", 4000, { agent: "researcher", parent_id: "lead", depth: 1 }), member("idle", 0, { parent_id: "lead", depth: 1 })]);

  it("names an agent by its label, then its name, then its id", () => {
    expect(agentName({ id: "x", name: "n", agent: "a" })).toBe("a");
    expect(agentName({ id: "x", name: "n", agent: null })).toBe("n");
    expect(agentName({ id: "x", name: null, agent: null })).toBe("x");
  });

  it("scales bars to the largest context", () => {
    const s = shares(f);
    expect(s.get("search")).toBe(1);
    expect(s.get("lead")).toBeCloseTo(0.25);
    expect(s.get("idle")).toBe(0);
  });

  it("does not divide by zero when nobody has sent anything", () => {
    expect(shares(family([member("a", 0)])).get("a")).toBe(0);
  });

  it("finds the heaviest agent, or none", () => {
    expect(heaviest(f)?.id).toBe("search");
    expect(heaviest(family([member("a", 0)]))).toBeNull();
    expect(heaviest(family([]))).toBeNull();
  });

  it("is a team only with more than one agent", () => {
    expect(isTeam(f)).toBe(true);
    expect(isTeam(family([member("a", 1)]))).toBe(false);
    expect(isTeam(null)).toBe(false);
  });
});
