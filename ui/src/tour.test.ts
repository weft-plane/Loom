import { afterEach, describe, expect, it, vi } from "vitest";
import { FEATURES, clampStep, hitTarget, inline, loadProgress, missingFeatures, outline, resolveTarget, routeFor, saveProgress, settle } from "./tourModel";
import { STEPS } from "./tourSteps";

afterEach(() => vi.unstubAllGlobals());

describe("the tour covers everything", () => {
  it("teaches every feature on the checklist", () => {
    expect(missingFeatures(STEPS)).toEqual([]);
  });

  it("notices when a feature is left out", () => {
    expect(missingFeatures(STEPS.filter((s) => s.id !== "rules" && s.id !== "go-rules"))).toContain("rules");
    expect(missingFeatures([])).toHaveLength(FEATURES.length);
  });

  it("only claims features that exist", () => {
    const known = new Set(FEATURES.map((f) => f.id));
    for (const s of STEPS) for (const c of s.covers) expect(known.has(c), `${s.id} covers unknown feature ${c}`).toBe(true);
    expect(new Set(FEATURES.map((f) => f.id)).size).toBe(FEATURES.length);
  });
});

describe("every step is well formed", () => {
  it("has unique ids and real text", () => {
    expect(new Set(STEPS.map((s) => s.id)).size).toBe(STEPS.length);
    for (const s of STEPS) {
      expect(s.title.trim().length, s.id).toBeGreaterThan(3);
      expect(s.body.trim().length, s.id).toBeGreaterThan(30);
      expect(s.body.length, `${s.id} is too long to read in a small card`).toBeLessThanOrEqual(560);
      expect(s.covers.length, s.id).toBeGreaterThan(0);
    }
  });

  it("tells the visitor what to click whenever it waits for a click", () => {
    for (const s of STEPS) {
      if (s.advance && s.advance.kind !== "next") {
        expect(s.hint, `${s.id} waits for an action but does not say which`).toBeTruthy();
        expect(s.target ?? s.advance.target, `${s.id} waits for an action on nothing`).toBeTruthy();
      }
      if (s.hint) expect(s.advance && s.advance.kind !== "next", `${s.id} has a hint but does not wait for it`).toBe(true);
    }
  });

  it("only goes to places that exist", () => {
    const tabs = ["context", "plan", "graph", "knowledge", "agents", "rules", "diff"];
    for (const s of STEPS) {
      if (!s.route) continue;
      expect(s.route.startsWith("/"), s.id).toBe(true);
      const m = s.route.match(/^\/s\/tutorial-demo\?tab=(\w+)$/);
      if (s.route !== "/") expect(m && tabs.includes(m[1]), `${s.id}: ${s.route}`).toBeTruthy();
    }
    // Tab buttons it asks you to click are real tab labels.
    const labels = new Set(["Context", "Plan", "Graph", "Knowledge", "Agents", "Rules", "Turn diff"]);
    for (const s of STEPS) {
      const t = s.target;
      if (t && typeof t === "object" && t.sel === "nav.tabs button") expect(labels.has(t.text ?? ""), `${s.id}: ${t.text}`).toBe(true);
    }
  });

  it("keeps each section together, starts with a welcome and ends with a finish", () => {
    const order = STEPS.map((s) => s.section).filter((s, i, a) => a[i - 1] !== s);
    expect(new Set(order).size, `a section is split into pieces: ${order.join(" > ")}`).toBe(order.length);
    expect(STEPS[0].id).toBe("welcome");
    expect(STEPS[0].placement).toBe("center");
    expect(STEPS[STEPS.length - 1].id).toBe("finish");
  });

  it("goes into the demo before it asks you to click anything in it", () => {
    const open = STEPS.findIndex((s) => s.id === "open-demo");
    const firstInside = STEPS.findIndex((s) => s.route?.startsWith("/s/tutorial-demo"));
    expect(open).toBeGreaterThan(-1);
    expect(firstInside).toBeGreaterThan(open);
  });

  it("offers a sample request for Enforce and a way to remove the demo", () => {
    expect(STEPS.find((s) => s.action?.run === "replay")).toBeTruthy();
    expect(STEPS.find((s) => s.action?.run === "remove-demo")).toBeTruthy();
  });
});

describe("where each step happens", () => {
  it("knows the page for every step, so jumping to any of them lands in the right place", () => {
    for (let i = 0; i < STEPS.length; i++) expect(routeFor(STEPS, i), STEPS[i].id).toBeTruthy();
  });

  it("inherits the page of the step before when it has none", () => {
    const i = STEPS.findIndex((s) => s.id === "budget-setting");
    expect(STEPS[i].route).toBeUndefined();
    expect(routeFor(STEPS, i)).toBe("/s/tutorial-demo?tab=plan");
    expect(routeFor(STEPS, STEPS.findIndex((s) => s.id === "enforce-demo"))).toBe("/s/tutorial-demo?tab=plan");
  });

  it("sends steps that need setting up back to the step that does it, only when going backwards", () => {
    const dialog = STEPS.findIndex((s) => s.id === "edit-dialog");
    const edit = STEPS.findIndex((s) => s.id === "edit-text");
    expect(settle(STEPS, dialog)).toBe(edit);
    expect(settle(STEPS, edit)).toBe(edit);
    for (const s of STEPS) if (s.settleTo) expect(STEPS.findIndex((x) => x.id === s.settleTo), s.id).toBeLessThan(STEPS.indexOf(s));
  });
});

