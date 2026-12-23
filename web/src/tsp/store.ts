import { type Delta, type Node, type Surface } from "../engine";
import type { EventBody, NodeView, Renderers, Roles } from "./common";
import { clamp, keptCount, masked, type FieldFiles, type FieldName, type KeyBoxes } from "./input/fields";
import { Controls } from "./input/form";
import type { KeyModes } from "./input/keys";
import { TrayKeys } from "./input/tray-keys";
import type { SheetMotion } from "./kinds/sheet-motion";

const empty: readonly string[] = [];
const regions = new Set(["main", "dock", "layer"]);
export type SurfaceEvent = EventBody & { sf: string };

/** What one program said and asked for, shared by its surfaces. */
export interface Program {
  /** The program features of its last `hello`: `edit`, `undo`, `send`. */
  features: ReadonlySet<string>;
  keys: KeyModes;
  /** ⌘ is the primary modifier, else Ctrl. */
  mac: boolean;
  /** Writes bytes to the program's input, as Tern writes keys to the pty. */
  write(data: string): void;
}

export type FieldValue = { readonly text: string; readonly cursor: number };
/** A value a field should echo. The empty one a send expects holds the sent text and the field's `kept` then. */
export type FieldEcho = FieldValue & { readonly sent?: { readonly text: string; readonly kept: number } };
interface FieldModel { readonly base: FieldValue; readonly pending: readonly FieldEcho[] }
/** A field's state that only the view keeps. Offsets are UTF-16, in the text the program will hold. */
export interface FieldLocal {
  readonly focused?: boolean;
  /** The native selection, drawn instead of `cursor` and `anchor` while the text is `source`. */
  readonly sel?: { anchor: number; cursor: number; source: string };
  /** The last drawn value and the expected echoes of edits or a send, in order. */
  readonly model?: FieldModel;
  /** Text typed at `at`, drawn until a frame shows it; `secret` is the field's when it was typed. */
  readonly ahead?: { at: number; text: string; secret: boolean };
  readonly preedit?: string;
  /** The secret's eye, flipped while `reveal` was `prop`: a change of the prop owns it again. */
  readonly revealed?: { on: boolean; prop: unknown };
}

/** What native editing asks of a field's drawing: only it knows where the text wraps. */
export interface FieldDom {
  /** The offset on the drawn line above or below `offset`, or undefined on the first or last one. */
  line(offset: number, dir: -1 | 1): number | undefined;
  /** The start or end of the drawn line that holds `offset`. */
  edge(offset: number, side: -1 | 1): number;
}

const none: FieldLocal = {};
const formEvents = new Set(["action", "select", "activate", "change"]);
const text = (node?: Node) => typeof node?.props.text === "string" ? node.props.text : "";

/**
 * The model once the program counts more refused sends than a pending send knew. A refused text stays,
 * and what was typed since joins its end, also in the next send. The count does not say which send it was:
 * the one whose texts hold the drawn value, else the first.
 */
function afterRefusal(model: FieldModel, kept: number, matches: (field: FieldValue) => boolean): FieldModel {
  let first: FieldModel | undefined;
  for (const [at, { sent }] of model.pending.entries()) {
    if (!sent || sent.kept >= kept) continue;
    const { text } = sent, rest = model.pending.slice(at + 1), next = rest.findIndex(field => field.sent);
    const pending = rest.map((field, i): FieldEcho => {
      if (field.sent) return { ...field, sent: { text: i === next ? text + field.sent.text : field.sent.text, kept: sent.kept + 1 } };
      return next < 0 || i < next ? { text: text + field.text, cursor: text.length + field.cursor } : field;
    });
    const found = afterRefusal({ base: { text, cursor: text.length }, pending }, kept, matches);
    if (matches(found.base) || found.pending.some(matches)) return found;
    first ??= found;
  }
  return first ?? model;
}

// Text typed ahead goes this long after the first frame since the last key, if no frame shows it.
export const aheadMs = 5000;

type Press = { id: string; element: HTMLElement; branch: string[]; action: string; resolve: (node: Node) => string | undefined; key?: string; cancelled: boolean };

