import { flushSync } from "react-dom";
import { type Delta, type Node, type Surface } from "../engine";
import type { EventBody, NodeView, Renderers, Roles } from "./common";
import { drawn, isField, keptCount, masked, type FieldFiles, type FieldName, type KeyBoxes } from "./input/fields";
import { Controls } from "./input/form";
import type { KeyModes } from "./input/keys";
import { TrayKeys } from "./input/tray-keys";
import { apply, type FieldValue, type Input } from "./input/typed";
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
  /** Writes bytes to the program's input, as Tern writes keys to the pty. `typed` is the input's number, if it has one. */
  write(data: string, typed?: number): void;
  /** The connection ended: no frame will confirm what is typed from now on. */
  ended?: boolean;
}

/** A field's state that only the view keeps. Offsets are UTF-16, in the text the program will hold. */
export interface FieldLocal {
  readonly focused?: boolean;
  /** The native selection, drawn instead of `cursor` and `anchor` while the text is `source`. */
  readonly sel?: { anchor: number; cursor: number; source: string };
  /** The frame's value with the inputs that the frame does not have yet, drawn instead of it. */
  readonly value?: FieldValue;
  /** One of those inputs has a result only the program knows: `value` stops before it. */
  readonly waits?: boolean;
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
/** Events that can change the focused field's text, or give the keys to another one. */
const unknownEvents = new Set([...formEvents, "focus", "undo"]);

/** The field that something typed belongs to, and whether it was a secret then. */
type Owner = { id: string; secret: boolean };
/** An input the program has not confirmed. `to` is the field that a click asked the focus for. */
type Sent = Owner & { n: number; input: Input; to?: string };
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
  /** The inputs that no frame has confirmed yet, in the order they were sent. */
  #inputs: Sent[] = [];
  #lastInput = 0;
  /** What waits until the program has answered an input of unknown result. No other field ever gets it. */
  #waiting: (Owner & { run: () => void })[] = [];
  /** The node the `focus` op named: it shows the live caret and takes IME and native editing. */
  focus: string | null = null;
  /** Runs after a frame moved the focus, or with `editor` when a message box shows before the program's focus. */
  onFocus?: (editor?: boolean) => void;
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
  constructor(readonly surface: Surface, readonly kinds: Renderers, private readonly send: (event: SurfaceEvent, typed?: number) => void, readonly program: Program,
    readonly roles: Roles = {}, readonly files?: FieldFiles) {}

  local = (id: string) => this.#local.get(id) ?? none;

  setLocal(id: string, next: FieldLocal) {
    if (this.#local.get(id) === next) return;
    this.#local.set(id, next);
    this.notify(id);
  }

  /** The number of the last input that the frame has. Without one the program confirms nothing, so nothing is predicted. */
  #confirmed() {
    for (const id of ["dock", "main"]) {
      const typed = this.node(id)?.props.typed;
      if (typeof typed === "number") return typed;
    }
  }

  confirmedInput() { return this.#confirmed(); }

  /** Numbers an input of field `id` that goes to the program now, and draws its result until a frame confirms it. */
  record(id: string, input: Input, to?: string) {
    const confirmed = this.#confirmed();
    if (confirmed === undefined || this.program.ended) return undefined;
    this.#lastInput = Math.max(this.#lastInput, confirmed) + 1;
    this.#inputs.push({ n: this.#lastInput, id, secret: this.#secret(id), input, to });
    this.#predict(id);
    return this.#lastInput;
  }

  /** The program has an input of this field that no frame confirmed. */
  unconfirmed = (id: string) => this.#inputs.some(input => input.id === id);

  /** Runs `run` once the program has answered the inputs of unknown result, if its field still has the keys then. */
  later(run: () => void) {
    // After a click on another field, the person types into that one.
    const id = this.#inputs.filter(input => input.to).pop()?.to ?? this.focus;
    if (id) this.#waiting.push({ id, secret: this.#secret(id), run });
  }
  waiting = () => this.#waiting.length > 0;
  #secret = (id: string) => this.node(id)?.props.secret === true;

  #predict(id: string) {
    const node = this.node(id);
    let value: FieldValue | undefined, waits: true | undefined;
    if (node) {
      const kept = keptCount(node);
      // A key replaces the program's own selection.
      let selected = typeof node.props.anchor === "number";
      for (const { id: field, input } of this.#inputs) {
        if (field !== id) continue;
        const next = selected && input.type !== "edit" && input.type !== "send" ? undefined : apply(value ?? drawn(node), input, kept);
        if (!next) { waits = true; break; }
        value = next;
        selected = false;
      }
    }
    const local = this.local(id);
    if (local.value !== value || local.waits !== waits) this.setLocal(id, { ...local, value, waits });
  }

