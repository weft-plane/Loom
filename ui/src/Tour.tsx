import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api, type TutorialReplay } from "./api";
import { clampStep, hitTarget, inline, loadProgress, outline, resolveTarget, routeFor, saveProgress, settle, type Step } from "./tourModel";
import { STEPS } from "./tourSteps";

type Box = { top: number; left: number; width: number; height: number };

const same = (a: Box | null, b: Box | null) => (!a || !b ? a === b : a.top === b.top && a.left === b.left && a.width === b.width && a.height === b.height);

/** Text with **bold** and `code` made into elements. */
function Text({ text }: { text: string }) {
  return (
    <>
      {inline(text).map((p, i) =>
        p.style === "bold" ? <strong key={i}>{p.text}</strong> : p.style === "code" ? <code key={i}>{p.text}</code> : <span key={i}>{p.text}</span>,
      )}
    </>
  );
}

function describe(r: TutorialReplay): string {
  return `Enforce cut the request from ${r.asked_tokens.toLocaleString()} to ${r.sent_tokens.toLocaleString()} tokens: ${r.messages_after} of ${r.messages_before} messages kept (${r.dropped} dropped, ${r.summarized} marked to summarize). The demo session is now in Enforce mode with a ${r.budget_tokens.toLocaleString()}-token budget.`;
}

/**
 * The guided tour: dims the page, spotlights one element at a time and explains it. Steps that say
 * "click" wait for the click (Skip is always there); the rest wait for Next. Progress is remembered.
 */
