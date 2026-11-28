// Learning the scoring weights from the user's pins, restores and forced actions: how to show it.
import type { Weights } from "./api";

export type Counts = { total: number; keep: number; reduce: number };
export type Learned = {
  weights: Weights;
  changed: boolean;
  reason: string;
  samples: number;
  keep: number;
  reduce: number;
  auc_before: number | null;
  auc_after: number | null;
};
export type Learning = { counts: Counts; current: Weights; current_is_learned: boolean; learned: Learned };
export type Applied = { applied: boolean; reason: string; weights: Weights };

export const SIGNALS: [keyof Weights, string, string][] = [
  ["w_task", "Relevance", "overlap with what you just asked"],
  ["w_rec", "Recency", "how new it is"],
  ["w_imp", "Importance", "your importance slider"],
  ["w_ref", "References", "how often later messages refer to it"],
  ["w_sup", "Superseded", "penalty when a newer read replaced it"],
];

export type WeightRow = {
  key: keyof Weights;
  label: string;
  help: string;
  from: number;
  to: number;
  delta: number;
  /** "up", "down", or "same" when the change is too small to matter. */
  move: "up" | "down" | "same";
};

/** Current versus learned weights, biggest change first. */
export function weightRows(current: Weights, learned: Weights): WeightRow[] {
  return SIGNALS.map(([key, label, help]) => {
    const from = current[key] as number;
    const to = learned[key] as number;
    const delta = to - from;
    return { key, label, help, from, to, delta, move: Math.abs(delta) < 0.02 ? "same" : delta > 0 ? "up" : "down" } as WeightRow;
  }).sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta));
}

/** "How often these weights would have ranked what you kept above what you reduced", as a percentage. */
export const agreement = (auc: number | null): string => (auc === null ? "—" : `${Math.round(auc * 100)}%`);

/** One sentence on what is recorded so far. */
export function summary(c: Counts): string {
  if (c.total === 0) return "Nothing recorded yet. Pin, restore or force Keep, Summarize or Drop on a node and Loom notes what you chose.";
  const part = (n: number, what: string) => `${n} ${what}`;
  return `${c.total} choice${c.total === 1 ? "" : "s"} recorded: ${part(c.keep, "kept")}, ${part(c.reduce, "reduced")}.`;
}

/** Whether there is something worth applying. */
export const canApply = (l: Learning) => l.learned.changed;
