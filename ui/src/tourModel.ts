// The guided tour: its types, the checklist of features it must cover, and the small pure helpers.
// The steps themselves are in tourSteps.ts; the overlay is Tour.tsx.

/** Something on the page to point at: a CSS selector, optionally narrowed by its text or lifted to a parent. */
export type Target =
  | string
  | {
      sel: string;
      /** Only elements whose visible text starts with this (case-insensitive). */
      text?: string;
      /** Point at this ancestor of the match instead (for example the table row). */
      closest?: string;
    };

/** What moves the tour on. */
export type Advance =
  /** The Next button. */
  | { kind: "next" }
  /** The visitor clicks the highlighted thing (or another target). */
  | { kind: "click"; target?: Target }
  /** The visitor changes the highlighted control. */
  | { kind: "change"; target?: Target };

export type StepAction = {
  label: string;
  /** What the button does: run a sample request through Enforce, or remove the demo data. */
  run: "replay" | "remove-demo";
};

export type Step = {
  id: string;
  /** Group shown in the contents menu. */
  section: string;
  title: string;
  /** Plain text; `**bold**` and `` `code` `` are understood. Keep it to a few sentences. */
  body: string;
  /** Where to be before showing the step, as a hash path, e.g. "/s/tutorial-demo?tab=plan". */
  route?: string;
  target?: Target;
  placement?: "top" | "bottom" | "left" | "right" | "center";
  advance?: Advance;
  /** The instruction line for steps where the visitor has to do something. */
  hint?: string;
  action?: StepAction;
  /**
   * For a step that only makes sense right after something else (an open dialog): arriving by Back or
   * the contents menu lands on this earlier step instead, which sets it up.
   */
  settleTo?: string;
  /** Which features of Loom this step teaches (ids from FEATURES). */
  covers: string[];
};

/** Everything the tour has to teach. A test fails if a step list leaves any of these out. */
export const FEATURES: { id: string; label: string }[] = [
  { id: "what-is-loom", label: "What Loom is and how a request flows through it" },
  { id: "sessions-list", label: "The sessions list" },
  { id: "agents-nesting", label: "Sub-agents nested under their parent" },
  { id: "session-header", label: "The session header: model, turn, mode" },
  { id: "live-updates", label: "Live updates" },
  { id: "pending-changes", label: "Pending changes" },
  { id: "budget-bar", label: "The token budget bar" },
  { id: "tabs", label: "The tabs" },
  { id: "context-list", label: "The context list (one row per node)" },
  { id: "context-filters", label: "Searching and filtering the context" },
  { id: "node-columns", label: "What each column means" },
  { id: "show-more", label: "Show more / Show less" },
  { id: "pin", label: "Pinning a node" },
  { id: "importance", label: "The importance slider" },
  { id: "forced-action", label: "Forcing Keep, Summarize or Drop" },
  { id: "restore", label: "Restoring a reduced node" },
  { id: "edit-text", label: "Editing the text the model sees" },
  { id: "edit-dialog", label: "The edit dialog and its Enforce-only note" },
  { id: "modes", label: "Observe, Suggest and Enforce" },
  { id: "plan-budget", label: "Setting a budget" },
  { id: "plan-summary", label: "The plan summary cards" },
  { id: "plan-table", label: "The plan table and its reasons" },
  { id: "scoring-weights", label: "Scoring weights" },
  { id: "learning", label: "Learn from my choices" },
  { id: "enforce-demo", label: "Seeing Enforce cut a request" },
  { id: "turn-diff", label: "Turn diff" },
  { id: "graph", label: "The context graph" },
  { id: "graph-edges", label: "Relations between nodes (including Similar)" },
  { id: "knowledge-graph", label: "The knowledge graph" },
  { id: "knowledge-edit", label: "Editing things and facts" },
  { id: "knowledge-send", label: "Sending facts to the model" },
  { id: "knowledge-add", label: "Adding your own things and facts" },
  { id: "knowledge-preview", label: "What the model will be told" },
  { id: "agents-tab", label: "The Agents tab" },
  { id: "rules", label: "Rules" },
  { id: "connect-agent", label: "Connecting your own agent" },
  { id: "session-naming", label: "Naming sessions and linking sub-agents" },
  { id: "sdk", label: "The Python SDK" },
  { id: "summarizer", label: "Summaries" },
  { id: "embeddings", label: "Relevance by meaning" },
  { id: "metrics", label: "Metrics and traces" },
  { id: "access-control", label: "Sharing with a token" },
  { id: "privacy", label: "What is stored and where it goes" },
  { id: "tutorial-reset", label: "Restarting the tutorial and removing the demo" },
];

