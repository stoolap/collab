import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ComponentPropsWithoutRef, type CSSProperties, type MouseEvent, type ReactNode } from "react";
import { object } from "../../engine";
import { attrsFor, byData, localButton, number, plain, text, type NodeView, type Renderer } from "../common";
import { opener, returnFocus, type Opener } from "../input/return-focus";
import { useStore } from "../view";
import { clamp01, useNow } from "./motion";
import { Scroll } from "./panes";
import { AwardStar, Icon } from "./symbols";
import { useTrayChildren } from "./tray";
import { EmptyTaskStrip } from "./work";

type Card = ReturnType<typeof useTrayChildren>["cards"][number];
const empty = { first: 0, last: Infinity };
const statusName = { failed: "failed", running: "working", done: "idle", queued: "not started", stopped: "stopped" } as const;
const statusText = (card: Pick<Card, "waiting" | "status">) => card.waiting ? "waiting for you" : statusName[card.status];
const urgentMember = (cards: Card[]) => cards.find(card => card.status === "failed") ?? cards.find(card => card.waiting);
const part = (card: Pick<Card, "id">, key: string) => `${card.id}.${key}`;

function Capsule({ card, child, useNodeValue, star, ...attrs }: Pick<NodeView, "child" | "useNodeValue"> &
  ComponentPropsWithoutRef<"button"> & { card: Card; star: boolean }) {
  const value = useNodeValue(part(card, "meta.stats"), node => number(node?.props.value));
  const name = `@${card.ref}, ${statusText(card)}${value === undefined ? "" : `, context ${Math.round(value * 100)}%`}` +
    (star ? ", member of the day" : "") + (card.watched ? ", stream shows only this member" : "");
  return <button {...attrs} className="cb-member-capsule" type="button" data-member={card.ref} data-status={card.status}
    data-waiting={card.waiting || undefined} data-watched={card.watched || undefined} aria-label={name}>
    <span className="cb-member-avatar">{child(part(card, "avatar"))}{star && <AwardStar className="cb-member-star" />}</span>
    <span className="cb-member-name">{card.ref}</span>
    <span className="cb-member-meter" aria-hidden="true" data-warn={(value ?? 0) >= .7 || undefined} data-error={(value ?? 0) >= .9 || undefined}>
      <i style={{ "--cb-member-share": Math.min(1, value ?? 0) } as CSSProperties} /></span>
  </button>;
}

const percent = (share: number) => `${Math.round(share * 100)}%`;
const shortCount = (value: number) => value < 1000 ? String(value)
  : value < 1_000_000 ? `${Math.round(value / 100) / 10}k` : `${Math.round(value / 100_000) / 10}m`;

function DetailRow({ icon, label, children, value }: { icon: string; label?: string; children?: ReactNode; value?: ReactNode }) {
  return <div className="cb-member-detail-row">
    <span className="cb-member-row-mark" aria-hidden="true"><Icon name={icon} /></span>
    <span className="cb-member-row-label">{label && <strong>{label}</strong>}{children}</span>
    {value !== undefined && <span className="cb-member-row-value">{value}</span>}
  </div>;
}

function Gauge({ label, icon, share, cache, children }: { label: string; icon: string; share?: number; cache?: "warm" | "cold"; children: ReactNode }) {
  return <DetailRow label={label} icon={icon} value={children}>{share === undefined ? null :
    <span className="cb-member-detail-meter" aria-hidden="true" data-cache={cache} style={{ "--cb-member-share": clamp01(share) } as CSSProperties}><i /></span>}
  </DetailRow>;
}

function CacheGauge({ cache }: { cache: Record<string, unknown> }) {
  const expiresAt = number(cache.expiresAt), ttl = number(cache.ttlSeconds);
  const now = useNow(at => {
    if (expiresAt === undefined) return;
    const left = expiresAt * 1000 - at;
    return left > 0 ? left % 60_000 || 60_000 : undefined;
  }, () => expiresAt);
  const left = expiresAt === undefined ? undefined : Math.max(0, expiresAt - now / 1000);
  const share = number(cache.share) ?? (left !== undefined && ttl ? left / ttl : undefined);
  // A warm cache lives out its time or reads a share of the input; any other is cold and its track is empty.
  const warm = left === undefined ? cache.state === "cached" && (share ?? 0) > 0 : left > 0;
  const resend = number(cache.resend);
  const cold = resend ? `cold · re-sends ~${Math.ceil(resend / 1000)}k` : "cold";
  return <Gauge label="Cache" icon="clock" share={warm || cache.state === "cached" ? share : 0} cache={warm ? "warm" : "cold"}>
    {cache.state === "cached" ? <>cached {share === undefined ? "" : percent(share)}</> : warm ? <>warm {Math.ceil((left ?? 0) / 60)}m left</> : cold}
  </Gauge>;
}

