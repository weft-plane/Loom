import type { Family } from "./api";
import { agentName, heaviest, shares } from "./agentsModel";
import { fmtTokens } from "./format";

/** The agents in this session's tree: who started whom, and how much context each is holding. */
export default function AgentsView({ sessionId, family, error }: { sessionId: string; family: Family | null; error: string | null }) {
  if (error) return <p className="error">{error}</p>;
  if (!family) return <p className="muted">Loading…</p>;
  if (family.members.length < 2) {
    return (
      <div className="empty">
        <h2>No sub-agents</h2>
        <p>
          An agent that starts helpers can send <code>x-loom-parent-session: {sessionId}</code> (and <code>x-loom-agent: researcher</code>) on
          their requests, or use <code>loom.wrap(client, session, parent="{sessionId}")</code> from the Python SDK. Loom then shows them here as one tree.
        </p>
      </div>
    );
  }
  const share = shares(family);
  const top = heaviest(family);
  const t = family.totals;
  return (
    <section className="agents" aria-label="Agents">
      <div className="totals">
        <div>
          <b>{t.sessions}</b>
          <span>agents</span>
        </div>
        <div>
          <b>{fmtTokens(t.request_tokens)}</b>
          <span>tokens held now, all agents</span>
        </div>
        <div>
          <b>{fmtTokens(t.sent_tokens)}</b>
          <span>tokens the models received</span>
        </div>
        <div>
          <b>{t.saved_tokens > 0 ? fmtTokens(t.saved_tokens) : "—"}</b>
          <span>saved by Enforce, over time</span>
        </div>
        {top && (
          <div>
            <b>{agentName(top)}</b>
            <span>holds the most context</span>
          </div>
        )}
      </div>

      <ul className="tree">
        <li className="head-row" aria-hidden="true">
          <span>Agent</span>
          <span>Context now</span>
          <span className="n">Tokens</span>
          <span className="n">Turns</span>
          <span className="n">Nodes</span>
        </li>
        {family.members.map((m) => (
          <li key={m.id} className={m.id === sessionId ? "here" : ""} data-agent={m.id}>
            <span className="who" style={{ paddingLeft: m.depth * 20 }}>
              {m.depth > 0 && <span className="muted">↳ </span>}
              {m.id === sessionId ? <b>{agentName(m)}</b> : <a href={`#/s/${encodeURIComponent(m.id)}?tab=agents`}>{agentName(m)}</a>}
              <small>
                {m.agent && m.name && m.name !== m.agent ? `${m.name} · ` : ""}
                {m.model ?? "no requests yet"} · {m.mode}
              </small>
            </span>
            <span className="bar" title={`${fmtTokens(m.request_tokens)} of the largest agent's ${fmtTokens(Math.max(...family.members.map((x) => x.request_tokens)))}`}>
              <i style={{ width: `${Math.round((share.get(m.id) ?? 0) * 100)}%` }} />
            </span>
            <span className="n">{fmtTokens(m.request_tokens)}</span>
            <span className="n">{m.turns}</span>
            <span className="n">{m.nodes}</span>
          </li>
        ))}
      </ul>
      <p className="muted small">
        Each agent keeps its own context, plan and settings; open one to change them. Linking is by the <code>x-loom-parent-session</code> header, so it
        only shows agents that send it.
      </p>
    </section>
  );
}
