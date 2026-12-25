import { useCallback, useId, useLayoutEffect, useRef, useSyncExternalStore, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { object } from "../../engine";
import { classes, number, pick, plain, text, token, type NodeView, type Renderers } from "../common";
import { clamp, masked, model, nameKeys, native, place, select, selection, wordAt } from "../input/fields";
import { next } from "../input/typed";
import type { FieldDom, ViewStore } from "../store";
import { ReviewTarget } from "./review";
import { Icon, Keys } from "./symbols";
import { useStore } from "../view";

type Decor = { from: number; to: number; tokens: string[]; fx?: string };

// Span tokens draw as `cb-t-<token>` classes, Tern's stable `sf-t-<token>`.
const tokenClasses = (s: unknown) => (text(s)?.split(/\s+/) ?? []).map(token).filter(Boolean).map(name => `cb-t-${name}`);

function runs(value: unknown): ReactNode {
  if (typeof value === "string") return value;
  if (!Array.isArray(value)) return null;
  return value.map((run, i) => typeof run === "string" ? run : object(run) && typeof run.t === "string"
    ? <span key={i} className={classes(...tokenClasses(run.s)) || undefined}>{run.t}</span> : null);
}

function readDecor(value: unknown, length: number): Decor[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap(entry => {
    if (!object(entry)) return [];
    const from = Math.min(number(entry.from) ?? 0, length), to = Math.min(number(entry.to) ?? 0, length);
    return to > from ? [{ from, to, tokens: tokenClasses(entry.s), fx: pick(entry.fx, ["shimmer", "pulse"]) }] : [];
  });
}

// The decorations of the frame's text, on that text with the inputs it does not have yet. The one they change goes.
function moveDecor(decor: Decor[], from: string, to: string) {
  if (from === to || !decor.length) return decor;
  const shorter = Math.min(from.length, to.length), by = to.length - from.length;
  let start = 0, end = 0;
  while (start < shorter && from[start] === to[start]) start++;
  while (end < shorter - start && from[from.length - 1 - end] === to[to.length - 1 - end]) end++;
  return decor.flatMap(d => d.to <= start ? [d] : d.from >= from.length - end ? [{ ...d, from: d.from + by, to: d.to + by }] : []);
}

interface Draw {
  text: string; shown: string; cursor: number; sel?: [number, number]; decor: Decor[];
  gutter: unknown[]; virt: unknown[]; prompt: ReactNode; inside: boolean; atCaret: (char?: ReactNode) => ReactNode;
}

/** The text flow: prompt, then per line its gutter, its runs and its end-of-line text; the caret's parts at the caret. */
function flow({ text, shown, cursor, sel, decor, gutter, virt, prompt, inside, atCaret }: Draw) {
  const out: ReactNode[] = [];
  // The length of the character that the caret is drawn in, when it is `inside` a line.
  // Before a space it has its own box: Firefox gives the box of a space at a line's end no height.
  const char = inside && !/\s/.test(text[cursor]) ? next(text.slice(cursor), 0) : 0;
  if (prompt) out.push(<span key="prompt" className="cb-ed-prompt" data-o={0} data-pt="">{prompt}</span>);
  let start = 0;
  text.split("\n").forEach((line, i, lines) => {
    const end = start + line.length;
    if (gutter.length) out.push(<span key={`g${i}`} className="cb-ed-gutter" aria-hidden="true" data-o={start} data-pt="">{runs(gutter[i])}</span>);
    const points = new Set([start, end]);
    for (const at of [cursor, cursor + char, ...(sel ?? []), ...decor.flatMap(d => [d.from, d.to])]) if (at > start && at < end) points.add(at);
    const sorted = [...points].sort((a, b) => a - b);
    for (let k = 0; k < sorted.length; k++) {
      const a = sorted[k], b = sorted[k + 1];
      if (a === cursor && !char) out.push(atCaret());
      if (b === undefined) break;
      const marks = decor.filter(d => d.from <= a && d.to >= b);
      const cls = classes(sel && a >= sel[0] && b <= sel[1] && "cb-ed-sel", ...marks.flatMap(d => [...d.tokens, d.fx && `cb-fx-${d.fx}`]));
      const run = <span key={a} className={cls || undefined} data-o={a}>{shown.slice(a, b)}</span>;
      out.push(a === cursor && char ? atCaret(run) : run);
    }
    if (virt[i] !== undefined && virt[i] !== "") out.push(<span key={`v${i}`} className="cb-ed-virt" aria-hidden="true" data-o={end} data-pt="">{runs(virt[i])}</span>);
    if (i < lines.length - 1) {
      out.push(<span key={`n${i}`} className={sel && end >= sel[0] && end < sel[1] ? "cb-ed-sel" : undefined} data-o={end}>{"\n"}</span>);
    }
    start = end + 1;
  });
  return out;
}

// The offset of a point. After the space a line wraps at, the caret is on the next line: a point there is before that space.
function offsetAt(box: HTMLElement, x: number, y: number) {
  if (box.classList.contains("nowrap")) {
    const area = box.getBoundingClientRect();
    return hitAt(box, x, Math.min(Math.max(y, area.top + 1), area.bottom - 1));
  }
  // A point in the padding is the nearest one of the text: Firefox gives the field's start for it. In a line it is the line's
  // middle: the letters' boxes are lower than their line, and WebKit gives the next line below them.
  const flowed = box.querySelector(".cb-ed-text") ?? box, area = flowed.getBoundingClientRect();
  x = Math.min(Math.max(x, area.left + 1), area.right - 1);
  y = Math.min(Math.max(y, area.top + 1), area.bottom - 1);
  const line = area.height / Math.round(area.height / parseFloat(getComputedStyle(flowed).lineHeight));
  if (line > 0 && line < Infinity) y = area.top + (Math.floor((y - area.top) / line) + .5) * line;
  const at = hitAt(box, x, y);
  if (!at) return at;
  const rect = rectAt(box, at), before = rectAt(box, at - 1);
  return rect && before && y < rect.top && before.top < rect.top && before.text === " " ? at - 1 : at;
}

// A run's text measured by the browser, a part that is not text (prompt, ghost) by its place.
function hitAt(box: HTMLElement, x: number, y: number) {
  const doc = box.ownerDocument as Document & { caretPositionFromPoint?(x: number, y: number, options?: { shadowRoots: ShadowRoot[] }): CaretPosition | null };
  const shadow = box.getRootNode();
  const position = doc.caretPositionFromPoint?.(x, y, { shadowRoots: shadow instanceof ShadowRoot ? [shadow] : [] });
  const hit = position?.offsetNode.nodeType === 3 ? position.offsetNode.parentElement?.closest<HTMLElement>("[data-o]") : undefined;
  if (hit && box.contains(hit)) return +hit.dataset.o! + (hit.dataset.pt === undefined ? Math.min(position!.offset, hit.textContent!.length) : 0);
  // Past a line's end or in the padding: the nearest run on that line. A point on the caret is in the run that starts under it.
  let best: { at: number; distance: number } | undefined;
  for (const el of box.querySelectorAll<HTMLElement>("[data-o]")) {
    if (el.dataset.pt !== undefined) continue;
    for (const rect of el.getClientRects()) {
      if (y < rect.top || y > rect.bottom) continue;
      const left = x < rect.right, distance = left ? Math.max(0, rect.left - x) : x - rect.right;
      const length = el.textContent === "\n" ? 0 : el.textContent!.length;
      if (!best || distance < best.distance) best = { at: +el.dataset.o! + (left ? 0 : length), distance };
    }
  }
  return best?.at;
}

// The place of `offset`: the left of its character, the right of the one before at a line's end, or an empty line's break.
function rectAt(box: HTMLElement, offset: number) {
  const char = (at: number) => {
    for (const el of box.querySelectorAll<HTMLElement>("[data-o]:not([data-pt])")) {
      const o = +el.dataset.o!, node = el.firstChild;
      if (!node || o > at) break;
      if (at >= o + node.textContent!.length) continue;
      const range = box.ownerDocument.createRange();
      range.setStart(node, at - o);
      range.setEnd(node, at - o + 1);
      const rects = range.getClientRects();
      return { text: node.textContent![at - o], rect: rects[rects.length - 1] };
    }
  };
  const at = char(offset);
  const place = (rect: DOMRect | undefined, side: "left" | "right") => rect && { left: rect[side], top: rect.top, bottom: rect.bottom, height: rect.height, text: at?.text };
  const before = offset > 0 ? char(offset - 1) : undefined;
  if (at && at.text !== "\n") return place(at.rect, "left");
  if (before && before.text !== "\n") return place(before.rect, "right");
  if (at) return place(at.rect, "left");
  return place(box.querySelector(".cb-caret")?.getBoundingClientRect(), "left");
}

function dom(box: HTMLElement): FieldDom {
  return {
    line(offset, dir) {
      const rect = rectAt(box, offset);
      if (!rect) return;
      const y = dir < 0 ? rect.top - rect.height / 2 : rect.bottom + rect.height / 2;
      const area = box.getBoundingClientRect();
      if (y < area.top || y > area.bottom) return;
      const target = offsetAt(box, rect.left, y);
      const moved = target === undefined ? undefined : rectAt(box, target);
      return moved && Math.abs(moved.top - rect.top) >= rect.height / 2 ? target : undefined;
    },
    edge(offset, side) {
      const rect = rectAt(box, offset);
      if (!rect) return offset;
      const area = box.getBoundingClientRect();
      return offsetAt(box, side < 0 ? area.left : area.right, rect.top + rect.height / 2) ?? offset;
    },
  };
}

function useLocal(store: ViewStore, id: string) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]);
  return useSyncExternalStore(subscribe, () => store.local(id));
}

