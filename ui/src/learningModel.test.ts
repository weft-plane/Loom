import { describe, expect, it } from "vitest";
import type { Weights } from "./api";
import { agreement, canApply, summary, weightRows, type Learning } from "./learningModel";

const W: Weights = { w_imp: 1, w_rec: 1, w_ref: 0.5, w_task: 1, w_sup: 1.5, tau: 8, summarize_threshold: 0.8, protect_tail: 4 };

describe("weightRows", () => {
  it("lists the five signals, biggest change first, with the direction", () => {
    const rows = weightRows(W, { ...W, w_task: 2.2, w_rec: 0.4, w_ref: 0.51 });
    expect(rows.map((r) => r.key)).toEqual(["w_task", "w_rec", "w_ref", "w_imp", "w_sup"]);
    expect(rows[0]).toMatchObject({ key: "w_task", from: 1, to: 2.2, move: "up" });
    expect(rows[0].delta).toBeCloseTo(1.2);
    expect(rows[1]).toMatchObject({ key: "w_rec", move: "down" });
    expect(rows.find((r) => r.key === "w_ref")?.move).toBe("same");
    expect(rows).toHaveLength(5);
  });

  it("calls tiny changes 'same' so the arrows are not noise", () => {
    expect(weightRows(W, { ...W, w_imp: 1.015 }).find((r) => r.key === "w_imp")?.move).toBe("same");
    expect(weightRows(W, { ...W, w_imp: 1.03 }).find((r) => r.key === "w_imp")?.move).toBe("up");
  });

  it("shows no movement when nothing was learned", () => {
    expect(weightRows(W, W).every((r) => r.move === "same" && r.delta === 0)).toBe(true);
  });
});

describe("agreement", () => {
  it("is a rounded percentage, or a dash when there is nothing to compare", () => {
    expect(agreement(0.874)).toBe("87%");
    expect(agreement(1)).toBe("100%");
    expect(agreement(0.5)).toBe("50%");
    expect(agreement(null)).toBe("—");
  });
});

describe("summary", () => {
  it("explains what to do when nothing is recorded", () => {
    expect(summary({ total: 0, keep: 0, reduce: 0 })).toMatch(/Pin, restore or force/);
  });
  it("counts choices, with the right plural", () => {
    expect(summary({ total: 1, keep: 1, reduce: 0 })).toBe("1 choice recorded: 1 kept, 0 reduced.");
    expect(summary({ total: 12, keep: 7, reduce: 5 })).toBe("12 choices recorded: 7 kept, 5 reduced.");
  });
});

describe("canApply", () => {
  const l = (changed: boolean): Learning => ({
    counts: { total: 0, keep: 0, reduce: 0 },
    current: W,
    current_is_learned: false,
    learned: { weights: W, changed, reason: "", samples: 0, keep: 0, reduce: 0, auc_before: null, auc_after: null },
  });
  it("is only true when the weights would change", () => {
    expect(canApply(l(true))).toBe(true);
    expect(canApply(l(false))).toBe(false);
  });
});
