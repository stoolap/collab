import { Fragment, useCallback, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type KeyboardEvent, type ReactNode } from "react";
import { object, type Node } from "../../engine";
import { localButton, number, text, type NodeView } from "../common";
import { opener, returnFocus } from "../input/return-focus";
import { useStore } from "../view";
import { short } from "./chart";
import { Icon, pixelMark } from "./symbols";
import { ProseLink, spans } from "./text";

const tabs = ["Overview", "Members", "Activity"] as const;
const identity = (node: Node | undefined) => node;
// Usage owns modal keys, including Tab, at its root.
const usageButton = (click: () => void) => ({ ...localButton(click), onKeyDown: undefined });

// Take just the immediate rows of the limits and members sections. A chart
// or a stream update must not sort the members or redraw the limit strip.
function useRows(sections: readonly string[]) {
  const store = useStore();
  const subscribe = useCallback((notify: () => void) => store.subscribeFrames(delta => {
    if (!delta || delta.reset || delta.changes.some(change => sections.some(id => change.id === id || change.id.startsWith(`${id}.`)))) notify();
  }), [store, sections]);
  const snapshot = useMemo(() => {
    let rows: Node[] = [];
    return () => {
      const next = sections.flatMap(id => store.node(id)?.children ?? []).map(store.node).filter(node => node !== undefined);
      if (rows.length !== next.length || next.some((node, i) => node !== rows[i])) rows = next;
      return rows;
    };
  }, [store, sections]);
  return useSyncExternalStore(subscribe, snapshot);
}

function Limit({ row, limit, child, useNodeValue }: Pick<NodeView, "child" | "useNodeValue"> & { row: Node; limit: Record<string, unknown> }) {
  const meter = useNodeValue(row.children[1] ?? "", identity);
  const provider = text(limit.provider);
  const used = number(meter?.props.value);
  return <div className="cb-usage-limit" data-id={row.id} data-role={text(row.props.role)} data-provider={provider}>
    <div className="cb-usage-limit-caption">
      <span><i aria-hidden="true" />{provider} · {text(limit.window)}</span>
      <span>{used !== undefined && <strong>{Math.round(used * 100)}%</strong>}{text(limit.reset) && <> · {text(limit.reset)}</>}</span>
    </div>
    {meter && child(meter.id)}
  </div>;
}

function membersOf(rows: readonly Node[]) {
  return rows.flatMap(row => {
    const member = row.props.usageMember;
    if (!object(member)) return [];
    const raw = Array.isArray(member.tokens) ? member.tokens : [];
    const tokens = [number(raw[0]), number(raw[1]), number(raw[2])];
    return [{ row, member, tokens, total: (tokens[0] ?? 0) + (tokens[2] ?? 0) }];
  });
}

function MemberTable({ members, counts, list, child }: { members: ReturnType<typeof membersOf>; counts?: Node; list: string; child: NodeView["child"] }) {
  const store = useStore();
  return <table className="cb-usage-members">
    <thead><tr>{["Member", "Context", "Route", "In", "Cached", "Out"].map(label => <th key={label} scope="col">{label}</th>)}</tr></thead>
    <tbody>{members.map(({ row, member, tokens }) => {
      const expanded = member.expanded === true;
      const toggle = () => {
        if (store.canAct(row.id)) store.emit({ ev: "select", id: list, item: row.id });
      };
      const share = number(member.contextShare);
      const name = <>{object(member.mark) && pixelMark(member.mark)}<span>{spans(row.props.label)}</span></>;
      return <Fragment key={row.id}>
        <tr data-id={row.id} data-expandable={member.expandable === true || undefined}
          onClick={member.expandable === true ? toggle : undefined}>
          <td className="cb-usage-member-name">
            {member.expandable === true ? <button type="button" className="cb-usage-member-button" aria-expanded={expanded} {...usageButton(toggle)}>
              {name}<Icon name={expanded ? "chevron-down" : "chevron-right"} />
            </button> : <span className="cb-usage-member-button">{name}</span>}
            <div className="cb-usage-reported">{spans(row.props.value)}</div>
          </td>
          <td className="cb-usage-member-context">
            {share !== undefined && <span className="cb-usage-mini" aria-hidden="true" style={{ "--share": Math.min(share, 1) } as CSSProperties} />}
            {text(member.context)}
          </td>
          <td className="cb-usage-member-route"><span>{text(member.route)}</span>{member.apiEstimate === true && <small>OpenAI API estimate</small>}</td>
          {tokens.map((count, i) => <td className="cb-usage-member-token" key={i}>
            <span className="cb-usage-token-label" aria-hidden="true">{["In", "Cached", "Out"][i]}</span>
            {count === undefined ? "—" : short(count)}
          </td>)}
        </tr>
        {expanded && counts && <tr className="cb-usage-member-counts"><td colSpan={6}>{child(counts.id)}</td></tr>}
      </Fragment>;
    })}</tbody>
  </table>;
}

