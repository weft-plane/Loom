import { useState } from "react";
import { api } from "./api";
import { useLoad } from "./hooks";
import ConfirmButton from "./ConfirmButton";
import { agreement, canApply, summary, weightRows } from "./learningModel";

/**
 * Learn the scoring weights from what you pin, restore and force. It only suggests: nothing changes
 * until you apply it, and applying is reversible.
 */
export default function LearningCard({ sessionId, tick, reload }: { sessionId: string; tick: number; reload: () => void }) {
  const { data, error, reload: refresh } = useLoad(api.learning, [sessionId, tick]);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const act = (p: Promise<unknown>, done?: (r: unknown) => string) => {
    setBusy(true);
    p.then(
      (r) => {
        setNote(done ? done(r) : null);
        refresh();
        reload();
      },
      (e) => setNote(String(e.message ?? e)),
    ).finally(() => setBusy(false));
  };

  if (error) return <p className="error">{error}</p>;
  if (!data) return null;
  const { learned, counts } = data;
  const rows = weightRows(data.current, learned.weights);

  return (
    <details className="learning">
      <summary>
        Learn from my choices <span className="count">{counts.total}</span>
      </summary>
      <p className="muted small">{summary(counts)}</p>
      <p className="small">{learned.reason}.</p>

      {learned.changed && (
        <>
          <table className="grid learnt">
            <thead>
              <tr>
                <th>Signal</th>
                <th className="num">Now</th>
                <th className="num">Learned</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {rows.map((r) => (
                <tr key={r.key} data-signal={r.key} title={r.help}>
                  <td>{r.label}</td>
                  <td className="num">{r.from.toFixed(2)}</td>
                  <td className="num">{r.to.toFixed(2)}</td>
                  <td className={`move m-${r.move}`}>{r.move === "up" ? "▲ more" : r.move === "down" ? "▼ less" : "·"}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="muted small">
            Ranking agreement with your choices: <b>{agreement(learned.auc_before)}</b> now, <b>{agreement(learned.auc_after)}</b> with the learned weights.
            Overall scale is kept, so the summarize threshold means the same.
          </p>
        </>
      )}

      <div className="learnbtns">
        <button disabled={busy || !canApply(data)} onClick={() => act(api.applyLearning(sessionId), () => "Applied to this session. Change them back under Scoring weights.")}>
          Apply to this session
        </button>
        <button disabled={busy || !canApply(data)} onClick={() => act(api.applyLearning(), () => "Now the default for sessions without their own weights.")}>
          Use as the default for all sessions
        </button>
        {data.current_is_learned && (
          <button disabled={busy} onClick={() => act(api.resetDefaultWeights(), () => "Default weights are back to the built-in ones.")}>
            Reset the default
          </button>
        )}
        <ConfirmButton label="Forget my choices" confirmLabel="Forget all recorded choices?" className="danger" onConfirm={() => act(api.forgetChoices(), () => "Choices forgotten.")} />
      </div>
      {note && <p className="small learnnote">{note}</p>}
      <p className="muted small">
        Pins, restores and forced Keep count as "keep"; forced Summarize and Drop count as "reduce". Doing the same thing to the same node twice counts once.
        The choices stay on this machine.
      </p>
    </details>
  );
}
