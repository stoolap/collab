import { useEffect, useId, useLayoutEffect, useRef, useState, type ComponentPropsWithoutRef, type CSSProperties } from "react";
import { byData, number, text, type NodeView, type Renderer } from "../common";
import { useStore } from "../view";
import { Icon } from "./symbols";
import { useTrayChildren } from "./tray";

type Card = ReturnType<typeof useTrayChildren>["cards"][number];
const empty = { first: 0, last: Infinity };
const statusName = { failed: "failed", running: "working", done: "idle", queued: "not started", stopped: "stopped" } as const;
const statusText = (card: Card) => card.waiting ? "waiting for you" : statusName[card.status];
const severity = (cards: Card[]) => cards.some(card => card.status === "failed") ? "failed" : cards.some(card => card.waiting) ? "waiting" : undefined;
const part = (card: Card, key: string) => `${card.id}.${key}`;

function Capsule({ card, child, useNodeValue, ...attrs }: Pick<NodeView, "child" | "useNodeValue"> &
  ComponentPropsWithoutRef<"button"> & { card: Card }) {
  const value = useNodeValue(part(card, "meta.stats"), node => number(node?.props.value));
  const name = `@${card.ref}, ${statusText(card)}${value === undefined ? "" : `, context ${Math.round(value * 100)}%`}`;
  return <button {...attrs} className="sf-member-capsule" type="button" data-member={card.ref} data-status={card.status}
    data-waiting={card.waiting || undefined} aria-label={name}>
    <span className="sf-member-avatar">{child(part(card, "avatar"))}</span><span className="sf-member-name">{card.ref}</span>
    <span className="sf-member-meter" aria-hidden="true" data-warn={(value ?? 0) >= .7 || undefined} data-error={(value ?? 0) >= .9 || undefined}>
      <i style={{ "--sf-member-share": Math.min(1, value ?? 0) } as CSSProperties} /></span>
  </button>;
}

function MemberDetails({ card, peek, child, useNodeValue }: Pick<NodeView, "child" | "useNodeValue"> & { card: Card; peek?: string }) {
  const head = useNodeValue(part(card, "head"), node => node?.children);
  const kids = useNodeValue(card.id, node => node?.children);
  return <>
    <div className="sf-member-detail-head">
      <span className="sf-member-detail-avatar">{child(part(card, "avatar"))}</span>
      <div><div className="sf-member-detail-title"><strong>@{card.ref}</strong>
        {head?.filter(id => id !== part(card, "head.dot") && id !== part(card, "head.name")).map(child)}</div>
        <div className="sf-member-detail-status">{statusText(card)}</div></div>
    </div>
    {kids?.filter(id => id !== part(card, "head") && id !== part(card, "avatar")).map(child)}
    <div className="sf-member-history">{peek && child(peek)}</div>
  </>;
}

