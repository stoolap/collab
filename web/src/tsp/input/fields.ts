// The keys of a surface, and native editing in its `editor` and `input` fields
// (Tern protocol/input). The program owns the text: keys go to it as Tern
// writes them to the pty, and native editing sends `edit` events. Nothing here
// changes a field's text; a frame does. Until it does, the store draws what
// typed.ts says the program will hold.
import type { Node } from "../../engine";
import { byData } from "../common";
import { placed, visibleHeight } from "../effects";
import { clean, encode, paste } from "./keys";
import { isPath, next, previous, type FieldValue, type Input } from "./typed";
import type { FieldLocal, ViewStore } from "../store";

export const isField = (node?: Node) => node?.kind === "editor" || node?.kind === "input";
const str = (value: unknown) => typeof value === "string" ? value : "";
const words = new Intl.Segmenter(undefined, { granularity: "word" });

/** An offset inside a surrogate pair rounds down; one past the end clamps to it. */
export function clamp(text: string, offset: unknown) {
  if (typeof offset !== "number" || !Number.isFinite(offset)) return text.length;
  const at = Math.max(0, Math.min(text.length, Math.floor(offset)));
  return at > 0 && at < text.length && /[\udc00-\udfff]/.test(text[at]) && /[\ud800-\udbff]/.test(text[at - 1]) ? at - 1 : at;
}

/** How many sends the program counts that left a draft in the field. */
export const keptCount = (node?: Node) => typeof node?.props.kept === "number" ? node.props.kept : 0;

/** Native editing is on for a field of a program with `edit`, without a vim `mode`, not read-only. */
export const native = (store: ViewStore, node?: Node): node is Node => isField(node) && store.program.features.has("edit") &&
  node!.props.mode === undefined && node!.props.readonly !== true && node!.props.disabled !== true && store.canAct(node!.id);

/** The text and caret the program will hold once it applies the inputs sent since its last frame. */
export const model = (store: ViewStore, node: Node): FieldValue => store.local(node.id).value ?? drawn(node);

/** The text and caret of the frame. */
export const drawn = (node: Node): FieldValue => {
  const text = str(node.props.text);
  return { text, cursor: clamp(text, node.props.cursor) };
};

/** The native selection, while the text it was made over stands. */
export function selection(store: ViewStore, node: Node) {
  const sel = store.local(node.id).sel;
  return sel && sel.anchor !== sel.cursor && sel.source === model(store, node).text ? sel : undefined;
}

const patch = (store: ViewStore, id: string, next: Partial<FieldLocal>) => store.setLocal(id, { ...store.local(id), ...next });

export function select(store: ViewStore, node: Node, anchor: number, cursor: number) {
  patch(store, node.id, { sel: { anchor, cursor, source: model(store, node).text } });
}

/** One `edit` event: replace `from..to` with `text`, caret at `cursor`, `len` the text it was measured on. */
export function edit(store: ViewStore, node: Node, from: number, to: number, text = "", cursor = from + text.length) {
  const on = model(store, node);
  if (store.local(node.id).sel) patch(store, node.id, { sel: undefined });
  store.emit({ ev: "edit", id: node.id, from, to, text, cursor, len: on.text.length }, { type: "edit", from, to, text, cursor, on, kept: keptCount(node) });
}

/** Move the caret: an `edit` that replaces nothing, sent only when the caret moves. */
export function place(store: ViewStore, node: Node, offset: number) {
  const sel = selection(store, node);
  offset = clamp(model(store, node).text, offset);
  if (sel || model(store, node).cursor !== offset) edit(store, node, offset, offset);
  else if (store.local(node.id).sel) patch(store, node.id, { sel: undefined });
}

/** `send` submits text through a `sendable` composer, as Tern's atomic send. */
export function send(store: ViewStore, id: string, text: string) {
  const node = store.node(id);
  if (!store.program.features.has("send") || !isField(node) || node!.props.sendable !== true || node!.props.readonly === true ||
    !store.canAct(id)) return false;
  store.emit({ ev: "send", id, text }, { type: "send" });
  return true;
}

function word(text: string, at: number, dir: -1 | 1) {
  const spans = [...words.segment(text)].filter(part => part.isWordLike).map(part => [part.index, part.index + part.segment.length]);
  if (dir < 0) return spans.reverse().find(([start]) => start < at)?.[0] ?? 0;
  return spans.find(([, end]) => end > at)?.[1] ?? text.length;
}
/** The word around `at`, for a double click. */
export function wordAt(text: string, at: number): [number, number] {
  for (const part of words.segment(text)) {
    const end = part.index + part.segment.length;
    if (at >= part.index && at < end || at === end && end === text.length) return [part.index, end];
  }
  return [at, at];
}