export class ViewStore {
  readonly #listeners = new Map<string, Set<() => void>>();
  #frameListeners?: Set<(delta?: Delta) => void>;
  /** The node versions a protocol error was sent for. */
  readonly #reported = new WeakSet<Node>();
  readonly #local = new Map<string, FieldLocal>();
  readonly fields = new Map<string, FieldDom>();
  readonly tray = new TrayKeys(this);
  sheets?: SheetMotion;
  sheetMotionReady = false;
  #firstPaint = 0;
  #press?: Press;
  /** The `el` checkboxes and radios the user flipped. */
  readonly controls: Controls = new Controls(this);
  #live = true;
  /** Each field's wait for a frame that shows its typed-ahead text. */
  readonly #aheadTimers = new Map<string, ReturnType<typeof setTimeout>>();
  /** The node the `focus` op named: it shows the live caret and takes IME and native editing. */
  focus: string | null = null;
  /** Runs after a frame moved the focus. */
  onFocus?: () => void;
  /** The hidden elements that hold the surface's keys and compose IME text at the focused caret. */
  ime?: KeyBoxes;
  /** The views that name a key box, oldest first; see `nameKeys`. */
  readonly keyNames: { owner: object; box: HTMLTextAreaElement | HTMLInputElement; field: FieldName }[] = [];
  /** Gives the surface the keys. */
  keys?: () => void;
  /** The Work Tape's keys while it shows: true when it took the key. It takes them before every other view. */
  tape?: (e: KeyboardEvent) => boolean;
  /**
   * The field an IME composition started in, null for the program's keys, and whether it was masked.
   * A change of focus, of the node or of its masking ends it: its text then goes nowhere.
   */
  composition?: { id: string | null; secret: boolean };

  /** `roles` draw a node of a known kind by its `role` instead: `collab.view.tray` on a `col`. */
  constructor(readonly surface: Surface, readonly kinds: Renderers, private readonly send: (event: SurfaceEvent) => void, readonly program: Program,
    readonly roles: Roles = {}, readonly files?: FieldFiles) {}

  local = (id: string) => this.#local.get(id) ?? none;