describe("outline", () => {
  it("groups steps by section in order, keeping their positions", () => {
    const o = outline(STEPS);
    expect(o.flatMap((g) => g.items.map((i) => i.index))).toEqual(STEPS.map((_, i) => i));
    expect(o[0].section).toBe(STEPS[0].section);
    expect(o.every((g) => g.items.length > 0)).toBe(true);
  });
});

describe("clampStep", () => {
  it("stays inside the list", () => {
    expect(clampStep(-3, 10)).toBe(0);
    expect(clampStep(4, 10)).toBe(4);
    expect(clampStep(99, 10)).toBe(9);
    expect(clampStep(Number.NaN, 10)).toBe(0);
    expect(clampStep(2.9, 10)).toBe(2);
    expect(clampStep(5, 0)).toBe(0);
  });
});

describe("inline formatting", () => {
  it("picks out bold and code and leaves the rest", () => {
    expect(inline("Use **Pin** or `x-loom-session` now")).toEqual([
      { text: "Use " },
      { text: "Pin", style: "bold" },
      { text: " or " },
      { text: "x-loom-session", style: "code" },
      { text: " now" },
    ]);
    expect(inline("plain")).toEqual([{ text: "plain" }]);
    expect(inline("")).toEqual([]);
  });

  it("does not choke on unmatched markers", () => {
    expect(inline("a ** b ` c").map((p) => p.text).join("")).toBe("a ** b ` c");
  });
});

describe("saved progress", () => {
  const store = (initial?: string) => {
    let v = initial ?? null;
    return { getItem: () => v, setItem: (_: string, x: string) => void (v = x), get: () => v };
  };

  it("remembers where you were and what you dismissed", () => {
    const s = store();
    vi.stubGlobal("localStorage", s);
    expect(loadProgress()).toEqual({ index: 0, finished: false, dismissedBanner: false });
    saveProgress({ index: 7 });
    saveProgress({ dismissedBanner: true });
    expect(loadProgress()).toEqual({ index: 7, finished: false, dismissedBanner: true });
    saveProgress({ finished: true, index: 0 });
    expect(loadProgress()).toEqual({ index: 0, finished: true, dismissedBanner: true });
  });

  it("starts fresh from corrupt or odd data", () => {
    for (const bad of ["not json", "null", '"x"', '{"index":"abc"}', '{"index":-4}']) {
      vi.stubGlobal("localStorage", store(bad));
      const p = loadProgress();
      expect(p.index, bad).toBeGreaterThanOrEqual(0);
      expect(Number.isInteger(p.index), bad).toBe(true);
    }
  });

  it("carries on when storage is blocked", () => {
    vi.stubGlobal("localStorage", {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      },
    });
    expect(loadProgress()).toEqual({ index: 0, finished: false, dismissedBanner: false });
    expect(() => saveProgress({ index: 3 })).not.toThrow();
  });
});

// A stand-in for the page, enough for resolveTarget.
function el(text: string, parent?: { tag: string; node: unknown }) {
  const e = { innerText: text, closest: (sel: string) => (parent && sel === parent.tag ? parent.node : null) };
  return e as unknown as HTMLElement;
}
const page = (map: Record<string, HTMLElement[]>) =>
  ({
    querySelector: (s: string) => map[s]?.[0] ?? null,
    querySelectorAll: (s: string) => map[s] ?? [],
  }) as unknown as ParentNode;

describe("resolveTarget", () => {
  const row = el("row");
  const root = page({ ".a": [el("alpha")], "nav button": [el("Context 8"), el("Plan"), el("Agents 4")], link: [el("x", { tag: "tr", node: row })] });

  it("finds by selector, by text, and by ancestor", () => {
    expect(resolveTarget(".a", root)?.innerText).toBe("alpha");
    expect(resolveTarget({ sel: "nav button", text: "plan" }, root)?.innerText).toBe("Plan");
    expect(resolveTarget({ sel: "nav button", text: "Agents" }, root)?.innerText).toBe("Agents 4");
    expect(resolveTarget({ sel: "link", closest: "tr" }, root)).toBe(row);
  });

  it("returns null rather than throwing", () => {
    expect(resolveTarget(".nope", root)).toBeNull();
    expect(resolveTarget(undefined, root)).toBeNull();
    expect(resolveTarget({ sel: "nav button", text: "Rules" }, root)).toBeNull();
    const broken = { querySelector: () => { throw new Error("bad selector"); }, querySelectorAll: () => { throw new Error("bad selector"); } } as unknown as ParentNode;
    expect(resolveTarget("[[", broken)).toBeNull();
  });
});

describe("hitTarget", () => {
  it("is false without an element or a node", () => {
    expect(hitTarget(null, null)).toBe(false);
  });
});
