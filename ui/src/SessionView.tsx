import { lazy, Suspense, useEffect, useMemo, useState } from "react";
import { api } from "./api";
import { useInterval, useLive, useLoad, useRoute } from "./hooks";
import { fmtTokens } from "./format";
import { isTeam } from "./agentsModel";
import BudgetBar from "./BudgetBar";
import ContextGraph from "./ContextGraph";
import AgentsView from "./AgentsView";
import ContextList from "./ContextList";
import NodeEditor from "./NodeEditor";
import PlanView from "./PlanView";
import RulesView from "./RulesView";
import TurnDiff from "./TurnDiff";

// The knowledge graph uses Cytoscape, which is large: load it only when the tab opens.
const KnowledgeView = lazy(() => import("./KnowledgeView"));

type Tab = "context" | "plan" | "graph" | "knowledge" | "agents" | "rules" | "diff";
const TABS: [Tab, string][] = [
  ["context", "Context"],
  ["plan", "Plan"],
  ["graph", "Graph"],
  ["knowledge", "Knowledge"],
  ["agents", "Agents"],
  ["rules", "Rules"],
  ["diff", "Turn diff"],
];

/** The tab named in the URL (`#/s/<id>?tab=plan`), if it is one we have. */
const tabFromHash = (): Tab | null => {
  const t = new URLSearchParams(location.hash.split("?")[1]).get("tab");
  return TABS.some(([k]) => k === t) ? (t as Tab) : null;
};

export default function SessionView({ id }: { id: string }) {
  const [tab, setTab] = useState<Tab>(() => tabFromHash() ?? "context");
  // Links, and the tutorial, can change the tab by changing the URL.
  const route = useRoute();
  useEffect(() => {
    const t = tabFromHash();
    if (t) setTab(t);
  }, [route]);
  // Choosing a tab updates the URL (without a history entry), so a reload or a shared link lands on it.
  const choose = (t: Tab) => {
    setTab(t);
    const [path] = location.hash.split("?");
    history.replaceState(null, "", `${location.pathname}${location.search}${path}?tab=${t}`);
    // replaceState raises no event, so tell the router (and anything following the URL) it changed.
    window.dispatchEvent(new HashChangeEvent("hashchange"));
  };
  const [tick, setTick] = useState(0);
  const [editNode, setEditNode] = useState<string | null>(null);
  const sessions = useLoad(api.sessions, [id]);
  const nodes = useLoad(() => api.nodes(id), [id]);
  const turns = useLoad(() => api.turns(id), [id]);
  const plan = useLoad(() => api.plan(id), [id]);
  const family = useLoad(() => api.family(id), [id]);
  // Events only arrive for this session, so a sub-agent starting elsewhere is found by polling.
  useInterval(family.reload, 3000);

  const reloadAll = () => {
    sessions.reload();
    nodes.reload();
    turns.reload();
    plan.reload();
    family.reload();
    setTick((t) => t + 1);
  };
  // turn_completed and plan_updated both refresh everything.
  const connected = useLive(id, reloadAll);

  const planById = useMemo(() => new Map((plan.data?.plan.items ?? []).map((i) => [i.id, i])), [plan.data]);

  const session = sessions.data?.find((s) => s.id === id);
  const err = nodes.error ?? turns.error;
  if (err) return <p className="error">{err}</p>;
  if (!nodes.data || !turns.data) return <p className="muted">Loading…</p>;

  const latest = turns.data.length ? turns.data[turns.data.length - 1].idx : -1;
  const inContext = nodes.data.filter((n) => n.last_seen_turn === latest && n.status !== "DroppedByAgent");
  const pinnedTokens = inContext.filter((n) => n.pinned).reduce((s, n) => s + n.tokens, 0);

  return (
    <>
      <div className="head">
        <a href="#/">← Sessions</a>
        {session?.parent_id && (
          <a href={`#/s/${encodeURIComponent(session.parent_id)}`} title="The session that started this agent">
            ↑ {session.parent_id}
          </a>
        )}
        <h2>{session?.name ?? id}</h2>
        <span className="muted">
          {session?.model ?? "unknown model"} · turn {latest + 1} · mode {plan.data?.mode ?? session?.mode ?? "Observe"}
          {pinnedTokens > 0 && ` · ${fmtTokens(pinnedTokens)} tokens pinned`}
        </span>
        {plan.data?.pending_changes && <span className="pending">pending changes</span>}
        <span className={connected ? "live on" : "live"}>{connected ? "● live" : "○ reconnecting"}</span>
      </div>

      <BudgetBar
        nodes={inContext}
        budget={plan.data?.budget_tokens ?? 200_000}
        isDefault={plan.data?.budget_is_default ?? true}
      />

      <nav className="tabs">
        {TABS.filter(([k]) => k !== "agents" || isTeam(family.data) || tab === "agents").map(([k, label]) => (
          <button key={k} className={tab === k ? "active" : ""} onClick={() => choose(k)}>
            {label}
            {k === "context" && <span className="count"> {inContext.length}</span>}
            {k === "agents" && family.data && <span className="count"> {family.data.members.length}</span>}
          </button>
        ))}
      </nav>

      {tab === "context" && <ContextList nodes={nodes.data} latest={latest} plan={planById} onEdit={reloadAll} onEditText={setEditNode} />}
      {tab === "plan" &&
        (plan.data ? (
          <PlanView sessionId={id} resp={plan.data} nodes={nodes.data} reload={reloadAll} tick={tick} />
        ) : (
          <p className={plan.error ? "error" : "muted"}>{plan.error ?? "Loading…"}</p>
        ))}
      {tab === "graph" && (
        <ContextGraph
          sessionId={id}
          session={session}
          plan={plan.data}
          turns={turns.data}
          latest={latest}
          tick={tick}
          connected={connected}
        />
      )}
      {tab === "knowledge" && (
        <Suspense fallback={<p className="muted">Loading…</p>}>
          <KnowledgeView sessionId={id} mode={plan.data?.mode ?? session?.mode ?? "Observe"} tick={tick} onEditText={setEditNode} />
        </Suspense>
      )}
      {tab === "agents" && <AgentsView sessionId={id} family={family.data} error={family.error} />}
      {tab === "rules" && <RulesView sessionId={id} tick={tick} />}
      {tab === "diff" && <TurnDiff sessionId={id} turns={turns.data} nodes={nodes.data} />}
      {editNode && (
        <NodeEditor
          key={editNode}
          nodeId={editNode}
          mode={plan.data?.mode ?? session?.mode ?? "Observe"}
          onClose={() => setEditNode(null)}
          onChanged={reloadAll}
        />
      )}
    </>
  );
}