export default function Tour({ onClose, steps = STEPS }: { onClose: () => void; steps?: Step[] }) {
  const start = useMemo(() => {
    const p = loadProgress();
    return p.finished ? 0 : clampStep(p.index, steps.length);
  }, [steps.length]);
  const [index, setIndex] = useState(start);
  const [ready, setReady] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [box, setBox] = useState<Box | null>(null);
  const [missing, setMissing] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [menu, setMenu] = useState(false);
  const [size, setSize] = useState({ w: 360, h: 220 });
  const card = useRef<HTMLDivElement>(null);
  const shownAt = useRef(0);
  const scrolled = useRef("");

  const step = steps[index];
  const last = index === steps.length - 1;
  const gated = step.advance && step.advance.kind !== "next";

  // The demo has to exist before there is anything to point at.
  useEffect(() => {
    api.tutorialDemo().then(
      () => setReady(true),
      (e) => setProblem(String(e.message ?? e)),
    );
  }, []);

  const go = useCallback(
    (i: number, arrived = false) => {
      // Arriving by Back or the menu: some steps need an earlier one to set them up first.
      const n = arrived ? settle(steps, clampStep(i, steps.length)) : clampStep(i, steps.length);
      setIndex(n);
      setMenu(false);
      saveProgress({ index: n, finished: false });
    },
    [steps.length],
  );
  const next = useCallback(() => {
    if (index >= steps.length - 1) {
      saveProgress({ index: 0, finished: true });
      onClose();
    } else go(index + 1);
  }, [go, index, onClose, steps.length]);
  const back = useCallback(() => go(index - 1, true), [go, index]);
  const close = useCallback(() => {
    saveProgress({ index, finished: false });
    onClose();
  }, [index, onClose]);

  // Be on the right page and tab for this step.
  useEffect(() => {
    setNote(null);
    setMissing(false);
    setBox(null);
    shownAt.current = Date.now();
    scrolled.current = "";
    const route = routeFor(steps, index);
    if (route && ready && location.hash !== `#${route}`) location.hash = route;
  }, [step, index, steps, ready]);

  // Follow the target: the page updates live, so measure repeatedly.
  useEffect(() => {
    const measure = () => {
      const el = resolveTarget(step.target);
      if (!el) {
        setBox((b) => (b === null ? b : null));
        if (step.target && Date.now() - shownAt.current > 2500) setMissing(true);
        return;
      }
      setMissing(false);
      if (scrolled.current !== step.id) {
        scrolled.current = step.id;
        const r = el.getBoundingClientRect();
        if (r.top < 70 || r.bottom > window.innerHeight - 70) el.scrollIntoView({ block: r.height > window.innerHeight * 0.6 ? "start" : "center", behavior: "smooth" });
      }
      const r = el.getBoundingClientRect();
      const next: Box = { top: Math.max(0, r.top), left: Math.max(0, r.left), width: Math.min(r.width, window.innerWidth), height: Math.min(r.height, window.innerHeight) };
      setBox((b) => (same(b, next) ? b : next));
    };
    measure();
    const t = window.setInterval(measure, 150);
    window.addEventListener("resize", measure);
    return () => {
      window.clearInterval(t);
      window.removeEventListener("resize", measure);
    };
  }, [step]);

  useLayoutEffect(() => {
    const r = card.current?.getBoundingClientRect();
    if (r && (Math.abs(r.width - size.w) > 1 || Math.abs(r.height - size.h) > 1)) setSize({ w: r.width, h: r.height });
  });

  // "Click this" steps move on when the visitor does.
  useEffect(() => {
    const adv = step.advance;
    if (!adv || adv.kind === "next") return;
    const event = adv.kind === "click" ? "click" : "change";
    const handler = (e: Event) => {
      if (hitTarget(resolveTarget(adv.target ?? step.target), e.target)) window.setTimeout(next, 350);
    };
    document.addEventListener(event, handler, true);
    return () => document.removeEventListener(event, handler, true);
  }, [step, next]);

  // Keyboard: arrows to move, Escape to leave. Never while typing.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable)) return;
      if (e.key === "ArrowRight") next();
      else if (e.key === "ArrowLeft") back();
      else if (e.key === "Escape") close();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [next, back, close]);

  const act = async () => {
    if (!step.action) return;
    setBusy(true);
    setNote(null);
    try {
      if (step.action.run === "replay") setNote(describe(await api.tutorialReplay()));
      else {
        await api.tutorialRemove();
        location.hash = "/";
        setNote("Demo data removed. Start the tour again and it will be recreated.");
      }
    } catch (e) {
      setNote(`That did not work: ${String((e as Error).message ?? e)}`);
    } finally {
      setBusy(false);
    }
  };

  // Where the card goes: beside the target, or docked at the bottom when the target is big or the screen small.
  const vw = typeof window === "undefined" ? 1200 : window.innerWidth;
  const vh = typeof window === "undefined" ? 800 : window.innerHeight;
  const small = vw < 700;
  const centered = !box || step.placement === "center" || missing;
  const huge = !!box && (box.height > vh * 0.55 || box.width > vw * 0.8);
  let style: React.CSSProperties;
  if (centered && !small) style = { top: "50%", left: "50%", transform: "translate(-50%, -50%)" };
  else if (small || huge) style = { bottom: 14, left: "50%", transform: "translateX(-50%)" };
  else {
    const b = box!;
    const clampX = (x: number) => Math.min(Math.max(12, x), vw - size.w - 12);
    const below = b.top + b.height + 14;
    const above = b.top - size.h - 14;
    const place = step.placement ?? "bottom";
    if (place === "left" && b.left - size.w - 14 > 12) style = { top: Math.min(Math.max(12, b.top), vh - size.h - 12), left: b.left - size.w - 14 };
    else if (place === "right" && b.left + b.width + 14 + size.w < vw - 12) style = { top: Math.min(Math.max(12, b.top), vh - size.h - 12), left: b.left + b.width + 14 };
    else if (place === "top" && above > 12) style = { top: above, left: clampX(b.left) };
    else if (below + size.h < vh - 12) style = { top: below, left: clampX(b.left) };
    else if (above > 12) style = { top: above, left: clampX(b.left) };
    else style = { bottom: 14, left: "50%", transform: "translateX(-50%)" };
  }

  const groups = useMemo(() => outline(steps), [steps]);

  return (
    <div className="tour" role="presentation">
      {box && !missing ? (
        <div className={`tour-spot ${gated ? "pulse" : ""}`} style={{ top: box.top - 6, left: box.left - 6, width: box.width + 12, height: box.height + 12 }} data-testid="spotlight" />
      ) : (
        <div className="tour-dim" />
      )}
      <div className="tour-card" ref={card} style={style} role="dialog" aria-label="Guided tour" aria-live="polite" data-step={step.id}>
        <div className="tour-top">
          <span className="tour-count">
            Step {index + 1} of {steps.length} · {step.section}
          </span>
          <button className="tour-x" onClick={close} aria-label="Close the tour" title="Close (Esc). Your place is saved.">
            ×
          </button>
        </div>
        <div className="tour-progress" aria-hidden="true">
          <i style={{ width: `${((index + 1) / steps.length) * 100}%` }} />
        </div>
        <h3>{step.title}</h3>
        <p>
          <Text text={step.body} />
        </p>
        {step.hint && (
          <p className="tour-hint">
            ▶ <Text text={step.hint} />
          </p>
        )}
        {missing && routeFor(steps, index) && (
          <p className="tour-missing">
            I cannot see this on the screen: you may have moved to another tab or page.{" "}
            <button onClick={() => (location.hash = routeFor(steps, index)!)}>Take me there</button>
          </p>
        )}
        {problem && <p className="tour-missing">The demo could not be prepared ({problem}). This Loom may be older than the tour.</p>}
        {!ready && !problem && <p className="muted small">Preparing the demo…</p>}
        {step.action && (
          <p>
            <button className="tour-act" onClick={act} disabled={busy || !ready}>
              {busy ? "Working…" : step.action.label}
            </button>
          </p>
        )}
        {note && (
          <p className="tour-note" role="status">
            {note}
          </p>
        )}
        <div className="tour-nav">
          <button onClick={back} disabled={index === 0}>
            Back
          </button>
          <button onClick={() => setMenu((m) => !m)} aria-expanded={menu}>
            Contents
          </button>
          {gated ? (
            <button className="tour-next" onClick={next} title="Move on without doing it">
              Skip
            </button>
          ) : (
            <button className="tour-next primary" onClick={next} disabled={!ready && index > 1}>
              {last ? "Finish" : "Next"}
            </button>
          )}
        </div>
        {menu && (
          <div className="tour-menu" role="menu">
            {groups.map((g) => (
              <div key={g.section}>
                <h4>{g.section}</h4>
                {g.items.map((it) => (
                  <button key={it.index} role="menuitem" className={it.index === index ? "here" : ""} onClick={() => go(it.index, true)}>
                    {it.index + 1}. {it.title}
                  </button>
                ))}
              </div>
            ))}
            <button className="restart" onClick={() => go(0)}>
              ↺ Start again from the beginning
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