/** Features no step teaches. Empty when the tour is complete. */
export function missingFeatures(steps: Step[]): string[] {
  const covered = new Set(steps.flatMap((s) => s.covers));
  return FEATURES.filter((f) => !covered.has(f.id)).map((f) => f.id);
}

/** Where the page should be for a step: its own route, else the nearest earlier step's. */
export function routeFor(steps: Step[], index: number): string | null {
  for (let i = Math.min(index, steps.length - 1); i >= 0; i--) if (steps[i].route) return steps[i].route!;
  return null;
}

/** The step to land on when arriving at `index` by Back or the contents menu (not by moving forward). */
export function settle(steps: Step[], index: number): number {
  const id = steps[index]?.settleTo;
  const at = id ? steps.findIndex((s) => s.id === id) : -1;
  return at >= 0 && at < index ? at : index;
}

/** A step index kept within the list (0 for an empty list). */
export const clampStep = (i: number, length: number) => (length <= 0 ? 0 : Math.min(Math.max(Math.trunc(i) || 0, 0), length - 1));

/** The element a target names, or null when it is not on the page. */
export function resolveTarget(t: Target | undefined, root: ParentNode = document): HTMLElement | null {
  if (!t) return null;
  const spec = typeof t === "string" ? { sel: t } : t;
  let found: Element | null;
  try {
    if (spec.text) {
      const want = spec.text.toLowerCase();
      found = [...root.querySelectorAll(spec.sel)].find((e) => (e as HTMLElement).innerText?.trim().toLowerCase().startsWith(want)) ?? null;
    } else {
      found = root.querySelector(spec.sel);
    }
    if (found && spec.closest) found = found.closest(spec.closest);
  } catch {
    return null; // a bad selector must never break the page
  }
  return (found as HTMLElement | null) ?? null;
}

/** Whether a click or change happened on (or inside) the element. */
export const hitTarget = (el: HTMLElement | null, node: EventTarget | null) => !!el && node instanceof Node && el.contains(node);

// ---------------------------------------------------------------- saved progress

const KEY = "loom_tour";
export type Progress = { index: number; finished: boolean; dismissedBanner: boolean };
const EMPTY: Progress = { index: 0, finished: false, dismissedBanner: false };

export function loadProgress(): Progress {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "null");
    if (v && typeof v === "object") {
      return { index: Number.isFinite(v.index) ? Math.max(0, Math.trunc(v.index)) : 0, finished: !!v.finished, dismissedBanner: !!v.dismissedBanner };
    }
  } catch {
    /* storage blocked or corrupt: start fresh */
  }
  return { ...EMPTY };
}

export function saveProgress(p: Partial<Progress>) {
  try {
    localStorage.setItem(KEY, JSON.stringify({ ...loadProgress(), ...p }));
  } catch {
    /* private mode: the tour still works, it just will not remember where you were */
  }
}

// ---------------------------------------------------------------- tiny text formatting

export type Piece = { text: string; style?: "bold" | "code" };

/** Split `**bold**` and `` `code` `` out of a sentence. Anything unmatched stays as plain text. */
export function inline(text: string): Piece[] {
  const out: Piece[] = [];
  const re = /\*\*([^*]+)\*\*|`([^`]+)`/g;
  let last = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    if (m.index > last) out.push({ text: text.slice(last, m.index) });
    out.push(m[1] !== undefined ? { text: m[1], style: "bold" } : { text: m[2], style: "code" });
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push({ text: text.slice(last) });
  return out;
}

/** Sections in order of first appearance, with the index of each step, for the contents menu. */
export function outline(steps: Step[]): { section: string; items: { index: number; title: string }[] }[] {
  const out: { section: string; items: { index: number; title: string }[] }[] = [];
  steps.forEach((s, index) => {
    let g = out.find((x) => x.section === s.section);
    if (!g) out.push((g = { section: s.section, items: [] }));
    g.items.push({ index, title: s.title });
  });
  return out;
}