  setLocal(id: string, next: FieldLocal) {
    if (this.#local.get(id) === next) return;
    this.#local.set(id, next);
    this.notify(id);
  }

  /** Typed text draws at `at` until a frame shows it; a key starts its wait again. */
  typeAhead(id: string, ahead?: { at: number; text: string }) {
    clearTimeout(this.#aheadTimers.get(id));
    this.#aheadTimers.delete(id);
    this.setLocal(id, { ...this.local(id), ahead: ahead && { ...ahead, secret: this.node(id)?.props.secret === true } });
  }

  endComposition() {
    const id = this.composition?.id;
    this.composition = undefined;
    if (id && this.#local.get(id)?.preedit) this.setLocal(id, { ...this.local(id), preedit: undefined });
  }

  // A field's local state belongs to the node it was made for: it goes with a `del`, an `add` that reuses the ID, or a reset.
  #forget(id: string) {
    clearTimeout(this.#aheadTimers.get(id));
    this.#aheadTimers.delete(id);
    if (this.composition?.id === id) this.composition = undefined;
    if (!this.#local.delete(id)) return;
    if (id === this.focus && this.node(id)) this.#local.set(id, { focused: true });
    this.notify(id);
  }

  #focus(id: string | null) {
    const previous = this.focus;
    this.focus = id;
    if (id !== previous) this.endComposition();
    if (previous && this.node(previous)) this.setLocal(previous, { ...this.local(previous), focused: undefined, preedit: undefined });
    if (id) this.setLocal(id, { ...this.local(id), focused: true });
    this.onFocus?.();
  }

  notify(id: string) { this.#listeners.get(id)?.forEach(notify => notify()); }

  node = (id: string) => this.surface.node(id);
  roots = () => this.#roots;
  #roots: readonly string[] = empty;

  subscribe(id: string, listener: () => void) {
    const listeners = this.#listeners.get(id) ?? new Set();
    this.#listeners.set(id, listeners);
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
      if (!listeners.size) this.#listeners.delete(id);
    };
  }

  subscribeFrames(listener: (delta?: Delta) => void) {
    const listeners = this.#frameListeners ??= new Set();
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
      if (!listeners.size) this.#frameListeners = undefined;
    };
  }

  update(delta?: Delta) {
    this.#roots = this.surface.roots;
    if (delta && !delta.error) this.sheets?.beforeDraw(this, delta);
    const press = this.#press;
    if (press && (!delta || delta.reset || !this.#matches(press) ||
      delta.changes.some(change => change.type === "del" && press.branch.includes(change.id)))) press.cancelled = true;
    if (delta && !delta.error) this.controls.sync(delta);
    this.#effects(delta);
    this.#frameListeners?.forEach(listener => listener(delta));
    if (!delta || delta.reset || delta.error) {
      this.#listeners.forEach(listeners => listeners.forEach(notify => notify()));
      return;
    }
    const touched = new Set<string>();
    for (const change of delta.changes) {
      touched.add(change.id);
      if (change.type === "add" || change.type === "del" || change.type === "move") touched.add(change.parent);
      if (change.type === "move") touched.add(change.from);
    }
    for (const id of touched) this.#listeners.get(id)?.forEach(notify => notify());
  }

  enableSheetMotionAfterPaint() {
    if (!this.#firstPaint) this.#firstPaint = requestAnimationFrame(() => { this.sheetMotionReady = true; });
  }

  close() {
    this.#live = false;
    cancelAnimationFrame(this.#firstPaint);
    this.sheets?.dispose();
    this.#press = undefined;
    this.#aheadTimers.forEach(clearTimeout);
  }

  restoreComposer(surface: HTMLElement) {
    const editor = Array.from(surface.querySelectorAll<HTMLElement>(".cb-dock .cb-editor[data-id]"))
      .find(el => this.canAct(el.dataset.id))?.dataset.id;
    this.#focus(editor ?? null);
    this.keys?.();
  }

  #reconcileField(id: string, node: Node | undefined, local: FieldLocal) {
    let { model } = local;
    if (!model) return;
    if (node?.props.readonly === true || node?.props.secret === true) {
      this.#local.set(id, { ...local, model: undefined });
      return;
    }
    const value = text(node), cursor = clamp(value, node?.props.cursor);
    const matches = (field: FieldValue) => field.text === value && field.cursor === cursor;
    const refused = afterRefusal(model, keptCount(node), matches);
    if (refused !== model) {
      model = refused;
      this.#local.set(id, { ...local, model: model.pending.length ? model : undefined });
    }
    if (matches(model.base)) return;
    // A repeated value can be the first echo, with later edits still in flight.
    const echoed = model.pending.findIndex(matches);
    this.#local.set(id, { ...local, model: echoed >= 0 && echoed < model.pending.length - 1
      ? { base: { text: value, cursor }, pending: model.pending.slice(echoed + 1) } : undefined });
  }

  // The frame's effects reach the view here: `focus` is the field's; `reveal` and `scroll` the viewport's.
  #effects(delta?: Delta) {
    if (delta && !delta.error) this.#prune(delta);
    for (const effect of delta?.effects ?? []) if (effect.type === "focus") this.#focus(effect.id);
    // A frame that drops the focused field clears the focus.
    if (this.focus && !this.node(this.focus)) this.#focus(null);
    if (!delta || delta.error) return;
    for (const [id, local] of this.#local) {
      const ahead = local.ahead, node = this.node(id);
      if (!ahead || !node) continue;
      const value = text(node);
      if (value.startsWith(ahead.text, ahead.at)) {
        this.typeAhead(id, undefined);
        continue;
      }
      // A frame may show only the first keys: the rest stays ahead, at the caret after them.
      const shown = clamp(value, node.props.cursor) - ahead.at;
      if (shown > 0 && shown < ahead.text.length && value.startsWith(ahead.text.slice(0, shown), ahead.at))
        this.setLocal(id, { ...local, ahead: { ...ahead, at: ahead.at + shown, text: ahead.text.slice(shown) } });
      if (!this.#aheadTimers.has(id)) this.#aheadTimers.set(id, setTimeout(() => this.typeAhead(id, undefined), aheadMs));
    }
  }

  #prune(delta: Delta) {
    const added = (id: string) => {
      this.#forget(id);
      this.node(id)?.children.forEach(added);
    };
    let deleted = !!delta.reset;
    for (const change of delta.changes) {
      if (change.type === "add") added(change.id);
      else if (change.type === "del") deleted = true;
      // Text typed into a secret is not drawn after the field stops being one, nor the other way.
      else if (change.type === "set" || change.type === "text" || change.type === "splice") {
        const local = this.#local.get(change.id);
        if (!local && this.composition?.id !== change.id) continue;
        const node = this.node(change.id);
        if (local?.model) this.#reconcileField(change.id, node, local);
        const ahead = local?.ahead, secret = node?.props.secret === true;
        if (ahead && ahead.secret !== secret) this.typeAhead(change.id, undefined);
        if (this.composition?.id === change.id && this.composition.secret !== masked(node)) this.endComposition();
      }
    }
    if (deleted) for (const id of [...this.#local.keys()]) if (delta.reset || !this.node(id)) this.#forget(id);
  }

  canAct(id?: string) {
    if (!this.#live || this.surface.options.listen === false) return false;
    if (!id) return true;
    // A node of a kind the library does not draw, and all it holds, takes no action;
    // a prop it does not know does not stop one, as in Tern (fixtures/unknown-prop.jsonl).
    if (!this.node(id)) return false;
    for (let node = this.node(id); node; node = this.node(node.parent)) {
      if (!Object.hasOwn(this.kinds, node.kind)) return false;
      if (node.parent === this.surface.id && regions.has(node.id)) continue;
      if (node.props.hidden === true || node.props.disabled === true) return false;
    }
    return true;
  }

  /** A protocol `error` about `node`, once per version of it: it is no user action, so a surface that hides or does not listen still sends it. */
  report(node: Node, msg: string) {
    if (!this.#live || this.#reported.has(node)) return;
    this.#reported.add(node);
    this.send({ ev: "error", id: node.id, msg, sf: this.surface.id });
  }

  emit(event: EventBody) {
    if (!this.canAct(event.id)) return;
    // An action named `name=value` goes as `act` and `value`.
    const act = event.ev === "action" && typeof event.act === "string" ? event.act : "";
    const split = act.indexOf("=");
    if (split >= 0) event = { ...event, act: act.slice(0, split), value: act.slice(split + 1) };
    // An event from inside an `el` form carries the form's controls as drawn.
    const values = formEvents.has(event.ev) && event.id ? this.controls.values(event.id) : undefined;
    if (values) event = { ...event, values };
    this.send({ ...event, sf: this.surface.id });
  }

  #matches(press: Press) {
    const node = this.node(press.id);
    return node && this.canAct(press.id) && press.resolve(node) === press.action;
  }

  press(id: string, resolve: (node: Node) => string | undefined, activate: (action: string) => void): ReturnType<NodeView["press"]> {
    const read = () => {
      const node = this.node(id);
      return node && this.canAct(id) ? resolve(node) : undefined;
    };
    const start = (element: HTMLElement, key?: string) => {
      const action = read();
      const branch: string[] = [];
      for (let node = this.node(id); node; node = this.node(node.parent)) branch.push(node.id);
      this.#press = { id, element, action: action ?? "", branch, resolve, key, cancelled: action === undefined };
    };
    const cancel = (e: { currentTarget: HTMLElement }) => {
      if (this.#press?.element === e.currentTarget) this.#press.cancelled = true;
    };
    const finish = (element: HTMLElement, key?: string, direct = false) => {
      const press = this.#press;
      this.#press = undefined;
      const action = read();
      if (action === undefined || (press ? press.cancelled || press.element !== element || press.id !== id ||
        press.action !== action || press.key !== key : !direct)) return;
      activate(action);
    };
    return {
      onPointerDown: e => { if (e.button === 0) start(e.currentTarget); },
      onPointerCancel: cancel,
      // A touch can move focus after pointerup but before click. Only a keyboard press needs focus until release.
      onBlur: e => { if (this.#press?.key !== undefined) cancel(e); },
      onKeyDown: e => {
        if (e.target !== e.currentTarget || (e.key !== "Enter" && e.key !== " ")) return;
        e.preventDefault();
        if (!e.repeat) start(e.currentTarget, e.key);
      },
      onKeyUp: e => {
        if (e.target !== e.currentTarget || (e.key !== "Enter" && e.key !== " ")) return;
        e.preventDefault();
        finish(e.currentTarget, e.key);
      },
      // As Tern does, a double click's second click sends no action: each press of a button or key does.
      onClick: e => {
        if (e.detail <= 1) finish(e.currentTarget, undefined, e.detail === 0);
        else this.#press = undefined;
      },
    };
  }
}
