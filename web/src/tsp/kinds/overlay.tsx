import { useContext, useLayoutEffect, useRef, type CSSProperties, type RefObject } from "react";
import { object, type Node } from "../../engine";
import { byData, classes, pick, plain, text, type NodeView, type Renderers } from "../common";
import { useStore } from "../view";
import { DiffCounts } from "./diff";
import { useNoticeCover } from "./notices";
import { NarrowRailSwitches, railPanelIcon } from "./rail";
import { ReviewHead, TaskReviewLayout } from "./review";
import { SheetMotion } from "./sheet-motion";
import { spans } from "./text";
import { Icon } from "./symbols";
import { Usage } from "./usage";

/** While `active`, mark the surface's `main` and `dock` as covered by a sheet (`.cb-covered`). */
export function useCover(ref: RefObject<HTMLElement | null>, active: boolean) {
  useLayoutEffect(() => {
    const surface = active ? ref.current?.closest(".cb-surface") : null;
    if (!surface) return;
    const regions = [...surface.querySelectorAll<HTMLElement>(".cb-region.cb-main, .cb-region.cb-dock")];
    const count = (el: HTMLElement, by: number) => {
      const n = Number(el.dataset.covers ?? 0) + by;
      el.dataset.covers = String(n);
      el.classList.toggle("cb-covered", n > 0);
    };
    regions.forEach(el => count(el, 1));
    return () => regions.forEach(el => count(el, -1));
  }, [ref, active]);
}

type Anchor = { caret: boolean; id: string; above: boolean };
function anchorOf(value: unknown): Anchor | undefined {
  if (!object(value)) return;
  const node = text(value.node), caret = text(value.caret);
  if (node) return { caret: false, id: node, above: value.side === "above" };
  if (caret) return { caret: true, id: caret, above: false };
}
const outside = (node: Node) => object(node.props.actions) ? text(node.props.actions.outside) || undefined : undefined;

// Put an anchored card beside its node or caret: on the preferred side when it fits there or that
// side has as much room, else flipped; 8 px inside the layer; its body scrolls when short of room.
function place(root: HTMLElement, card: HTMLElement, anchor: Anchor, field: boolean) {
  const target = byData(root.getRootNode() as ParentNode, "id", anchor.id);
  const at = anchor.caret ? (field ? target?.querySelector(".cb-caret") : null) : target;
  const rect = at?.getBoundingClientRect();
  const lost = !rect || (!rect.width && !rect.height);
  card.classList.toggle("lost", lost);
  if (lost) return;
  card.style.maxHeight = "";
  const layer = root.getBoundingClientRect();
  const width = card.offsetWidth, height = card.offsetHeight;
  const below = rect.bottom - layer.top + 4, aboveEnd = rect.top - layer.top - 4;
  const room = { below: layer.height - below - 8, above: aboveEnd - 8 };
  const [first, second] = anchor.above ? [room.above, room.below] : [room.below, room.above];
  const above = height <= first || first >= second ? anchor.above : !anchor.above;
  const space = Math.max(0, above ? room.above : room.below);
  const shown = Math.min(height, space);
  if (height > space) card.style.maxHeight = `${space}px`;
  const x = rect.left - layer.left - (anchor.caret ? 10 : 0);
  card.style.left = `${Math.max(8, Math.min(x, layer.width - width - 8))}px`;
  card.style.top = `${Math.max(8, above ? aboveEnd - shown : below)}px`;
  card.classList.toggle("above", above);
}