/** The keys whose result the page knows, without a modifier. */
const knownKeys: Partial<Record<string, "back" | "delete" | "left" | "right" | "enter">> =
  { Backspace: "back", Delete: "delete", ArrowLeft: "left", ArrowRight: "right", Enter: "enter" };

/**
 * What the empty text area holds, selected, while it has the focus. An engine blinks the caret of an empty one
 * though nobody sees it, which costs WebKit about 3 % of a core; a selection has no caret. Typed text replaces it.
 * No keyboard types this character (INVISIBLE SEPARATOR). Text that brings its own keeps it.
 */
export const idle = "\u2063";

/** A node that is no field, but takes the browser's own focus when the program asks. */
export const takesFocus = (role: unknown) => role === "collab.view.inbox.matches" || role === "collab.view.dialog.exit";

export interface Keyboard { dispose(): void; focus(): void; focusUnlessSelected(): void }

/** What a screen reader reads for the focused field. `text` is the id of its drawn text; a secret has none. */
export interface FieldName { label: string; placeholder?: string; multiline: boolean; readonly: boolean; text?: string }

/**
 * The hidden elements that hold the keys: a text area, and a password input while a secret field has the
 * focus. A text area shows its value in the accessibility tree, IME text in composition too; a password
 * input shows dots. The one that does not hold the keys is hidden, so a screen reader finds one field.
 */
export interface KeyBoxes { text: HTMLTextAreaElement; secret: HTMLInputElement }

export interface FileTarget {
  readonly id: string;
  current(): boolean;
  /** Insert without replacing the selection. Return false until typed text and earlier edits are confirmed. */
  insert(text: string): boolean;
}

export type FileUpload = Readonly<{ field: string; name: string; index: number; total: number }>;

/** Optional page-owned file handling. The library does not read or upload the files. */
export interface FieldFiles {
  accepts(id: string, reference: unknown): boolean;
  add(target: FileTarget, files: readonly File[]): void;
  wait(id: string): boolean;
  upload?: {
    subscribe(notify: () => void): () => void;
    uploading(): FileUpload | undefined;
    cancel(): boolean;
  };
}

/**
 * Whether a field's keys go to the password box and its composed text is drawn as dots: a secret, or a
 * readonly input. A readonly input's program draws its text and may mask it (an API key), so the web
 * never shows what is typed into it.
 */
export const masked = (node?: Node) => node?.kind === "input" && (node.props.secret === true || node.props.readonly === true);

/**
 * The hidden key box holds the focus, so it is the field a screen reader finds: it takes the focused
 * field's name and reads the field's drawn text. Without a focused field it names the program's keys.
 */
export function describe(input: HTMLTextAreaElement | HTMLInputElement, field?: FieldName) {
  const set = (name: string, value?: string) => {
    if (value === undefined) input.removeAttribute(name);
    else if (input.getAttribute(name) !== value) input.setAttribute(name, value);
  };
  set("aria-label", field?.label ?? "Program keys");
  set("aria-placeholder", field?.placeholder);
  set("aria-multiline", field && String(field.multiline));
  set("aria-readonly", field?.readonly ? "true" : undefined);
  set("aria-describedby", field?.text);
}

/**
 * Name a key box for `owner`, or drop its name without `box`. The newest owner of a box names it: a picker
 * opened over the focused composer is read until it closes, then the composer is read again.
 */
export function nameKeys(store: ViewStore, owner: object, box?: HTMLTextAreaElement | HTMLInputElement, field?: FieldName) {
  const names = store.keyNames;
  const at = names.findIndex(name => name.owner === owner);
  const old = at < 0 ? undefined : names[at].box;
  if (box && field && at >= 0) names[at] = { owner, box, field };
  else if (box && field) names.push({ owner, box, field });
  else if (at >= 0) names.splice(at, 1);
  for (const each of new Set([old, box])) if (each) describe(each, names.filter(name => name.box === each).pop()?.field);
}

const pickerClose = "[data-picker-tab-close]";
const webButton = "a.cb-button[href]";
const modalCard = '.cb-ov-card[aria-modal="true"]';

