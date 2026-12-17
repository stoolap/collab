import type { ReactNode } from "react";
import type { Node } from "../engine";
import { number, text } from "./common";
import "./tape.css";

type Lookup = (id: string) => Node | undefined;
type Span = { node: Node; from: number; to: number };

function children(node: Node, role: string, lookup: Lookup) {
  const matches: Node[] = [];
  for (const id of node.children) {
    const child = lookup(id);
    if (child?.props.role === role) matches.push(child);
  }
  return matches;
}

function spans(node: Node, role: string, now: number, lookup: Lookup) {
  const items: Span[] = [];
  for (const child of children(node, role, lookup)) {
    const from = number(child.props.t0);
    if (from === undefined || from > now) continue;
    const end = number(child.props.t1) ?? now;
    if (end < from) continue;
    items.push({ node: child, from, to: Math.min(end, now) });
  }
  return items;
}

function duration(ms: number) {
  const seconds = Math.floor(ms / 1000);
  const minutes = Math.floor(seconds / 60);
  return minutes ? `${minutes}m ${seconds % 60}s` : `${seconds}s`;
}

function glyph(status: unknown) {
  switch (status) {
    case "failed": return "▲";
    case "queued": return "○";
    case "running": return "●";
    case "done": return "✓";
    case "stopped": return "■";
  }
}

/** The Tape's data-only view. The overlay owns interaction and the cursor. */
export function Tape({ node, lookup, laneId, cursor }: {
  node: Node; lookup: Lookup; laneId?: string; cursor?: number;
}) {
  const start = number(node.props.start) ?? 0;
  const now = Math.max(start, number(node.props.now) ?? start);
  const width = now - start;
  const at = Math.min(now, Math.max(start, cursor ?? now));
  const position = (time: number) => width ? 100 * Math.max(0, Math.min(width, time - start)) / width : 100;
  const lanes = children(node, "omp.tape.lane", lookup);
  const selected = lanes.find(lane => lane.id === laneId) ?? lanes[0];
  let step: Span | undefined;
  const rows: ReactNode[] = [];
  for (const lane of lanes) {
    const track = spans(lane, "omp.tape.span", now, lookup);
    let first = now, last = start;
    const selectedLane = lane === selected;
    const name = text(lane.props.name) ?? text(lane.props.ref);
    const status = text(lane.props.status);
    const blocks: ReactNode[] = [];
    for (const span of track) {
      first = Math.min(first, span.from);
      last = Math.max(last, span.to);
      // A step at the cursor wins. In a gap, use the most recent end.
      if (selectedLane && span.from <= at && (!step ||
        (span.to >= at ? step.to < at || span.from >= step.from : step.to < at && span.to >= step.to))) step = span;
      const left = position(span.from);
      const spanWidth = position(span.to) - left;
      const commands = spans(span.node, "omp.tape.cmd", now, lookup);
      blocks.push(<span key={span.node.id} className="sf-tape-span" data-state={text(span.node.props.state)}
        title={text(span.node.props.label)} style={{ left: `${left}%`, width: `${spanWidth}%` }}>
        {commands.length >= 2 && commands.map(cmd => <i key={cmd.node.id} className="sf-tape-tick" data-state={text(cmd.node.props.state)}
          title={text(cmd.node.props.label)} style={{ left: `${spanWidth ? Math.max(0, Math.min(100, 100 * (position(cmd.from) - left) / spanWidth)) : 0}%` }} />)}
      </span>);
    }
    rows.push(<li key={lane.id} className="sf-tape-row" data-lane={lane.id} data-selected={selectedLane || undefined}>
      <div className="sf-tape-name"><strong><span data-status={status} title={status} role="img" aria-label={status}>{glyph(status)}</span> {name}</strong>
        <small>{text(lane.props.meta) || duration(Math.max(0, last - first))}</small></div>
      <div className="sf-tape-track">{blocks}<span className="sf-tape-cursor" aria-hidden="true" style={{ left: `${position(at)}%` }} /></div>
    </li>);
  }
  const commands = step ? spans(step.node, "omp.tape.cmd", now, lookup) : [];
  const live = at === now && (node.props.follow === true || cursor === undefined);
  return <section className="sf-tape" aria-label="Work Tape">
    <header><strong>Work Tape</strong><span>{live ? "Live" : `+${duration(at - start)}`}</span></header>
    <div className="sf-tape-body">
      <div className="sf-tape-timeline">
        <div className="sf-tape-axis" aria-label="Time axis">{[0, 1, 2, 3, 4].map(i => <span key={i}>{duration(width * i / 4)}</span>)}</div>
        <ul className="sf-tape-lanes" aria-label="Lanes">{rows}</ul>
      </div>
      <aside className="sf-tape-inspector" aria-label="Moment inspector">
        <small>Moment</small>
        <strong>{text(selected?.props.name) ?? text(selected?.props.ref) ?? "No lanes"}</strong>
        {step ? <>
          <p data-state={text(step.node.props.state)}>{text(step.node.props.label)}</p>
          <small>{duration(step.to - step.from)}</small>
          {commands.length >= 2 && <ul aria-label="Commands">{commands.map(({ node: cmd }) => <li key={cmd.id}>
            <span className="sf-tape-command-state" data-state={text(cmd.props.state)}>{text(cmd.props.state)}</span>
            <code>{text(cmd.props.label)}</code>{(number(cmd.props.runs) ?? 0) > 1 && <small>×{number(cmd.props.runs)}</small>}
          </li>)}</ul>}
        </> : selected && <p>No step at this time</p>}
      </aside>
    </div>
  </section>;
}