const effortLevels = ["minimal", "low", "medium", "high", "xhigh", "max"];

// The tooltip opens under its icon, centred on it, and shifts only as far as keeps it inside the card.
function placeTip(button: HTMLElement) {
  const tip = button.querySelector<HTMLElement>(".cb-rail-tip"), card = button.closest(".cb-member-detail, .cb-member-sheet");
  if (!tip || !card) return;
  const edge = card.getBoundingClientRect(), own = button.getBoundingClientRect(), width = tip.offsetWidth;
  const centred = own.left + own.width / 2 - width / 2;
  const left = Math.max(edge.left, Math.min(centred, edge.right - width));
  tip.style.setProperty("--cb-member-tip-shift", `${left - centred}px`);
}

function DetailAction({ icon, label, onClick, stop, pressed }: { icon: string; label: string; onClick: (event: MouseEvent<HTMLButtonElement>) => void; stop?: boolean; pressed?: boolean }) {
  return <button type="button" aria-label={label} aria-pressed={pressed} data-stop={stop || undefined} onClick={onClick}
    onPointerEnter={event => placeTip(event.currentTarget)} onFocus={event => placeTip(event.currentTarget)}>
    <Icon name={icon} /><span className="cb-rail-tip" role="tooltip">{label}</span>
  </button>;
}

function HistoryRow({ id, child, useNodeValue }: Pick<NodeView, "child" | "useNodeValue"> & { id: string }) {
  const state = useNodeValue(id, node => text(node?.props.state));
  const tool = useNodeValue(`${id}.tool`, node => plain(node?.props.text));
  const argument = useNodeValue(`${id}.text`, node => plain(node?.props.text));
  const lineEnd = argument.search(/[\r\n]/);
  return <div data-role="collab.view.tray.ev" data-state={state} title={argument || undefined}>
    {tool ? child(`${id}.tool`) : <span data-role="collab.view.tray.ev.tool" data-thinking="">Thinking</span>}
    <span data-role="collab.view.tray.ev.text">{lineEnd < 0 ? argument : `${argument.slice(0, lineEnd)}…`}</span>
    {child(`${id}.time`)}
  </div>;
}