function Overlay({ node, attrs, child, useNodeValue, press, emit }: NodeView) {
  const p = node.props;
  const switches = useContext(NarrowRailSwitches);
  const Notifications = switches?.notificationSwitch, Theme = switches?.themeSwitch;
  const store = useStore();
  const root = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLDivElement>(null);
  const help = p.role === "collab.view.overlay.hotkeys";
  const side = pick(p.side, ["right", "left", "bottom"]);
  const anchor = side ? undefined : anchorOf(p.anchor);
  const fraction = side && typeof p.size === "number" && p.size > 0 && p.size <= 1 ? p.size : undefined;
  const named = pick(p.size, side ? ["sm", "md", "lg"] : ["sm", "md", "lg", "full"]);
  const size = fraction ? undefined : named ?? (anchor ? "sm" : "md");
  const at = side ? "side" : anchor ? (anchor.caret ? "caret" : "node") : pick(p.anchor, ["top", "bottom"]) ?? "center";
  const modal = p.modal === true;
  // A caret anchor counts only on an editor or input.
  const field = useNodeValue(anchor?.id ?? "", target => target?.kind === "editor" || target?.kind === "input");
  useCover(root, p.hidden !== true && (modal || size === "full"));
  useNoticeCover(p.hidden !== true, root);
  useLayoutEffect(() => {
    const el = root.current!;
    if (!anchor) (store.sheets ??= new SheetMotion()).draw(node.id, el, !el.closest(".cb-hidden"), store.sheetMotionReady);
    else store.sheets?.forget(node.id, el);
  });
  useLayoutEffect(() => {
    const el = root.current!;
    return () => store.sheets?.forget(node.id, el);
  }, [store, node.id]);
  useLayoutEffect(() => {
    const strip = help && card.current?.querySelector<HTMLElement>('[data-role="collab.view.help.sections"]');
    if (!strip) return;
    const reveal = () => {
      const button = strip.querySelector('[aria-pressed="true"]');
      if (!button || strip.scrollWidth <= strip.clientWidth) return;
      const at = button.getBoundingClientRect(), clip = strip.getBoundingClientRect();
      strip.scrollLeft += at.left < clip.left ? at.left - clip.left : Math.max(0, at.right - clip.right);
    };
    reveal();
    const choice = new MutationObserver(reveal);
    choice.observe(strip, { subtree: true, attributes: true, attributeFilter: ["aria-pressed"] });
    const size = new ResizeObserver(reveal);
    size.observe(strip);
    return () => { choice.disconnect(); size.disconnect(); };
  }, [help]);
  const spot = useRef(() => {});
  spot.current = () => { if (anchor && root.current && card.current) place(root.current, card.current, anchor, field); };
  useLayoutEffect(() => spot.current());
  const key = anchor && `${anchor.caret}\n${anchor.id}`;
  useLayoutEffect(() => {
    const el = root.current!;
    if (!key || typeof ResizeObserver === "undefined") return;
    const scope = el.getRootNode() as ParentNode & EventTarget;
    let frame = 0;
    const later = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(() => spot.current()); };
    // The anchor moves with the layer's size, the card's, a scroll, and any change drawn in main or the dock.
    const sizes = new ResizeObserver(later);
    for (const watched of [el, card.current]) if (watched) sizes.observe(watched);
    const changes = new MutationObserver(later);
    for (const region of scope.querySelectorAll(".cb-region.cb-main, .cb-region.cb-dock")) {
      changes.observe(region, { childList: true, subtree: true, characterData: true, attributes: true });
    }
    scope.addEventListener("scroll", later, true);
    return () => { cancelAnimationFrame(frame); sizes.disconnect(); changes.disconnect(); scope.removeEventListener("scroll", later, true); };
  }, [key]);
  const away = outside(node);
  const events = press(outside, act => emit({ ev: "action", act }));
  // As in Tern 0.9.60 (fixtures/kinds/events/side.events), a press outside a non-modal left or right
  // sheet sends its outside action first and then still reaches what it pressed, in main or the dock.
  // Beside the conversation (view.tsx fitReaderPanels), the dock is the composer's and a press there
  // leaves the sheet open.
  const through = !!away && !modal && p.hidden !== true && (side === "left" || side === "right");
  const sent = useRef(emit);
  sent.current = emit;
  useLayoutEffect(() => {
    const surface = root.current?.closest<HTMLElement>(".cb-surface");
    const layer = root.current?.closest(".cb-layer");
    if (!through || !surface || !layer) return;
    let pressed = false;
    // A press on this card, on any other sheet, picker or popup of the layer, in an open dialog of the
    // view (an image preview), the local scroll jump, or the dock beside the sheet.
    const keeps = (e: Event) => {
      const path = e.composedPath();
      if (path.includes(layer) || path.some(n => n instanceof HTMLDialogElement && n.open ||
        n instanceof HTMLButtonElement && n.matches(".cb-main-jump, .cb-rail-toggle, .cb-notify-switch, .cb-theme-switch"))) return true;
      const dock = surface.querySelector(".cb-dock");
      return surface.dataset.sheet === "beside" && !!dock && path.includes(dock);
    };
    const down = (e: PointerEvent) => { pressed = e.button === 0 && !keeps(e); };
    const click = (e: MouseEvent) => {
      const act = pressed && e.detail <= 1 && !keeps(e) ? away : undefined;
      pressed = false;
      if (act) sent.current({ ev: "action", act });
    };
    surface.addEventListener("pointerdown", down, true);
    surface.addEventListener("click", click, true);
    return () => { surface.removeEventListener("pointerdown", down, true); surface.removeEventListener("click", click, true); };
  }, [through, away]);
  const head = plain(p.head).trim() ? p.head : undefined;
  const endId = node.children.find(id => id === p.end);
  // A browser-only slot before the title (a conversation's Back and avatar). Tern has no such slot, so the SDK
  // does not make it an id: the prop names a direct child by its local key.
  const startKey = text(p.headStart);
  const startId = startKey ? node.children.find(id => id === `${node.id}.${startKey}` && id !== endId) : undefined;
  // As in Tern, an empty title still draws the head when it carries the meta or the end (a branch's row count and esc).
  const headed = head !== undefined || !!plain(p.meta).trim() || !!endId || !!startId;
  const footId = node.children.find(id => id === p.foot && id !== endId && id !== startId);
  const icon = text(p.icon) ?? (head !== undefined && !startId ? railPanelIcon(node.id) : undefined) ??
    (text(p.role)?.startsWith("collab.view.overlay.") ? text(p.role) : undefined);
  const title = <>
    <span className={classes("cb-ov-ic", !icon && "cb-hidden")} aria-hidden="true"><Icon name={icon} /></span>
    <span className="cb-ov-title">{spans(head)}</span>
  </>;
  const end = endId && <div className="cb-ov-end">{child(endId)}</div>;
  const usage = p.usageLayout === true;
  const reviewTitle = text(p.reviewTitle);
  const subject = text(p.reviewSubject);
  const reviewMeta = reviewTitle ? plain(p.meta) : "";
  // Any other overlay takes a press outside its card: only the card's own presses reach its nodes.
  const takes = !!away && !through;
  const inCard = (target: EventTarget) => target instanceof globalThis.Node && !!card.current?.contains(target);
  return <div {...attrs} ref={root}
    className={classes(attrs.className, size && `sz-${size}`, `at-${at}`, side && `side-${side}`, side && p.variant === "inset" && "inset", modal && "modal")}
    data-review-state={reviewTitle ? text(p.reviewState) : undefined}
    style={{ ...attrs.style, pointerEvents: takes ? "auto" : undefined }}
    onPointerDown={takes ? e => { if (!inCard(e.target)) events.onPointerDown(e); } : undefined}
    onPointerCancel={takes ? events.onPointerCancel : undefined}
    onClick={takes ? e => { if (!inCard(e.target)) events.onClick(e); } : undefined}>
    {modal && <div className="cb-ov-dim" aria-hidden="true" />}
    <div ref={card} className={classes("cb-ov-card", !headed && "nohead", !!footId && "foot", usage && "cb-usage-window")} role="dialog" aria-modal={modal || undefined}
      aria-label={text(p.aria) ?? (plain(head) || undefined)} style={fraction ? { "--ov-size": `${Math.round(fraction * 10000) / 100}%` } as CSSProperties : undefined}>
      {usage ? <Usage node={node} child={child} useNodeValue={useNodeValue} title={title} close={end}
        onClose={() => emit({ ev: "action", act: "close" })} /> : <>
      {reviewTitle ? <div className="cb-ov-head cb-review-head">
        <ReviewHead actor={p.actor} title={reviewTitle} state={text(p.reviewState)} reviewer={text(p.reviewer)} plan={p.role === "collab.view.review.plan"} close={end}
          details={<>{subject && <span className="cb-review-subject">{subject}</span>}
            {reviewMeta && <span className="cb-review-counts"><DiffCounts value={reviewMeta} /></span>}</>} />
      </div> : headed && <div className="cb-ov-head">
        {startId && <div className="cb-ov-start">{child(startId)}</div>}
        {title}
        <span className="cb-ov-meta">{spans(p.meta)}</span>
        {help && Notifications && <Notifications compact />}
        {help && Theme && <Theme compact />}
        {end}
      </div>}
      <div className="cb-ov-body">
        {subject && <strong className="cb-review-subject-body">{subject}</strong>}
        <TaskReviewLayout.Provider value={p.role === "collab.view.review.task"}>
          {node.children.filter(id => id !== endId && id !== footId && id !== startId).map(child)}
        </TaskReviewLayout.Provider>
      </div>
      {footId && <div className="cb-ov-foot">{child(footId)}</div>}
      </>}
    </div>
  </div>;
}

export const overlay = {
  overlay: { props: ["anchor", "side", "variant", "size", "modal", "head", "headStart", "icon", "meta", "end", "foot", "usageLayout", "initialTab",
    "actor", "reviewTitle", "reviewSubject", "reviewState", "reviewer"], View: Overlay },
} satisfies Renderers;