function nativeControlKey(e: KeyboardEvent, target: HTMLElement, view: HTMLElement | null, root: HTMLElement) {
  if (e.metaKey || e.ctrlKey || e.altKey) return false;
  const composerSuggestions = '[data-composer-part="suggestions"] button';
  const filterButton = '[data-role="collab.view.composer.watch"] button';
  // These buttons use native activation; the editor still sends both Tab keys to the program.
  if (target.matches(composerSuggestions)) return e.key === "Tab" || !e.shiftKey;
  const area = view?.closest(".cb-main-area") ?? view;
  const panelJump = target.closest(".cb-scroll-dock") ||
    target.matches(".cb-scroll-view") && target.nextElementSibling?.matches(".cb-scroll-dock");
  const linkCard = e.key === "Tab" ? target.closest(`${modalCard}:has(${webButton})`) : null;
  const shellResult = target.closest('[data-role="collab.view.shell.result"]');
  // In a resizable panel, Tab reaches the separator instead of going to the program.
  if (e.key === "Tab" && target.tabIndex >= 0 && target.closest('.cb-ov-card[data-panel-resize]')?.querySelector('.cb-panel-resize:not([hidden])')) return true;
  // Rows above the tray, the member bar, sheet heads with start actions and the Usage legend contain native controls.
  if (!linkCard && !panelJump && !shellResult && !area?.contains(target) && (!target.closest(".cb-reader > .cb-dock") ||
    target.closest(".cb-tray, [data-composer-part='composer']")) &&
    !target.closest(`.cb-show-tabs, .cb-member-capsule, .cb-member-actions button, .cb-ov-head:has(> .cb-ov-start), [data-role="collab.view.context-legend"], [data-id="layer.branch-screen"] button, ${filterButton}, ${pickerClose}`)) return false;
  if (e.key !== "Tab") return !e.shiftKey && (e.key === "Enter" || e.key === " ") && target.matches("button");
  if (target.tabIndex < 0) return false;
  // Tab stays native if it can reach a control in this direction.
  const fromReaderToRail = target === view && e.shiftKey && root.querySelector(":scope > .cb-rail");
  const scope = linkCard ?? (target === view && area && !fromReaderToRail ? area : root);
  const direction = e.shiftKey ? globalThis.Node.DOCUMENT_POSITION_PRECEDING : globalThis.Node.DOCUMENT_POSITION_FOLLOWING;
  for (const el of scope.querySelectorAll<HTMLElement>("button, a[href], input, select, textarea, summary, [tabindex]")) {
    if (el.tabIndex < 0 || el.matches(":disabled") || el.closest("[inert]")) continue;
    if (target.compareDocumentPosition(el) & direction && el.checkVisibility({ visibilityProperty: true })) return true;
  }
  return target === view && !e.shiftKey && [...root.querySelectorAll<HTMLElement>(`${filterButton}, ${composerSuggestions}`)]
    .some(el => !el.closest("[inert]") && el.checkVisibility({ visibilityProperty: true }));
}

/**
 * Take the keys of one surface. `root` is the surface's element, `boxes` the hidden
 * elements that hold the keys and compose IME text at the focused caret.
 */