export function Usage({ node, child, useNodeValue, title, close, onClose }: Pick<NodeView, "node" | "child" | "useNodeValue"> & {
  title: ReactNode; close: ReactNode; onClose(): void;
}) {
  const store = useStore();
  const [tab, setTab] = useState<(typeof tabs)[number]>("Overview");
  const root = useRef<HTMLDivElement>(null);
  const sectionIds = useMemo(() => node.children.filter(id => id.startsWith(`${node.id}.limits-`)), [node.children, node.id]);
  const list = `${node.id}.members`;
  const rowIds = useMemo(() => [list], [list]);
  const usageRows = useRows(sectionIds);
  const memberRows = useRows(rowIds);
  const notes = usageRows.filter(row => !object(row.props.usageLimit));
  const limits = usageRows.flatMap(row => object(row.props.usageLimit) ? [{ row, limit: row.props.usageLimit }] : []);
  const members = useMemo(() => membersOf(memberRows), [memberRows]);
  const topMembers = tab === "Overview" ? members.filter(member => member.total > 0).sort((a, b) => b.total - a.total).slice(0, 4) : [];
  const counts = memberRows.find(row => row.id === `${list}.counts`);
  const draw = (key: string) => {
    const id = `${node.id}.${key}`;
    return node.children.includes(id) ? child(id) : null;
  };
  const tabId = (name: string) => `${node.id}.tab-${name}`;
  const panel = useRef<HTMLDivElement>(null);
  const focusTab = (next: (typeof tabs)[number]) => {
    setTab(next);
    root.current?.querySelector<HTMLElement>(`[data-usage-tab="${next}"]`)?.focus();
  };
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const from = opener((el.getRootNode() as ShadowRoot).activeElement);
    el.querySelector<HTMLElement>('[aria-selected="true"]')?.focus({ preventScroll: true });
    return () => returnFocus(from, el, store.keys, el);
  }, [store]);
  const onKey = (event: KeyboardEvent) => {
    const { key, target, shiftKey, currentTarget } = event;
    event.stopPropagation();
    if (key === "Escape") { event.preventDefault(); onClose(); return; }
    if (key !== "Tab" || !panel.current) return;
    const stops = [...currentTarget.querySelectorAll<HTMLElement>('button:not(:disabled), a[href], [tabindex="0"]')]
      .filter(el => el.tabIndex >= 0);
    const order = [stops[0], ...stops.filter(el => panel.current?.contains(el)),
      ...stops.slice(1).filter(el => !panel.current?.contains(el))];
    const index = order.indexOf(target as HTMLElement);
    if (index < 0) return;
    event.preventDefault();
    order[(index + (shiftKey ? order.length - 1 : 1)) % order.length]?.focus();
  };

  return <div className="cb-usage" ref={root} onKeyDown={onKey}>
    <div className="cb-ov-head cb-usage-head">
      {title}
      <div role="tablist" aria-label="Usage sections" className="cb-usage-tabs" onKeyDown={event => {
        const { key } = event;
        const at = tabs.indexOf(tab);
        const next = key === "ArrowLeft" ? (at + tabs.length - 1) % tabs.length : key === "ArrowRight" ? (at + 1) % tabs.length :
          key === "Home" ? 0 : key === "End" ? tabs.length - 1 : undefined;
        if (next === undefined) return;
        event.preventDefault(); event.stopPropagation(); focusTab(tabs[next]);
      }}>
        {tabs.map(name => <button key={name} type="button" id={tabId(name)} role="tab" data-usage-tab={name} aria-selected={tab === name}
          aria-controls={`${tabId(name)}-panel`} tabIndex={tab === name ? 0 : -1} {...usageButton(() => setTab(name))}>{name}</button>)}
      </div>
      <div className="cb-usage-plan">
        {draw("manage-usage")}
        <ProseLink href="https://claude.ai/settings/usage">Manage Claude usage</ProseLink>
      </div>{close}
    </div>
    {limits.length > 0 && <div className="cb-usage-limits" role="group" aria-label="Provider limits">
      {limits.map(({ row, limit }) => <Limit key={row.id} row={row} limit={limit} child={child} useNodeValue={useNodeValue} />)}
    </div>}
    {tabs.map(name => <div key={name} ref={name === tab ? panel : undefined} className="cb-ov-body cb-usage-body" id={`${tabId(name)}-panel`}
      role="tabpanel" aria-labelledby={tabId(name)} tabIndex={name === tab ? 0 : -1} hidden={name !== tab}>
      {name !== tab ? null : name === "Overview" ? <>
        {draw("stats")}{draw("usage-scope")}
        {notes.some(row => !row.id.endsWith(".heading")) && <div className="cb-usage-notes">
          {sectionIds.map(id => {
            const lines = notes.filter(row => row.parent === id);
            return lines.length > 1 && <div key={id}>{lines.map(row => child(row.id))}</div>;
          })}
        </div>}
        <div className="cb-usage-cost">{draw("days")}{draw("merges")}</div>
        {members.length > 0 && <section className="cb-usage-card" aria-label="Top members">
          <div className="cb-usage-top"><strong>Top members</strong><span>by recorded tokens</span>
            <button type="button" {...usageButton(() => focusTab("Members"))}>All {members.length} members →</button>
          </div>
          {topMembers.length ? <MemberTable members={topMembers} counts={counts} list={list} child={child} /> :
            <span className="cb-usage-reported">No recorded tokens yet</span>}
        </section>}
      </> : name === "Members" ? <>
        {node.children.includes(`${node.id}.contexts`) && <section className="cb-usage-card cb-usage-context" aria-label="Context history">
          {draw("context-legend")}{draw("contexts")}
        </section>}
        <div className="cb-usage-card"><MemberTable members={members} counts={counts} list={list} child={child} /></div>
      </> : draw("activity-calendar")}
    </div>)}
  </div>;
}