function MemberDetails({ card, detailId, popup, session, child, useNodeValue, actions, honour }: Pick<NodeView, "child" | "useNodeValue"> &
  { card: Card; detailId?: string; popup?: boolean; session?: string; actions: ReactNode; honour?: ReactNode }) {
  const role = useNodeValue(part(card, "head"), (node, lookup) => node?.children.find(id => lookup(id)?.props.role === "collab.view.tray.role"));
  const elapsed = useNodeValue(part(card, "head.time"), node => node?.id);
  const model = useNodeValue(part(card, "meta.runs"), node => text(node?.props.title));
  const stats = useNodeValue(part(card, "meta.stats"), node => number(node?.props.value) ?? plain(node?.props.text));
  const context = number(stats);
  const effort = useNodeValue(part(card, "meta.effort"), node => text(node?.props.level));
  const doing = useNodeValue(part(card, "doing.call"), node => {
    const value = node?.props.text;
    // The tray appends its cache summary as a second span. This card has a separate gauge.
    return plain(Array.isArray(value) ? value.slice(0, 1) : value);
  });
  const plan = useNodeValue(part(card, "plan.plan"), node => node?.id);
  const failure = useNodeValue(part(card, "why"), node => node?.id);
  const detail = useNodeValue(detailId ?? "", node => object(node?.props.detail) ? node.props.detail : undefined);
  const history = useNodeValue(popup && detailId ? `${detailId}.tail` : "", node => node?.children);
  const task = object(detail?.task) ? detail.task : undefined;
  const branch = object(detail?.branch) ? detail.branch : undefined;
  const usage = object(detail?.context) ? detail.context : undefined;
  const cache = object(detail?.cache) ? detail.cache : undefined;
  const used = number(usage?.used), limit = number(usage?.limit);
  const cost = number(detail?.cost), overBudget = number(task?.overBudget), calls = number(detail?.calls);
  const title = text(task?.title);
  // The plan reads "2/3 · Compare the headers": the step goes to the Task heading, its words under the task.
  const planText = useNodeValue(part(card, "plan.plan"), node => plain(node?.props.text));
  const [, step, stepName] = /^(\d+\/\d+)(?: · (.*))?$/s.exec(planText) ?? [];
  // What the member does now, in one line: "thinking", "Bash cargo test", "waiting for you · plan approval".
  // The task's title is drawn once, in the Task section.
  const said = doing && doing !== title && !(card.waiting && doing === "asks you") ? doing : undefined;
  const now = card.status === "failed" ? "failed" : card.waiting ? ["waiting for you", said].filter(Boolean).join(" · ")
    : card.status === "running" ? said ?? "working" : statusText(card);
  const gauges = context !== undefined || used !== undefined || !!stats || !!cache || !!effort || !!session;
  const ahead = number(branch?.ahead) ?? 0, behind = number(branch?.behind) ?? 0;
  return <>
    <div className="cb-member-detail-head">
      <div className="cb-member-detail-member">
        <span className="cb-member-detail-avatar">{child(part(card, "avatar"))}</span>
        <div className="cb-member-detail-identity">
          <div className="cb-member-detail-title"><strong>@{card.ref}</strong>{role && child(role)}{model && <span className="cb-member-model" title={model}>· {model}</span>}</div>
          <div className="cb-member-detail-status">{now}{elapsed && <> · {child(elapsed)}</>}</div>
        </div>
      </div>
      {actions}
    </div>
    <div className="cb-member-detail-body">
      {honour}
      {failure && <div className="cb-member-detail-section"><DetailRow icon="warn">{child(failure)}</DetailRow></div>}
      {gauges && <div className="cb-member-detail-section">
        {(context !== undefined || used !== undefined) && <Gauge label="Context" icon="gauge" share={context}>
          {[context === undefined ? "" : percent(context), used === undefined ? "" : `${shortCount(used)}${limit ? ` of ${shortCount(limit)}` : " tokens"}`]
            .filter(Boolean).join(" · ")}
        </Gauge>}
        {context === undefined && used === undefined && stats && <DetailRow label="Context" icon="gauge" value={stats} />}
        {cache && <CacheGauge cache={cache} />}
        {effort && <DetailRow label="Effort" icon="brain" value={effort}><span className="cb-member-effort" aria-hidden="true">
          {effortLevels.map((level, i) => <i key={level} data-lit={i <= effortLevels.indexOf(effort) || effort === "persistent" || undefined} />)}
        </span></DetailRow>}
        {session && <DetailRow label="Session" icon="session"><span className="cb-member-session">{child(`${session}.what`)}{child(`${session}.servers`)}</span></DetailRow>}
      </div>}
      {(task || plan) && <div className="cb-member-detail-section">
        <div className="cb-member-detail-heading"><span>Task</span>{step && <span>Step {step}</span>}</div>
        {task && <DetailRow icon="tasks" label={popup ? `#${text(task.id)}` : undefined} value={overBudget === undefined ? undefined : <span data-over-budget>${overBudget.toFixed(2)} over budget</span>}>
          {popup ? title : <span className="cb-member-task-title" title={title}><strong>#{text(task.id)}</strong>{title}</span>}
        </DetailRow>}
        {plan && (step ? stepName && <DetailRow icon="plan">{stepName}</DetailRow> : <DetailRow icon="plan">{child(plan)}</DetailRow>)}
      </div>}
      {popup && (history?.length || !detailId) && <div className="cb-member-detail-section">
        <div className="cb-member-detail-heading"><span>Recent activity</span>{!!calls && <span>{calls} {calls === 1 ? "call" : "calls"}</span>}</div>
        {history?.length ? <div className="cb-member-history" data-role="collab.view.tray.tail">
          {history.map(id => <HistoryRow key={id} id={id} child={child} useNodeValue={useNodeValue} />)}
        </div> : <div className="cb-member-history" aria-label="Loading tool history" role="status">
          {[0, 1, 2].map(row => <div className="cb-member-history-placeholder" key={row} aria-hidden="true"><i /><i /><i /></div>)}
        </div>}
      </div>}
    </div>
    {(cost !== undefined || branch) && <div className="cb-member-detail-foot">
      {branch && <span className="cb-member-branch"><span aria-hidden="true"><Icon name="git-branch" /></span>{text(branch.name)}{ahead || behind ? ` · ${ahead} ahead, ${behind} behind` : " · up to date"}</span>}
      {cost !== undefined && <span>${cost.toFixed(2)}</span>}
    </div>}
  </>;
}

function MemberSheet({ node, attrs, child, useNodeValue, emit, canAct }: NodeView) {
  const root = useRef<HTMLDivElement>(null), leadRef = useRef<HTMLDivElement>(null);
  const [short, setShort] = useState(false);
  useLayoutEffect(() => {
    const panel = root.current, lead = leadRef.current;
    if (!panel || !lead) return;
    const measure = () => setShort(panel.clientHeight < Math.max(560, lead.offsetHeight + 160));
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(panel);
    observer.observe(lead);
    return () => observer.disconnect();
  }, [short]);
  const store = useStore();
  const id = text(node.props.memberCard) ?? "";
  const ids = useMemo(() => [id], [id]);
  const { cards: [card] } = useTrayChildren(store, ids);
  const streamId = `${node.id}.stream`;
  const stream = useNodeValue(streamId, item => item);
  const session = node.children.find(id => id === `${node.id}.session`);
  const act = (action: string) => { if (canAct()) emit({ ev: "action", act: action }); };
  const lead = <div className="cb-member-sheet-lead" ref={leadRef}>
    {card && <MemberDetails card={card} detailId={node.id} session={session} child={child} useNodeValue={useNodeValue}
      actions={<div className="cb-member-actions">
        {card.status === "running" && <>
          <DetailAction icon="steer" label={`Steer @${card.ref}'s current turn`} onClick={() => act("steer")} />
          <DetailAction icon="square" label={`Stop @${card.ref}'s current turn`} onClick={() => act("stop")} stop />
        </>}
        <DetailAction icon="x" label="Close" onClick={() => act("close")} />
      </div>} />}
    <h2 className="cb-member-detail-heading cb-member-activity">Activity</h2>
  </div>;
  return <div {...attrs} ref={root} className="cb-member-sheet" data-status={card?.status} data-waiting={card?.waiting || undefined}>
    {!short && lead}
    {stream && <Scroll node={stream} attrs={attrsFor(stream, true)} children={stream.children.map(child)}
      emit={event => emit({ ...event, id: streamId })} lead={short ? lead : undefined} />}
  </div>;
}

function MemberBar({ node, child, useNodeValue, canAct, emit, openSwitcher }: NodeView & { openSwitcher?: () => void }) {
  const store = useStore();
  const memberOfDay = object(node.props.memberOfDay) ? node.props.memberOfDay : undefined;
  const winner = object(memberOfDay?.today) ? memberOfDay.today : undefined;
  const dayEnabled = !!memberOfDay;
  const { cards, peek } = useTrayChildren(store, node.children);
  const checklist = node.children.find(id => store.node(id)?.kind === "checklist");
  const bar = useRef<HTMLElement>(null), strip = useRef<HTMLDivElement>(null), row = useRef<HTMLDivElement>(null);
  const detail = useRef<HTMLDivElement>(null), anchor = useRef<HTMLButtonElement>(null), from = useRef<Opener>(null);
  const sheetOpen = useNodeValue("layer.member", node => !!node);
  const sheetFrom = useRef<Opener>(null), restoring = useRef(false);
  useLayoutEffect(() => {
    if (sheetOpen || !sheetFrom.current || !bar.current) return;
    restoring.current = true;
    returnFocus(sheetFrom.current, bar.current, store.keys);
    restoring.current = false;
    sheetFrom.current = null;
  }, [sheetOpen, store]);
  const [open, setOpen] = useState<{ member: string; via: "hover" | "focus" | "press" }>();
  const [range, setRange] = useState(empty);
  const delay = useRef<number>(undefined), leave = useRef<number>(undefined);
  const requested = useRef("");
  const focusDetail = useRef(false);
  const detailId = useId();
  const wire = useRef({ canAct, emit });
  useLayoutEffect(() => { wire.current = { canAct, emit }; }, [canAct, emit]);
  useEffect(() => {
    if (!dayEnabled) return;
    let timer: number;
    const sendDay = () => {
      const now = new Date();
      const midnight = (offset: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset).getTime();
      const tomorrow = midnight(1);
      if (wire.current.canAct()) wire.current.emit({ ev: "action", act: "performance-day", value: { yesterday: midnight(-1), today: midnight(0), tomorrow } });
      timer = window.setTimeout(() => {
        sendDay();
        window.dispatchEvent(new Event("performance-day"));
      }, tomorrow - now.getTime());
    };
    sendDay();
    return () => window.clearTimeout(timer);
  }, [dayEnabled]);
  // Mark the Reader for the bar's layout. A `:has()` selector here restyled the whole Reader on each key in the file editor.
  useLayoutEffect(() => {
    const layer = bar.current?.parentElement, reader = layer?.parentElement;
    if (!layer?.classList.contains("cb-layer") || !reader?.classList.contains("cb-reader")) return;
    reader.setAttribute("data-member-bar", "");
    return () => reader.removeAttribute("data-member-bar");
  }, []);
  const act =(act: string, value: string) => {
    if (wire.current.canAct()) wire.current.emit({ ev: "action", act, value });
  };
  const request = (member: string) => {
    if (requested.current === member) return;
    requested.current = member;
    act("tray.peek", member);
  };
  const close = () => {
    window.clearTimeout(delay.current);
    window.clearTimeout(leave.current);
    focusDetail.current = false;
    anchor.current = null;
    setOpen(undefined);
    request("");
  };
  const leaveHover = () => {
    if (open?.via !== "hover") return;
    window.clearTimeout(leave.current);
    leave.current = window.setTimeout(close, 160);
  };
  const show = (button: HTMLButtonElement, member: string, via: NonNullable<typeof open>["via"]) => {
    window.clearTimeout(leave.current);
    window.clearTimeout(delay.current);
    anchor.current = button;
    from.current = opener(button);
    if (via === "hover") delay.current = window.setTimeout(() => request(member), 150);
    else request(member);
    setOpen({ member, via });
  };
  const card = cards.find(card => card.ref === open?.member);
  useLayoutEffect(() => {
    if (open && !card) close();
  }, [open, card?.ref]);
  const receipt = text(node.props.peek);
  useLayoutEffect(() => {
    if (!receipt || !row.current) return;
    const button = byData(row.current, "member", receipt);
    if (!(button instanceof HTMLButtonElement)) return;
    button.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    requested.current = receipt;
    show(button, receipt, "press");
  }, [receipt]);
  const place = () => {
    if (!bar.current || !detail.current || !anchor.current) return;
    const frame = bar.current.getBoundingClientRect(), target = anchor.current.getBoundingClientRect();
    detail.current.style.setProperty("--cb-member-detail-anchor", `${target.left - frame.left}px`);
  };
  const measure = () => {
    const viewport = strip.current, track = row.current;
    if (!viewport || !track) return;
    const { scrollLeft, scrollWidth, clientWidth } = viewport;
    const kids = Array.from(track.children) as HTMLElement[];
    const visibleLeft = scrollLeft < 1 ? 0 : kids.findIndex(el => el.offsetLeft >= scrollLeft - 1);
    const first = visibleLeft < 0 ? kids.length : visibleLeft;
    const hiddenRight = scrollLeft + clientWidth < scrollWidth - 1 ? kids.findIndex(el => el.offsetLeft + el.offsetWidth > scrollLeft + clientWidth + 1) : -1;
    const last = hiddenRight < 0 ? Infinity : hiddenRight;
    setRange(previous => previous.first === first && previous.last === last ? previous : { first, last });
    place();
  };
  useLayoutEffect(() => {
    if (typeof ResizeObserver === "undefined") return;
    const sizes = new ResizeObserver(measure);
    for (const el of [strip.current, row.current, bar.current]) if (el) sizes.observe(el);
    return () => sizes.disconnect();
  }, []);
  useLayoutEffect(() => {
    if (!card) return;
    place();
    if (focusDetail.current) {
      focusDetail.current = false;
      detail.current?.querySelector("button")?.focus({ preventScroll: true });
    }
  }, [open]);
  useEffect(() => () => {
    window.clearTimeout(delay.current);
    window.clearTimeout(leave.current);
  }, []);
  const moreLeft = range.first > 0, moreRight = range.last < cards.length;
  const overflowing = moreLeft || moreRight;
  useEffect(() => {
    const viewport = strip.current;
    if (!viewport || !overflowing) return;
    const wheel = (event: WheelEvent) => {
      const { deltaMode, deltaX, deltaY } = event;
      if (event.defaultPrevented || event.ctrlKey || event.shiftKey || deltaX || !deltaY) return;
      const { scrollLeft, clientWidth, scrollWidth } = viewport;
      if (deltaY < 0 ? scrollLeft <= 1 : scrollLeft + clientWidth >= scrollWidth - 1) return;
      const unit = deltaMode === WheelEvent.DOM_DELTA_PAGE ? clientWidth
        : deltaMode === WheelEvent.DOM_DELTA_LINE ? parseFloat(getComputedStyle(viewport).lineHeight) : 1;
      event.preventDefault();
      viewport.scrollBy({ left: deltaY * unit });
    };
    viewport.addEventListener("wheel", wheel, { passive: false });
    return () => viewport.removeEventListener("wheel", wheel);
  }, [overflowing]);
  useEffect(() => {
    const el = bar.current, surface = el?.closest(".cb-surface");
    if (!card || !el || !surface) return;
    const outside = (event: Event) => {
      if (!event.composedPath().some(part => part === detail.current || part === strip.current)) close();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || !event.composedPath().includes(surface)) return;
      event.stopPropagation();
      event.preventDefault();
      if (event.composedPath().includes(el)) returnFocus(from.current, el, store.keys, detail.current);
      close();
    };
    el.ownerDocument.addEventListener("pointerdown", outside, true);
    surface.getRootNode().addEventListener("keydown", escape as EventListener, true);
    return () => {
      el.ownerDocument.removeEventListener("pointerdown", outside, true);
      surface.getRootNode().removeEventListener("keydown", escape as EventListener, true);
    };
  }, [open, card?.ref]);
  useLayoutEffect(() => {
    const section = bar.current, viewport = strip.current;
    if (!section || !viewport) return;
    const doc = section.ownerDocument, win = doc.defaultView;
    const title = section.querySelector<HTMLElement>(".cb-window-title");
    const switcher = section.querySelector<HTMLButtonElement>(".cb-project-switcher");
    const switcherName = switcher?.querySelector("span");
    const regions = [section, viewport.parentElement, viewport, row.current];
    const sync = () => {
      const { windowControls, windowTitle = "" } = doc.documentElement.dataset;
      const enabled = windowControls === "left";
      for (const region of regions) region?.toggleAttribute("data-tauri-drag-region", enabled);
      if (title) {
        title.textContent = windowTitle;
        title.title = windowTitle;
        title.hidden = !!openSwitcher || !windowTitle;
        title.toggleAttribute("data-tauri-drag-region", enabled && !!windowTitle);
      }
      if (switcher && switcherName) {
        switcher.hidden = !windowTitle;
        switcher.title = windowTitle;
        switcherName.textContent = windowTitle;
      }
    };
    sync();
    win?.addEventListener("window-controls-change", sync);
    return () => win?.removeEventListener("window-controls-change", sync);
  }, [openSwitcher]);
  const edgeMark = (edge: "left" | "right", hidden: Card[]) => {
    const member = urgentMember(hidden);
    if (!member) return null;
    const failed = member.status === "failed";
    return <button className="cb-member-edge-mark" type="button" data-edge={edge} data-severity={failed ? "failed" : "waiting"}
      aria-label={failed ? "A hidden member failed" : "A hidden member waits for you"}
      onClick={() => {
        close();
        if (row.current) byData(row.current, "member", member.ref)?.scrollIntoView?.({ block: "nearest", inline: "center" });
      }}><i aria-hidden="true" /></button>;
  };
  const command = (action: string) => {
    if (card) act(action, card.ref);
    close();
  };
  return <section ref={bar} className="cb-member-bar" aria-label="Group activity"
    onPointerUp={event => { if ((event.target as Element).closest("button")) event.stopPropagation(); }}
    onPointerOver={event => {
      if (open?.via === "hover" && (event.target as Element).closest(".cb-checklist, .cb-member-task")) close();
    }}
    onBlur={event => { if (open?.via !== "hover" && !bar.current?.contains(event.relatedTarget)) close(); }}>
    <div className="cb-member-strip-wrap">
      <div ref={strip} className="cb-member-strip" data-more-left={moreLeft || undefined} data-more-right={moreRight || undefined} onScroll={measure}>
        <div ref={row} className="cb-member-row">{cards.map(member => <Capsule key={member.id} card={member} star={winner?.name === member.ref} child={child} useNodeValue={useNodeValue}
          aria-expanded={card === member}
          aria-controls={card === member ? detailId : undefined}
          onPointerEnter={event => { if (event.pointerType === "mouse" && open?.via !== "press") show(event.currentTarget, member.ref, "hover"); }}
          onPointerLeave={leaveHover}
          onFocus={event => {
            if (restoring.current || !event.currentTarget.matches(":focus-visible")) return;
            event.currentTarget.scrollIntoView?.({ block: "nearest", inline: "nearest" });
            show(event.currentTarget, member.ref, "focus");
          }}
          onKeyDown={event => {
            if (event.key !== "ArrowDown") return;
            event.preventDefault();
            event.stopPropagation();
            focusDetail.current = true;
            show(event.currentTarget, member.ref, "press");
          }}
          onClick={event => {
            if (open?.member === member.ref && open.via === "press") close();
            else {
              focusDetail.current = event.detail === 0;
              show(event.currentTarget, member.ref, "press");
            }
          }}
          onDoubleClick={() => {
            act("tray.open", member.ref);
            close();
          }} />)}</div>
      </div>
      {moreLeft && edgeMark("left", cards.slice(0, range.first))}
      {moreRight && edgeMark("right", cards.slice(range.last))}
    </div>
    {checklist ? child(checklist) : <EmptyTaskStrip />}
    <span className="cb-window-title" hidden />
    {openSwitcher && <button className="cb-project-switcher cb-card-link" type="button" aria-label="Switch project" aria-haspopup="menu" hidden
      {...localButton(() => openSwitcher())}><span /><Icon name="chevron-down" /></button>}
    {card && <div ref={detail} className="cb-member-detail" id={detailId} role="group" aria-label={`@${card.ref} details`}
      data-status={card.status} data-waiting={card.waiting || undefined}
      onPointerEnter={() => window.clearTimeout(leave.current)} onPointerLeave={leaveHover}>
      <MemberDetails card={card} popup detailId={peek?.ref === card.ref ? peek.id : undefined} child={child} useNodeValue={useNodeValue}
        honour={winner?.name === card.ref && <div className="cb-member-detail-section cb-member-award">
          <strong><AwardStar />Member of the day</strong>
          <span>{number(winner.firstPass)} of {number(winner.merged)} merges passed their first review today.</span>
          <button type="button" className="cb-link cb-card-link" onClick={() => command("open-performance")}>Open Performance</button>
        </div>}
        actions={<div className="cb-member-actions">
        {card.status === "running" && <DetailAction icon="steer" label={`Steer @${card.ref}'s current turn`} onClick={() => command("agent.steer")} />}
        <DetailAction icon="message" label={`Show only @${card.ref} in the stream`} pressed={card.watched} onClick={() => command("tray.open")} />
        <DetailAction icon="panel-right" label={`Open @${card.ref} in the side panel`} onClick={event => {
          // The action button leaves with the card. The capsule is its persistent keyboard opener.
          if (anchor.current) sheetFrom.current = { el: anchor.current, keyboard: event.currentTarget.matches(":focus-visible") };
          command("tray.sheet");
        }} />
        {card.status === "running" && <DetailAction icon="square" label={`Stop @${card.ref}'s current turn`} onClick={() => command("tray.stop")} stop />}
      </div>} />
    </div>}
  </section>;
}

export const memberBar: Renderer = { props: ["memberOfDay"], View: MemberBar };
export function memberBarWithSwitcher(openSwitcher: () => void): Renderer {
  return { ...memberBar, View: view => <MemberBar {...view} openSwitcher={openSwitcher} /> };
}
export const memberDetailRoles = { "collab.view.member-details": { props: ["memberCard", "detail"], View: MemberSheet } };
