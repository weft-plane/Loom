import { useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  createColumnHelper,
  flexRender,
  getCoreRowModel,
  getSortedRowModel,
  useReactTable,
  type SortingState,
} from "@tanstack/react-table";
import { api, type NodeRow, type PlanItem } from "./api";
import Controls from "./Controls";
import { fmtTokens, KINDS } from "./format";

const col = createColumnHelper<NodeRow>();

/** The list only carries a short preview, so "Show more" loads the full text of that one node. */
function ContentCell({ n }: { n: NodeRow }) {
  const line = useRef<HTMLSpanElement>(null);
  const [clipped, setClipped] = useState(false);
  const [open, setOpen] = useState(false);
  const [full, setFull] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  // Offer the toggle only when there is more to see: the line is cut off, or the server shortened it.
  useLayoutEffect(() => {
    const el = line.current;
    setClipped(!!el && (el.scrollWidth > el.clientWidth || n.preview.length >= 200 || n.preview.includes("\n")));
  }, [n.preview]);

  // Reload when the text changes (an edit, or the agent resending it); drop stale text while loading.
  useLayoutEffect(() => {
    if (!open) return;
    let live = true;
    setErr(null);
    api.nodeDetail(n.id).then(
      (d) => live && setFull(d.override ?? d.content),
      (e) => live && setErr(String(e.message ?? e)),
    );
    return () => {
      live = false;
    };
  }, [open, n.id, n.edited, n.tokens]);

  const toggle = () => {
    if (open) setFull(null);
    setOpen(!open);
  };

  return (
    <div className="content">
      {n.source && <code className="src">{n.source}</code>}
      {n.edited && (
        <span className="editedtag" title="You replaced what the model sees for this node">
          edited
        </span>
      )}
      {open ? (
        <pre className="fulltext" tabIndex={0} aria-label="Full content">
          {err ? `Could not load the full text: ${err}` : full ?? "Loading…"}
        </pre>
      ) : (
        <span ref={line} className="preview">
          {n.preview || <em className="muted">(empty)</em>}
        </span>
      )}
      {(clipped || open) && (
        <button type="button" className="morebtn" aria-expanded={open} onClick={toggle}>
          {open ? "Show less" : "Show more"}
        </button>
      )}
    </div>
  );
}
const isNum = (def: unknown) => (def as { meta?: { num?: boolean } }).meta?.num ?? false;

export default function ContextList({
  nodes,
  latest,
  plan,
  onEdit,
  onEditText,
}: {
  nodes: NodeRow[];
  latest: number;
  plan: Map<string, PlanItem>;
  onEdit: () => void;
  onEditText?: (id: string) => void;
}) {
  const [kind, setKind] = useState("");
  const [q, setQ] = useState("");
  const [showGone, setShowGone] = useState(false);
  const [sorting, setSorting] = useState<SortingState>([]);

  const rows = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return nodes.filter(
      (n) =>
        (showGone || n.status !== "DroppedByAgent") &&
        (!kind || n.kind === kind) &&
        (!needle || n.preview.toLowerCase().includes(needle) || (n.source ?? "").toLowerCase().includes(needle)),
    );
  }, [nodes, kind, q, showGone]);

  const columns = useMemo(
    () => [
      col.accessor("position", { header: "#", cell: (c) => c.getValue() + 1 }),
      col.accessor("kind", {
        header: "Kind",
        cell: (c) => <span className={`badge k-${c.getValue()}`}>{c.getValue()}</span>,
      }),
      col.display({
        id: "content",
        header: "Content",
        enableSorting: false,
        cell: ({ row: { original: n } }) => <ContentCell n={n} />,
      }),
      col.accessor("tokens", { header: "Tokens", cell: (c) => fmtTokens(c.getValue()), meta: { num: true } }),
      col.accessor("first_seen_turn", {
        header: "Seen",
        cell: (c) => <span className="nowrap">{`t${c.getValue() + 1}–t${c.row.original.last_seen_turn + 1}`}</span>,
      }),
      col.display({
        id: "plan",
        header: "Plan",
        enableSorting: false,
        cell: ({ row: { original: n } }) => {
          const it = plan.get(n.id);
          return it ? (
            <span className={`dec d-${it.decision}`} title={it.reason}>
              {it.decision}
            </span>
          ) : (
            <span className="muted">—</span>
          );
        },
      }),
      col.accessor("score", { header: "Score", cell: (c) => (plan.get(c.row.original.id)?.score ?? c.getValue()).toFixed(2), meta: { num: true } }),
      col.display({
        id: "controls",
        header: "Controls",
        enableSorting: false,
        cell: ({ row: { original: n } }) => (n.status === "DroppedByAgent" ? null : <Controls n={n} item={plan.get(n.id)} onEdit={onEdit} onEditText={onEditText} />),
      }),
      col.accessor("status", {
        header: "Status",
        cell: (c) => (
          <span className={`status s-${c.getValue()}`}>
            {c.getValue() === "DroppedByAgent" ? "dropped by agent" : c.getValue().toLowerCase()}
          </span>
        ),
      }),
    ],
    [plan, onEdit, onEditText],
  );

  const table = useReactTable({
    data: rows,
    columns,
    state: { sorting },
    onSortingChange: setSorting,
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    getRowId: (n) => n.id,
  });

  return (
    <>
      <div className="filters">
        <select value={kind} onChange={(e) => setKind(e.target.value)} aria-label="Filter by kind">
          <option value="">All kinds</option>
          {KINDS.map((k) => (
            <option key={k}>{k}</option>
          ))}
        </select>
        <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search content or source…" />
        <label>
          <input type="checkbox" checked={showGone} onChange={(e) => setShowGone(e.target.checked)} /> show nodes the
          agent dropped
        </label>
        <span className="muted">{rows.length} shown</span>
      </div>
      <div className="tablewrap">
      <table className="grid">
        <thead>
          {table.getHeaderGroups().map((hg) => (
            <tr key={hg.id}>
              {hg.headers.map((h) => (
                <th
                  key={h.id}
                  className={isNum(h.column.columnDef) ? "num" : ""}
                  onClick={h.column.getToggleSortingHandler()}
                  style={{ cursor: h.column.getCanSort() ? "pointer" : "default" }}
                >
                  {flexRender(h.column.columnDef.header, h.getContext())}
                  {{ asc: " ▲", desc: " ▼" }[h.column.getIsSorted() as string] ?? ""}
                </th>
              ))}
            </tr>
          ))}
        </thead>
        <tbody>
          {table.getRowModel().rows.map((r) => (
            <tr
              key={r.id}
              className={r.original.last_seen_turn === latest && r.original.status !== "DroppedByAgent" ? "" : "gone"}
            >
              {r.getVisibleCells().map((c) => (
                <td key={c.id} className={isNum(c.column.columnDef) ? "num" : ""}>
                  {flexRender(c.column.columnDef.cell, c.getContext())}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      </div>
    </>
  );
}