  /** Drops the inputs that `goes` names, and predicts every field with inputs again: its frame can be new. */
  #settle(goes: (input: Sent) => boolean) {
    if (!this.#inputs.length) return;
    const fields = new Set(this.#inputs.map(input => input.id));
    this.#inputs = this.#inputs.filter(input => !goes(input));
    for (const id of fields) this.#predict(id);
  }

  /** The connection ended: the frames' values are all the program has said. */
  end() {
    this.#waiting = [];
    this.#settle(() => true);
  }

  endComposition() {
    const id = this.composition?.id;
    this.composition = undefined;
    if (id && this.#local.get(id)?.preedit) this.setLocal(id, { ...this.local(id), preedit: undefined });
  }

  // A field's local state belongs to the node it was made for: it goes with a `del`, an `add` that reuses the ID, or a reset.
  #forget(id: string) {
    this.#inputs = this.#inputs.filter(input => input.id !== id);
    this.#waiting = this.#waiting.filter(wait => wait.id !== id);
    if (this.composition?.id === id) this.composition = undefined;
    if (!this.#local.delete(id)) return;
    if (id === this.focus && this.node(id)) this.#local.set(id, { focused: true });
    this.notify(id);
  }

  #focus(id: string | null) {
    const previous = this.focus;
    this.focus = id;
    if (id !== previous) {
      this.endComposition();
      this.#waiting = this.#waiting.filter(wait => wait.id !== previous);
    }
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
    this.#notify(delta);
    this.#runWaiting();
  }

  // Each step can measure where a drawn line ends, so the one before it is drawn first.
  #runWaiting() {
    if (!this.#waiting.length || this.focus && this.local(this.focus).waits) return;
    // Draws the frame first: it can put a sheet over the field.
    flushSync(() => undefined);
    for (const { id, run } of this.#waiting.splice(0)) if (id === this.focus) flushSync(run);
  }

  #notify(delta?: Delta) {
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
    this.#waiting = [];
  }

  restoreComposer(surface: HTMLElement) {
    const editor = Array.from(surface.querySelectorAll<HTMLElement>(".cb-dock .cb-editor[data-id]"))
      .find(el => this.canAct(el.dataset.id))?.dataset.id;
    this.#focus(editor ?? null);
    this.keys?.();
  }

  // The frame's effects reach the view here: `focus` is the field's; `reveal` and `scroll` the viewport's.
  #effects(delta?: Delta) {
    if (delta && !delta.error) this.#prune(delta);
    for (const effect of delta?.effects ?? []) if (effect.type === "focus") this.#focus(effect.id);
    // A frame that drops the focused field clears the focus.
    if (this.focus && !this.node(this.focus)) this.#focus(null);
    if (!delta || delta.error) return;
    // A frame without the number confirms nothing, and never will.
    const confirmed = this.#confirmed() ?? Infinity;
    this.#settle(({ n }) => n <= confirmed);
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
        if (!local && this.composition?.id !== change.id && !this.#waiting.length) continue;
        const node = this.node(change.id), secret = this.#secret(change.id), closed = node?.props.readonly === true;
        const goes = (typed: Owner) => typed.id === change.id && (closed || typed.secret !== secret);
        this.#waiting = this.#waiting.filter(wait => !goes(wait));
        this.#settle(goes);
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

  /** `input` is what the event does to its field's text. */
  emit(event: EventBody, input?: Input) {
    if (!this.canAct(event.id)) return;
    const typed = input && event.id ? this.record(event.id, input)
      : unknownEvents.has(event.ev) && isField(this.focus ? this.node(this.focus) : undefined) ? this.record(this.focus!, { type: "unknown" }, event.ev === "focus" ? event.id : undefined) : undefined;
    // An action named `name=value` goes as `act` and `value`.
    const act = event.ev === "action" && typeof event.act === "string" ? event.act : "";
    const split = act.indexOf("=");
    if (split >= 0) event = { ...event, act: act.slice(0, split), value: act.slice(split + 1) };
    // An event from inside an `el` form carries the form's controls as drawn.
    const values = formEvents.has(event.ev) && event.id ? this.controls.values(event.id) : undefined;
    if (values) event = { ...event, values };
    this.send({ ...event, sf: this.surface.id }, typed);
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