export function attach(store: ViewStore, root: HTMLElement, boxes: KeyBoxes, page: () => HTMLElement | null, followEnd: () => void): Keyboard {
  const { program } = store;
  const own = () => root.getRootNode() as ShadowRoot | Document;
  const focused = () => { const node = store.focus ? store.node(store.focus) : undefined; return isField(node) ? node : undefined; };
  const picked = () => {
    const tree = own();
    const local = (tree as Document).getSelection?.();
    const sel = local ?? root.ownerDocument.getSelection();
    if (!sel) return false;
    if (root.contains(sel.anchorNode)) return !sel.isCollapsed && !!sel.toString();
    // WebKit reports the shadow host as the document selection's anchor.
    if (local || !(tree instanceof ShadowRoot)) return false;
    const text = sel.toString();
    // The text area's own selection is not text of the page.
    if (text === idle || sel.isCollapsed && !text) return false;
    if (sel.getComposedRanges) {
      try {
        const range = sel.getComposedRanges({ shadowRoots: [tree] })[0];
        return !!range && (root.contains(range.startContainer) || root.contains(range.endContainer)) && !!sel.toString();
      } catch (error) {
        if (!(error instanceof TypeError)) throw error;
        // Older WebKit takes ShadowRoot arguments instead of an options object.
      }
    }
    return true;
  };
  // `input` is what the bytes do to the focused field's text.
  const write = (data: string, input?: Input) => {
    if (!data || !store.canAct()) return;
    const node = input && focused();
    program.write(data, local(node) ? store.record(node.id, input!) : undefined);
  };
  const secret = (node: Node) => node.kind === "input" && node.props.secret === true;
  const isBox = (target: EventTarget | null) => target === boxes.text || target === boxes.secret;
  // A touch keyboard acts on the selection it finds and a phone can draw its handles: there the box stays empty.
  const touch = root.ownerDocument.defaultView?.matchMedia?.("(pointer: coarse)");
  /** The box has the `idle` that `empty` put there, not one of the user's text. */
  let resting = false;
  const empty = (box: HTMLTextAreaElement | HTMLInputElement) => {
    resting = box === boxes.text && own().activeElement === box && !touch?.matches;
    box.value = resting ? idle : "";
    if (resting) box.select();
  };
  const entered = (e: Event) => {
    if (composing) return;
    const box = e.currentTarget as HTMLTextAreaElement | HTMLInputElement;
    // macOS lets its caret marks show in a window that gets the keys back, until the selection changes.
    box.setSelectionRange(0, 0);
    empty(box);
  };
  const keys = () => {
    const target = store.focus ? store.node(store.focus) : undefined;
    const el = target && takesFocus(target.props.role) ? byData(root, "id", target.id) : null;
    // Not drawn yet, a button asks again when it is.
    if (el) return el.focus({ preventScroll: true });
    if (store.tape && own().activeElement?.closest(".cb-task-tape")) return;
    const node = focused();
    const [box, other] = masked(node) ? [boxes.secret, boxes.text] : [boxes.text, boxes.secret];
    box.hidden = false;
    if (own().activeElement !== box) box.focus({ preventScroll: true });
    other.hidden = true;
  };
  const blankDraft = () => {
    const node = focused();
    return node?.kind === "editor" && inDock(store, node) && !model(store, node).text.trim();
  };
  // Only while the dock shows beside a side sheet (view.tsx fitReaderPanels) does the composer take
  // addressed edits; over the dock, unaddressed keys still belong to the sheet.
  const besideSheet = (node: Node) => node.kind === "editor" && inDock(store, node) &&
    root.dataset.sheet === "beside" && !root.querySelector(".cb-dock.cb-covered");
  // A dock field under a sheet keeps its focus but edits nothing locally: its keys go to the program.
  const underSheet = (node: Node) => inDock(store, node) && (!!root.querySelector(".cb-dock.cb-covered") ||
    root.dataset.sheet !== "beside" && !!root.querySelector(".cb-layer > .cb-overlay.at-side:is(.side-left, .side-right):not(.cb-hidden, .cb-sheet-exit)"));
  const local = (node?: Node): node is Node => native(store, node) && !underSheet(node);
  const searchField = (node: Node) => node.props.role === "collab.view.inbox.search" || node.props.role === "collab.view.tasks.search";

  // These fields take typed text and caret keys as edits, which are measured on the text they change.
  const addressed = (node?: Node): node is Node => local(node) && (besideSheet(node) || searchField(node));
  // The text of such a field is not known until the program answers: the next edit waits for it, and all after it.
  const later = (run: () => void, needed = addressed(focused())) => {
    const node = focused();
    if (!local(node) || !store.local(node.id).waits || !needed && !store.waiting()) return false;
    // Under a sheet the keys would go to the sheet.
    store.later(() => { if (local(focused())) run(); });
    return true;
  };

  // Address an edit to the search field or a field with a selection or a side sheet.
  // Otherwise send bytes for the program, which puts them at its caret.
  const typed = (text: string) => {
    text = clean(text);
    if (!text || later(() => typed(text))) return;
    const node = focused();
    if (local(node)) {
      const sel = selection(store, node);
      if (sel) return edit(store, node, Math.min(sel.anchor, sel.cursor), Math.max(sel.anchor, sel.cursor), text);
      if (addressed(node)) {
        const { cursor } = model(store, node);
        return edit(store, node, cursor, cursor, text);
      }
    }
    write(text, { type: "text", text });
  };

  const copyText = (node: Node, from: number, to: number) => {
    const text = model(store, node).text.slice(from, to);
    // A secret's selection copies its dots, never its text.
    return secret(node) ? "•".repeat(text.length) : text;
  };
  const copy = (node: Node, from: number, to: number) => {
    void navigator.clipboard?.writeText(copyText(node, from, to)).catch(() => undefined);
  };

  // A key that native editing takes; true when it was taken.
  const editKey = (e: KeyboardEvent, node: Node) => {
    const dom = store.fields.get(node.id);
    const { text } = model(store, node);
    const sel = selection(store, node);
    const caret = sel?.cursor ?? model(store, node).cursor;
    const primary = program.mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
    const plain = !e.metaKey && !e.ctrlKey && !e.altKey;
    const wordMod = program.mac ? e.altKey && !e.metaKey && !e.ctrlKey : e.ctrlKey && !e.altKey && !e.metaKey;
    const from = sel ? Math.min(sel.anchor, sel.cursor) : caret, to = sel ? Math.max(sel.anchor, sel.cursor) : caret;
    const extend = (target: number | undefined) => {
      if (target === undefined) return false;
      select(store, node, sel?.anchor ?? caret, target);
      return true;
    };
    // An empty field has nothing to select: its keys stay the program's. So do they while only the program knows the text.
    if (!text || !sel && store.local(node.id).waits) return false;
    if (searchField(node) && plain && !e.shiftKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) return false;
    if (primary && !e.shiftKey && !e.altKey && e.code === "KeyA") return select(store, node, 0, text.length), true;
    if (e.shiftKey) {
      const lineEdge = program.mac ? e.metaKey && !e.altKey && !e.ctrlKey : plain;
      if ((e.key === "ArrowLeft" || e.key === "ArrowRight") && (plain || wordMod)) {
        const dir = e.key === "ArrowLeft" ? -1 : 1;
        return extend(wordMod ? word(text, caret, dir) : dir < 0 ? previous(text, caret) : next(text, caret));
      }
      if (program.mac && lineEdge && (e.key === "ArrowLeft" || e.key === "ArrowRight")) return extend(dom?.edge(caret, e.key === "ArrowLeft" ? -1 : 1));
      if (!program.mac && lineEdge && (e.key === "Home" || e.key === "End")) return extend(dom?.edge(caret, e.key === "Home" ? -1 : 1));
      const whole = program.mac ? e.metaKey && (e.key === "ArrowUp" || e.key === "ArrowDown") : e.ctrlKey && (e.key === "Home" || e.key === "End");
      if (whole) return extend(e.key === "ArrowUp" || e.key === "Home" ? 0 : text.length);
      if (plain && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
        const dir = e.key === "ArrowUp" ? -1 : 1;
        return extend(dom?.line(caret, dir) ?? (dir < 0 ? 0 : text.length));
      }
      return false;
    }
    if (sel) {
      if (plain && (e.key === "ArrowLeft" || e.key === "ArrowUp")) return edit(store, node, from, from), true;
      if (plain && (e.key === "ArrowRight" || e.key === "ArrowDown")) return edit(store, node, to, to), true;
      if (e.key === "Backspace" || e.key === "Delete") return edit(store, node, from, to), true;
      if ((primary || !program.mac && e.ctrlKey) && !e.altKey && e.code === "KeyX") return copy(node, from, to), edit(store, node, from, to), true;
      if (primary && !e.altKey && e.code === "KeyC") return copy(node, from, to), true;
      return false;
    }
    if (plain && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
      const target = dom?.line(caret, e.key === "ArrowUp" ? -1 : 1);
      return target !== undefined && (place(store, node, target), true);
    }
    if (plain && addressed(node)) {
      if (e.key === "ArrowLeft" || e.key === "ArrowRight") return place(store, node, e.key === "ArrowLeft" ? previous(text, caret) : next(text, caret)), true;
      if (e.key === "Backspace") return edit(store, node, previous(text, caret), caret), true;
      if (e.key === "Delete") return edit(store, node, caret, next(text, caret)), true;
    }
    const edgeKey = program.mac ? e.metaKey && !e.altKey && !e.ctrlKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")
      : plain && (e.key === "Home" || e.key === "End");
    if (edgeKey && dom) return place(store, node, dom.edge(caret, e.key === "ArrowLeft" || e.key === "Home" ? -1 : 1)), true;
    if (program.mac && e.altKey && !e.metaKey && !e.ctrlKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
      // ⌥↑/⌥↓ go to the paragraph's start or end, or the next one's when already there.
      const up = e.key === "ArrowUp";
      if (up ? caret === 0 : caret === text.length) return false;
      const target = up ? text.lastIndexOf("\n", caret - (caret > 0 && text[caret - 1] === "\n" ? 2 : 1)) + 1
        : (text.indexOf("\n", caret + (text[caret] === "\n" ? 1 : 0)) + 1 || text.length + 1) - 1;
      return place(store, node, target), true;
    }
    return false;
  };

  const keydown = (e: KeyboardEvent) => {
    if (e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
    const target = e.target as HTMLElement;
    if (isBox(target) && /^(?:Enter|Tab|Backspace|Delete|Home|End|Arrow.*)$/.test(e.key) && later(() => pressed(e, target))) return e.preventDefault();
    pressed(e, target);
  };
  const pressed = (e: KeyboardEvent, target: HTMLElement) => {
    // Leave browser keys alone even while the Tape owns the surface's keys.
    if (/^F(?:[1-9]|1[0-2])$/.test(e.key) || e.metaKey && store.tape) return;
    if (!isBox(target) && target.matches("input, textarea, select, [contenteditable]")) return;
    if ((e.key === "ArrowUp" || e.key === "ArrowDown" || e.key === "Escape") && !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey &&
      root.querySelector('[data-role="collab.view.overlay.hotkeys"]:not(.cb-sheet-exit), [data-role="collab.view.dialog.choices"]')) {
      const data = encode(e, program.keys);
      if (data !== undefined) write(data);
      return e.preventDefault(), keys();
    }
    if (isBox(target) && e.key === "Tab" && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey) {
      // A picker can offer Close as the first control. A modal web link also takes native focus.
      const first = root.querySelector<HTMLElement>(
        `${pickerClose}, [data-id="layer.branch-screen"] button[aria-label="Copy commit id"], ${modalCard} ${webButton}`);
      if (first?.checkVisibility() && !first.closest("[inert]")) {
        e.preventDefault();
        first.focus();
        return;
      }
    }
    // A provider row selects on click or Space. Enter runs the dialog's action.
    const providerEnter = e.key === "Enter" && target.closest('[data-role="collab.view.dialog.choices"]');
    if (!providerEnter && (e.key === "Tab" || e.key === "Enter" || e.key === " ") && nativeControlKey(e, target, page(), root)) return;
    if (store.tape?.(e)) return e.preventDefault(), keys();
    if (store.tray.key(e, blankDraft)) return e.preventDefault(), keys();
    const node = focused();
    const primary = program.mac ? e.metaKey : e.ctrlKey;
    const plain = !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey;
    if (e.key === "Enter" && plain && store.files && local(node) && store.files.wait(node.id)) return e.preventDefault();
    const view = page();
    if (target === view && (plain || e.key === " " && e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey) &&
      ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "].includes(e.key)) {
      if (e.key === "PageUp" || e.key === "PageDown" || e.key === " ") {
        const height = visibleHeight(view);
        if (height < view.clientHeight) {
          e.preventDefault();
          placed(view, view.scrollTop + (e.key === "PageUp" || e.shiftKey ? -1 : 1) * height * 0.9);
        }
      }
      return;
    }
    // Copy a selection of the page in the browser; paste goes as a paste, not as a key.
    if (primary && !e.altKey && e.code === "KeyC" && !(local(node) && selection(store, node)) && picked()) return;
    if (primary && !e.altKey && !e.shiftKey && e.code === "KeyV") return keys();
    if (isBox(target) && e.key === "Enter" && !e.metaKey && !e.ctrlKey && native(store, node) && besideSheet(node)) {
      if (e.shiftKey || e.altKey) return e.preventDefault(), typed("\n");
      // An empty composer's Enter goes to the program as a key: it opens the row picked in a side panel.
      const { text } = model(store, node);
      if (text.trim() && send(store, node.id, text)) {
        e.preventDefault();
        if (returnsToEnd(store, node)) followEnd();
        return;
      }
    }
    if (local(node) && editKey(e, node)) return e.preventDefault(), keys();
    const undo = program.features.has("undo") && local(node) && e.code === "KeyZ" && !e.altKey &&
      (primary || program.mac && e.ctrlKey);
    if (undo) {
      e.preventDefault();
      // Tern has no redo event: the program gets Ctrl+Shift+Z, for ⇧⌘Z too.
      if (e.shiftKey) write("\x1b[122;6u", { type: "unknown" });
      else store.emit({ ev: "undo", id: node!.id });
      patch(store, node!.id, { sel: undefined });
      return keys();
    }
    // In an inline surface's dock composer, PgUp and PgDn page `main` unless an overlay is open at its caret.
    if ((e.key === "PageUp" || e.key === "PageDown") && plain && node?.kind === "editor" &&
      (store.surface.options.mode ?? "inline") === "inline" && inDock(store, node) && !caretOverlay(store, node.id)) {
      if (view) {
        e.preventDefault();
        placed(view, view.scrollTop + (e.key === "PageUp" ? -1 : 1) * visibleHeight(view) * 0.9);
        return;
      }
    }
    // Keep Mac field movement and deletion. Other unhandled Command chords belong to the browser.
    if (e.metaKey && !(program.mac && local(node) && !e.ctrlKey && !e.altKey &&
      /^(?:Backspace|Arrow(?:Left|Right|Up|Down))$/.test(e.key))) return;
    const data = encode(e, program.keys);
    if (data === undefined) return;
    // Plain text waits for the text area's `input`, which composes dead keys. AltGr text on Windows comes with Ctrl and Alt.
    const text = [...e.key].length === 1 && (e.getModifierState("AltGraph") || !e.ctrlKey && !e.metaKey && (!e.altKey || program.mac));
    if (text && isBox(target)) return;
    e.preventDefault();
    if (text) return keys(), typed(e.key);
    // A plain Return in the dock composer goes to the live end before the reply arrives.
    if (e.key === "Enter" && plain && node?.kind === "editor" && isBox(target) && !caretOverlay(store, node.id) &&
      (store.surface.options.mode ?? "inline") === "inline" && returnsToEnd(store, node)) followEnd();
    const known = plain && (e.key !== "Enter" || node?.props.sendable === true) ? knownKeys[e.key] : undefined;
    write(data, { type: known ?? "unknown" });
    keys();
  };

  const beforeInput = (event: Event) => {
    const e = event as InputEvent;
    const box = e.currentTarget as HTMLTextAreaElement | HTMLInputElement;
    // The input replaces a selected character; beside a caret the character stays.
    resting = box.value === idle && box.selectionStart === box.selectionEnd;
    if (box !== boxes.text ||!e.cancelable || e.isComposing || composing || e.inputType !== "insertText") return;
    const node = focused();
    if (!local(node)) return;
    const prefix = str(node.props.shellPrefix);
    if (!prefix || e.data !== prefix[0]) return;
    // The prefix starts a shell command only in an empty field, else it is a letter of the message.
    const start = () => { const node = focused(); typed(node && !model(store, node).text ? prefix : prefix[0]); };
    if (later(start, true)) return e.preventDefault();
    if (model(store, node).text) return;
    e.preventDefault();
    start();
  };
  const inputted = (e: Event) => {
    if ((e as InputEvent).isComposing || composing) return;
    const box = e.currentTarget as HTMLTextAreaElement | HTMLInputElement;
    let value = box.value;
    if (resting) value = value.startsWith(idle) ? value.slice(idle.length) : value.endsWith(idle) ? value.slice(0, -idle.length) : value;
    empty(box);
    typed(value);
  };
  let composing = false;
  /** A key's composed text has its field, until the release of the key. */
  let held = false;
  // The composed text belongs to the field it started in: once the store ends the composition, it goes nowhere.
  const hold = () => {
    held = true;
    const node = focused();
    store.composition = { id: node?.id ?? null, secret: masked(node) };
  };
  const start = () => {
    composing = true;
    hold();
  };
  // A dead key's letter has no start in WebKitGTK, only this key. The key of a composition that ended keeps its field.
  const composed = (e: Event) => { if (!held && (e as KeyboardEvent).keyCode === 229) hold(); };
  const update = (e: CompositionEvent) => {
    const id = store.composition?.id;
    if (id) store.setLocal(id, { ...store.local(id), preedit: e.data || undefined });
  };
  const end = (e: CompositionEvent) => {
    const box = e.currentTarget as HTMLTextAreaElement | HTMLInputElement;
    const owner = store.composition;
    // Text of the box that another field left does not go to the field that has the keys now.
    const owned = (owner || !held) && box === (masked(focused()) ? boxes.secret : boxes.text);
    composing = false;
    empty(box);
    store.endComposition();
    // WebKitGTK can send an IME's text in a second end, with no start, after the empty end of its composition.
    store.composition = owner;
    if (owned) typed(e.data);
  };
  // The text comes before the release of its key.
  const keyup = () => {
    if (composing) return;
    held = false;
    store.endComposition();
  };
  const fileField = (node?: Node): node is Node => node?.kind === "editor" && local(node) && !!store.files?.accepts(node.id, node.props.ref);
  const addFiles = (node: Node, files: FileList) => {
    const field = store.fields.get(node.id), focus = store.focus, ref = node.props.ref;
    if (!field || !store.files) return;
    const at = () => {
      const current = store.node(node.id);
      return field === store.fields.get(node.id) && focus === store.focus && fileField(current) && current.props.ref === ref ? current : undefined;
    };
    store.files.add({ id: node.id, current: () => !!at(), insert(text) {
      const current = at();
      // The program already received these keys or edits, but the last frame does not include them yet.
      if (!current || store.unconfirmed(current.id)) return false;
      const cursor = selection(store, current)?.cursor ?? model(store, current).cursor;
      edit(store, current, cursor, cursor, text);
      return true;
    } }, Array.from(files));
  };
  const pasted = (e: ClipboardEvent) => {
    if (e.defaultPrevented) return;
    const target = e.target as HTMLElement;
    if (!isBox(target) && target.matches("input, textarea, select, [contenteditable]")) return;
    e.preventDefault();
    const text = e.clipboardData?.getData("text/plain") ?? "";
    const node = focused();
    const files = e.clipboardData?.files;
    if (!text && files?.length && fileField(node)) return addFiles(node, files);
    if (text) put(text);
  };
  const put = (text: string) => {
    if (later(() => put(text))) return;
    const node = focused();
    const sel = local(node) ? selection(store, node) : undefined;
    if (node && sel) edit(store, node, Math.min(sel.anchor, sel.cursor), Math.max(sel.anchor, sel.cursor), clean(text));
    else if (addressed(node)) typed(text);
    // The program draws a mark for a long text or a file.
    else write(paste(text, program.keys), text.length > 200 || isPath(text) ? { type: "unknown" } : { type: "text", text: clean(text) });
    keys();
  };
  let highlighted: HTMLElement | null = null;
  const highlight = (element: HTMLElement | null) => {
    if (highlighted === element) return;
    highlighted?.removeAttribute("data-file-drop");
    highlighted = element;
    highlighted?.setAttribute("data-file-drop", "");
  };
  const over = (e: DragEvent) => {
    const transfer = e.dataTransfer;
    if (!transfer?.types.includes("Files")) return;
    const el = (e.target as Element).closest<HTMLElement>(".cb-editor[data-id]");
    const node = el?.dataset.id ? store.node(el.dataset.id) : undefined;
    if (!el || !fileField(node)) return highlight(null);
    e.preventDefault();
    transfer.dropEffect = "copy";
    highlight(el);
  };
  const drop = (e: DragEvent) => {
    const files = e.dataTransfer?.files;
    highlight(null);
    if (!files?.length) return;
    const el = (e.target as Element).closest<HTMLElement>(".cb-editor[data-id]");
    const node = el?.dataset.id ? store.node(el.dataset.id) : undefined;
    if (!fileField(node)) return;
    e.preventDefault();
    addFiles(node, files);
  };
  const leave = (e: DragEvent) => {
    if (!highlighted?.contains(e.relatedTarget as globalThis.Node | null)) highlight(null);
  };
  const clipboardField = (e: Event) => {
    const node = focused();
    return e.target === own().activeElement && local(node) ? node : undefined;
  };
  const beforeCopy = (e: Event) => {
    // WebKit enables its menu command when this event is canceled, even though the key box is empty.
    const node = clipboardField(e);
    if (node && selection(store, node)) e.preventDefault();
  };
  const copied = (e: ClipboardEvent) => {
    if (!isBox(e.target) || e.defaultPrevented) return;
    e.preventDefault();
    const node = clipboardField(e);
    const sel = node && selection(store, node);
    if (!node || !sel || !e.clipboardData) return;
    const from = Math.min(sel.anchor, sel.cursor), to = Math.max(sel.anchor, sel.cursor);
    e.clipboardData.setData("text/plain", copyText(node, from, to));
    if (e.type === "cut") edit(store, node, from, to);
  };
  // A press on the surface gives it the keys, unless it selected text of the page.
  const released = (e: PointerEvent) => {
    if (e.button !== 0) return;
    setTimeout(() => {
      const active = own().activeElement as HTMLElement | null;
      if (!root.isConnected || picked() || active?.matches("input, textarea, select, [contenteditable]") && !isBox(active)) return;
      keys();
    });
  };
  // On the root of the surface's tree, so the views' own handlers (a button's Enter) run first.
  const top = own();
  const inside = (listener: (e: never) => void) => ((e: Event) => { if (root.contains(e.target as globalThis.Node)) listener(e as never); }) as EventListener;
  const listeners: [string, EventListener][] = [
    ["keydown", inside(keydown)], ["paste", inside(pasted)], ["copy", inside(copied)], ["cut", inside(copied)], ["pointerup", inside(released)],
  ];
  if (store.files) listeners.push(["dragover", inside(over)], ["dragleave", inside(leave)], ["drop", inside(drop)]);
  for (const [type, listener] of listeners) top.addEventListener(type, listener);
  const boxListeners: [string, EventListener][] = [
    ["beforeinput", beforeInput], ["input", inputted], ["compositionstart", start], ["compositionupdate", update as EventListener], ["compositionend", end as EventListener],
    ["beforecopy", beforeCopy], ["beforecut", beforeCopy], ["focus", entered], ["keydown", composed], ["keyup", keyup],
  ];
  for (const box of [boxes.text, boxes.secret]) for (const [type, listener] of boxListeners) box.addEventListener(type, listener);
  return {
    focus: keys,
    focusUnlessSelected() { if (!picked()) keys(); },
    dispose() {
      highlight(null);
      for (const [type, listener] of listeners) top.removeEventListener(type, listener);
      for (const box of [boxes.text, boxes.secret]) for (const [type, listener] of boxListeners) box.removeEventListener(type, listener);
    },
  };
}

function inDock(store: ViewStore, node: Node) {
  for (let at: Node | undefined = node; at; at = store.node(at.parent)) if (at.id === "dock" && at.parent === store.surface.id) return true;
  return false;
}

function returnsToEnd(store: ViewStore, node: Node) {
  for (let at: Node | undefined = node; at; at = store.node(at.parent)) {
    if (at.props.stay === true) return false;
    if (at.id === "dock" && at.parent === store.surface.id) return true;
  }
  return false;
}

// An `overlay` or `picker` whose `anchor` is this editor's caret keeps PgUp and PgDn (Tern elements/lists).
function caretOverlay(store: ViewStore, id: string) {
  const open = (nodeId: string): boolean => {
    const node = store.node(nodeId);
    if (!node) return false;
    const anchor = node.props.anchor;
    if (typeof anchor === "object" && anchor !== null && (anchor as Record<string, unknown>).caret === id && node.props.hidden !== true) return true;
    return node.children.some(open);
  };
  return open("layer");
}