function MemberBar({ node, child, useNodeValue, canAct, emit }: NodeView) {
  const store = useStore();
  const { cards, peek } = useTrayChildren(store, node.children);
  const checklist = node.children.find(id => store.node(id)?.kind === "checklist");
  const bar = useRef<HTMLElement>(null), strip = useRef<HTMLDivElement>(null), row = useRef<HTMLDivElement>(null);
  const detail = useRef<HTMLDivElement>(null), anchor = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState<{ member: string; via: "hover" | "focus" | "press" }>();
  const [range, setRange] = useState(empty);
  const delay = useRef<number>(undefined), leave = useRef<number>(undefined);
  const requested = useRef("");
  const focusDetail = useRef(false);
  const detailId = useId();
  const wire = useRef({ canAct, emit });
  useLayoutEffect(() => { wire.current = { canAct, emit }; }, [canAct, emit]);
  const act = (act: string, value: string) => {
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
    const x = Math.max(0, Math.min(target.left - frame.left, frame.width - detail.current.offsetWidth));
    detail.current.style.left = `${x}px`;
  };
  const measure = () => {
    const viewport = strip.current, track = row.current;
    if (!viewport || !track) return;
    const { scrollLeft, scrollWidth, clientWidth } = viewport;
    const kids = Array.from(track.children) as HTMLElement[];
    const first = scrollLeft < 1 ? 0 : kids.findIndex(el => el.offsetLeft >= scrollLeft);
    const hiddenRight = scrollLeft + clientWidth < scrollWidth - 1 ? kids.findIndex(el => el.offsetLeft + el.offsetWidth > scrollLeft + clientWidth) : -1;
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
  useEffect(() => {
    const el = bar.current, surface = el?.closest(".sf-surface");
    if (!card || !el || !surface) return;
    const outside = (event: Event) => {
      if (!event.composedPath().some(part => part === detail.current || part === strip.current)) close();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || !event.composedPath().includes(surface)) return;
      event.stopPropagation();
      event.preventDefault();
      if (event.composedPath().includes(el)) anchor.current?.focus({ preventScroll: true });
      close();
    };
    el.ownerDocument.addEventListener("pointerdown", outside, true);
    surface.getRootNode().addEventListener("keydown", escape as EventListener, true);
    return () => {
      el.ownerDocument.removeEventListener("pointerdown", outside, true);
      surface.getRootNode().removeEventListener("keydown", escape as EventListener, true);
    };
  }, [open, card?.ref]);
  const scroll = (direction: -1 | 1) => {
    const viewport = strip.current;
    close();
    viewport?.scrollBy({ left: viewport.clientWidth * .75 * direction });
  };
  const arrow = (direction: "left" | "right", hidden: Card[]) => {
    const urgent = severity(hidden);
    return <button className="sf-member-overflow" type="button" data-direction={direction} data-severity={urgent}
      aria-label={`Scroll members ${direction}`} aria-description={urgent === "failed" ? "A hidden member failed" : urgent === "waiting" ? "A hidden member waits for you" : undefined}
      onClick={() => scroll(direction === "left" ? -1 : 1)}><Icon name="chev" /></button>;
  };
  const command = (action: string) => {
    if (card) act(action, card.ref);
    close();
  };
  return <section ref={bar} className="sf-member-bar" aria-label="Group activity"
    onPointerUp={event => { if ((event.target as Element).closest("button")) event.stopPropagation(); }}
    onPointerOver={event => {
      if (open?.via === "hover" && (event.target as Element).closest(".sf-checklist, .sf-member-task")) close();
    }}
    onBlur={event => { if (open?.via !== "hover" && !bar.current?.contains(event.relatedTarget)) close(); }}>
    <div className="sf-member-strip-wrap">
      <div ref={strip} className="sf-member-strip" onScroll={measure}>
        <div ref={row} className="sf-member-row">{cards.map(member => <Capsule key={member.id} card={member} child={child} useNodeValue={useNodeValue}
          aria-expanded={card === member}
          aria-controls={card === member ? detailId : undefined}
          onPointerEnter={event => { if (event.pointerType === "mouse" && open?.via !== "press") show(event.currentTarget, member.ref, "hover"); }}
          onPointerLeave={leaveHover}
          onFocus={event => { if (event.currentTarget.matches(":focus-visible")) show(event.currentTarget, member.ref, "focus"); }}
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
          }} />)}</div>
      </div>
      {range.first > 0 && arrow("left", cards.slice(0, range.first))}
      {range.last < cards.length && arrow("right", cards.slice(range.last))}
    </div>
    {checklist ? child(checklist) : <span className="sf-member-task" role="group" aria-label="Tasks, 0/0">
      <Icon name="list-checks" /><span className="sf-member-task-bars" /><span className="n">0/0</span></span>}
    {card && <div ref={detail} className="sf-member-detail" id={detailId} role="group" aria-label={`@${card.ref} details`}
      data-status={card.status} data-waiting={card.waiting || undefined}
      onPointerEnter={() => window.clearTimeout(leave.current)} onPointerLeave={leaveHover}>
      <MemberDetails card={card} peek={peek?.ref === card.ref ? peek.id : undefined} child={child} useNodeValue={useNodeValue} />
      <div className="sf-member-actions">
        {card.status === "running" && <><button type="button" onClick={() => command("agent.steer")}>Steer</button>
          <button className="sf-member-stop" type="button" onClick={() => command("tray.stop")}>Stop turn</button></>}
        <button type="button" onClick={() => command("tray.open")}>Open</button>
      </div>
    </div>}
  </section>;
}

export const memberBar: Renderer = { props: [], View: MemberBar };