// A part that acts: pointer-only, so a press never takes the keys from the program (Tern elements/input).
const pointerOnly = { onPointerDown: (e: ReactPointerEvent) => { e.preventDefault(); e.stopPropagation(); } };
const noUpload = () => () => {};

type Button = { act: string; text?: string; icon?: string; variant: string; keys: string[]; title?: string; disabled: boolean; reason?: string; busy: boolean };
const readButtons = (value: unknown): Button[] => Array.isArray(value) ? value.flatMap(b => object(b) && text(b.act) ? [{
  act: text(b.act)!, text: text(b.text), icon: text(b.icon), variant: pick(b.variant, ["primary", "quiet", "danger"]) ?? "default",
  keys: Array.isArray(b.keys) ? b.keys.map(text).filter((k): k is string => !!k) : [], title: text(b.title),
  disabled: b.disabled === true || !!text(b.disabled), reason: text(b.disabled), busy: b.busy === true,
}] : []) : [];

function Field({ node, attrs, emit, canAct }: NodeView) {
  const store = useStore();
  const local = useLocal(store, node.id);
  const p = node.props;
  const input = node.kind === "input";
  const box = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const caret = useRef<HTMLSpanElement>(null);
  const textId = useId();
  const presses = useRef<{ time: number; x: number; y: number; count: number }>(undefined);
  const frameText = text(p.text) ?? "";
  // The frame's text, with the inputs that the frame does not have yet.
  const held = model(store, node), value = held.text;
  const readonly = p.readonly === true;
  const focused = !!local.focused;
  const secret = input && p.secret === true;
  // The eye is local; a change of `reveal` owns it again.
  const eye = local.revealed;
  const hidden = secret && !(eye && eye.prop === p.reveal ? eye.on : p.reveal === true);
  // A masked field's keys are in the password box; a readonly input's composed text is drawn as dots too.
  const keyed = masked(node);
  const sel = selection(store, node);
  const anchor = local.value || p.anchor === undefined || p.anchor === null ? undefined : clamp(value, p.anchor);
  const cursor = sel ? clamp(value, sel.cursor) : held.cursor;
  const range: [number, number] | undefined = sel ? [Math.min(sel.anchor, sel.cursor), Math.max(sel.anchor, sel.cursor)].map(at => clamp(value, at)) as [number, number]
    : anchor !== undefined && anchor !== cursor ? [Math.min(anchor, cursor), Math.max(anchor, cursor)] : undefined;
  const dots = (s: string) => "•".repeat(s.length);
  const ghost = !secret && !local.value && text(p.ghost);
  const preedit = focused ? local.preedit : undefined;
  const mode = text(p.mode);
  const lang = !secret ? text(p.lang) : undefined;
  const maxLines = !input ? number(p.maxLines) : undefined;
  const placeholder = p.placeholder;
  const buttons = readButtons(p.buttons);
  const keys = Array.isArray(p.keys) ? p.keys : typeof p.keys === "string" ? [p.keys] : [];
  const addons = input && (text(p.icon) || keys.length || p.clear === true || text(p.prefix) || text(p.suffix) || text(p.unit) ||
    p.stepper === true || secret || buttons.length);
  const variant = pick(p.variant, ["well", "field"]) ?? (addons || !input && buttons.length ? "field" : "well");
  const live = canAct();
  const uploads = !input && store.files?.accepts(node.id, p.ref) ? store.files.upload : undefined;
  const upload = useSyncExternalStore(uploads?.subscribe ?? noUpload, () => {
    const current = uploads?.uploading();
    return current?.field === node.id ? current : undefined;
  });

  // A line may break at a box in the text: a caret with text after it on its line is out of the flow, or it would split its word.
  // It is drawn in the box of its character: WebKit puts an empty box before a wrapped line's first character on the line above.
  const inside = !input && p.nowrap !== true && !preedit && !ghost && cursor < value.length && value[cursor] !== "\n";
  const atCaret = (char?: ReactNode) => <span key="caret" className={inside ? "cb-caret-in" : undefined} style={inside ? undefined : { display: "contents" }}>
    {char}
    {preedit && <span className="cb-ed-preedit" data-o={cursor} data-pt="">{(secret ? hidden : keyed) ? dots(preedit) : preedit}</span>}
    <span className="cb-caret" ref={caret} />
    {!preedit && (ghost && value ? <span className="cb-ed-ghost" data-o={cursor} data-pt="" aria-hidden="true">{ghost}</span>
      : !value && !ghost && placeholder ? <span className="cb-ed-ph" data-o={0} data-pt="" aria-hidden="true">{runs(placeholder)}</span> : null)}
  </span>;
  const body = flow({
    text: value, shown: hidden ? dots(value) : value, cursor, sel: range, decor: moveDecor(readDecor(p.decor, frameText.length), frameText, value),
    gutter: Array.isArray(p.gutter) ? p.gutter : [], virt: Array.isArray(p.virt) ? p.virt : [], prompt: runs(p.prompt), inside, atCaret,
  });

  // Restart the finite blink without replacing the caret or reading layout.
  useLayoutEffect(() => {
    const el = caret.current;
    if (focused && el) el.toggleAttribute("data-blink-alt");
  }, [focused, value, cursor, range?.[0], range?.[1], preedit]);

  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    store.fields.set(node.id, dom(el));
    return () => { if (store.fields.get(node.id)) store.fields.delete(node.id); };
  }, [store, node.id]);

  // Keep the caret in view, or the program's `topline` at the top; the IME composes at the caret.
  useLayoutEffect(() => {
    const view = scroller.current;
    const topline = number(p.topline);
    const follows = p.followCursor !== false && (focused || !input);
    if (!view || topline === undefined && !follows && !focused) return;
    const win = view.ownerDocument.defaultView!;
    const frame = win.requestAnimationFrame(() => {
      const caret = view.querySelector<HTMLElement>(".cb-caret");
      if (!caret) return;
      if (topline !== undefined) view.scrollTop = topline * (caret.offsetHeight || 1);
      else if (follows) {
        const at = caret.getBoundingClientRect(), area = view.getBoundingClientRect();
        const bottom = area.top + view.clientHeight, right = area.left + view.clientWidth;
        if (at.top < area.top) view.scrollTop -= area.top - at.top;
        else if (at.bottom > bottom) view.scrollTop += at.bottom - bottom;
        if (at.left < area.left) view.scrollLeft -= area.left - at.left + 8;
        else if (at.right > right) view.scrollLeft += at.right - right + 8;
      }
      const ime = store.ime?.[keyed ? "secret" : "text"];
      if (focused && ime) {
        const rect = caret.getBoundingClientRect();
        ime.style.left = `${rect.left}px`;
        ime.style.top = `${rect.top}px`;
        ime.style.height = `${rect.height}px`;
      }
    });
    return () => win.cancelAnimationFrame(frame);
  });

  // A click asks for the keys when the field is not the focus; with native editing it places the caret, a drag selects.
  const down = (e: ReactPointerEvent<HTMLElement>) => {
    if (e.button !== 0 || readonly || !live || (e.target as HTMLElement).closest(".cb-in-act")) return;
    e.preventDefault();
    store.tray.select(undefined);
    const el = box.current!;
    if (store.focus !== node.id) emit({ ev: "focus" });
    store.keys?.();
    const current = store.node(node.id);
    if (!native(store, current)) return;
    const at = offsetAt(el, e.clientX, e.clientY) ?? cursor;
    // A pointerdown's `detail` is always 0: count the presses at one place.
    const last = presses.current;
    const count = last && e.timeStamp - last.time < 500 && Math.abs(e.clientX - last.x) < 4 && Math.abs(e.clientY - last.y) < 4 ? last.count + 1 : 1;
    presses.current = { time: e.timeStamp, x: e.clientX, y: e.clientY, count };
    if (count === 2) {
      const [from, to] = wordAt(value, at);
      return select(store, current, from, to);
    }
    if (count >= 3) return select(store, current, 0, value.length);
    place(store, current, at);
    const target = e.currentTarget;
    target.setPointerCapture?.(e.pointerId);
    const move = (event: PointerEvent) => {
      const to = offsetAt(el, event.clientX, event.clientY);
      const now = store.node(node.id);
      if (to !== undefined && now && native(store, now)) select(store, now, at, to);
    };
    const up = () => { target.removeEventListener("pointermove", move); target.removeEventListener("pointerup", up); };
    target.addEventListener("pointermove", move);
    target.addEventListener("pointerup", up);
  };

  const act = (name: string) => {
    if (!live) return;
    if (name === "copy") return void navigator.clipboard?.writeText(value).catch(() => undefined);
    emit({ ev: "action", act: name });
  };
  const part = (cls: string, name: string, label: string, content: ReactNode, inert = false) =>
    <button type="button" className={classes(cls, "cb-in-act", inert && "disabled")} data-act={name} aria-label={label} data-tip={label}
      disabled={inert || undefined} {...pointerOnly} onClick={e => { e.stopPropagation(); if (!inert) act(name); }}>{content}</button>;
  const attached = buttons.map((b, i) => {
    const inert = b.disabled || b.busy || !live;
    const label = b.title ?? (b.text || b.act);
    const icon = b.busy ? <span className="cb-btn-ic"><span className="cb-orbit"><i /></span></span> : b.icon && <span className="cb-btn-ic"><Icon name={b.icon} /></span>;
    const inset = b.variant !== "default";
    const description = b.reason ?? (b.text && label !== b.text ? label : undefined);
    const descriptionId = `${textId}-action-${i}`;
    return <button key={i} type="button" data-act={b.act} data-tip={b.reason ?? label} aria-label={b.text ? undefined : label}
      aria-describedby={description ? descriptionId : undefined}
      className={classes(inset ? "cb-button cb-in-btn" : "cb-in-seg", "cb-in-act", !b.text && "only-ic", b.disabled && "disabled", b.busy && "busy")}
      data-variant={inset ? b.variant : undefined} data-size={inset ? "sm" : undefined} disabled={inert || undefined}
      {...pointerOnly} onClick={e => { e.stopPropagation(); if (!inert) act(b.act); }}>
      {icon}{b.text && <span className="cb-btn-label">{b.text}</span>}{inset && b.keys.length > 0 && <Keys keys={b.keys} attrs={{ className: "cb-kbd" }} />}
      {description && <span id={descriptionId} hidden>{description}</span>}
    </button>;
  });

  const reviewTarget = input ? undefined : text(p.reviewTarget);
  const aria = text(p.aria) ?? reviewTarget ?? (input ? secret ? "Password" : plain(placeholder) || "Search" : "Message");
  const hint = plain(placeholder) || undefined;
  // The focused field is read from the key box that holds the keys: the drawn box is then no second field.
  useLayoutEffect(() => {
    const ime = focused ? store.ime?.[keyed ? "secret" : "text"] : undefined;
    // A field that turns masked, or stops being one, while it holds the keys moves them to its box.
    if (ime) store.onFocus?.();
    nameKeys(store, box, ime, { label: aria, placeholder: hint, multiline: !input, readonly, text: secret ? undefined : textId });
  }, [store, focused, aria, hint, input, readonly, secret, keyed, textId]);
  useLayoutEffect(() => () => nameKeys(store, box), [store]);
  const field = focused ? {} : { role: "textbox", "aria-multiline": !input, "aria-readonly": readonly || undefined, "aria-label": aria, "aria-placeholder": hint };
  return <div {...attrs} ref={box as never} onPointerDown={down}
    className={classes(attrs.className, focused && "focused", readonly && "readonly", !value && "empty", lang && "code", !!maxLines && "capped",
      (input || p.nowrap === true) && "nowrap", !!sel && "selecting", secret && "secret", secret && !hidden && "revealed", p.mono === true && "mono")}
    data-variant={variant === "field" ? "field" : undefined} data-mode={mode?.toLowerCase()} {...field}>
    {input && text(p.prefix) && <span className="cb-in-pre cb-in-well">{text(p.prefix)}</span>}
    {input && text(p.icon) && <span className="cb-in-ic" aria-hidden="true"><Icon name={p.icon} /></span>}
    {reviewTarget && <ReviewTarget target={reviewTarget} />}
    {upload && <div className="cb-ed-upload">
      <span className="cb-ed-upload-status" role="status">
        <span className="cb-orbit" aria-hidden="true"><i /></span>
        <span>{upload.total === 1 ? "Uploading…" : `Uploading ${upload.index} of ${upload.total} ·`}</span>
        <bdi className="cb-ed-upload-name" title={upload.name}>{upload.name}</bdi>
      </span>
      <button type="button" className="cb-button cb-in-act" data-variant="quiet" data-size="sm" {...pointerOnly}
        onClick={() => { uploads?.cancel(); store.keys?.(); }}>Cancel</button>
    </div>}
    <div className="cb-ed-scroll" ref={scroller} style={maxLines ? { ["--cb-ed-lines" as string]: maxLines } : undefined}>
      <div className="cb-ed-text" id={textId}>{body}</div>
    </div>
    {input && text(p.unit) && <span className="cb-in-unit">{text(p.unit)}</span>}
    {input && p.clear === true && value && !readonly && part("cb-in-x", "clear", "Clear", <Icon name="x" />)}
    {input && keys.length > 0 && !focused && !value && <Keys keys={keys} attrs={{ className: "cb-kbd cb-in-keys", "aria-hidden": "true" } as never} />}
    {mode && <span className="cb-ed-mode on" data-mode={mode.toLowerCase()} data-tip={`Mode: ${mode.toUpperCase()}`}>{mode.toUpperCase()}</span>}
    {(input ? text(p.suffix) || secret || buttons.length || p.stepper === true : buttons.length) ? <span className={input ? "cb-in-end" : "cb-ed-btns"}>
      {input && text(p.suffix) && <span className="cb-in-suf cb-in-well">{text(p.suffix)}</span>}
      {secret && <button type="button" className={classes("cb-in-seg cb-in-act cb-in-eye only-ic", !hidden && "on")} aria-label={hidden ? "Show" : "Hide"}
        data-tip={hidden ? "Show" : "Hide"} aria-pressed={!hidden} {...pointerOnly} onClick={e => {
          e.stopPropagation();
          if (live) store.setLocal(node.id, { ...store.local(node.id), revealed: { on: hidden, prop: p.reveal } });
        }}><Icon name="eye" /></button>}
      {attached}
      {input && p.stepper === true && <span className="cb-in-step" role="group">
        {part("cb-in-stepb", "inc", "Increment", "▴", readonly)}
        {part("cb-in-stepb", "dec", "Decrement", "▾", readonly)}
      </span>}
    </span> : null}
  </div>;
}

const fieldProps = ["text", "cursor", "anchor", "decor", "ghost", "placeholder", "prompt", "mode", "lang", "highlight", "readonly", "sendable",
  "typeahead", "hold", "variant", "buttons", "disabled"] as const;

export const editor: Renderers = {
  editor: { props: [...fieldProps, "maxLines", "nowrap", "topline", "followCursor", "gutter", "virt", "markdown", "ref", "reviewTarget", "shellPrefix", "kept"], View: Field },
  input: { props: [...fieldProps, "icon", "keys", "mono", "clear", "prefix", "suffix", "unit", "stepper", "secret", "reveal"], View: Field },
};
