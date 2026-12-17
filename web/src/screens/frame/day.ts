import { object, type Delta, type Node, type Registry, type Surface } from "../../engine";
import { Replay } from "../../engine/replay";
import type { RecordedMessage } from "../../link";
import { actions, TspStore, type ReplayAction } from "../tsp-store";
import { FakeEnd } from "./fake-end";

/** A decision waits for the person: an approval card (a permission, a plan) or collab's question or poll. */
export const deciding = (node: Node) =>
  node.kind === "tool" ? object(node.props.ask) && node.props.status === "ask" : node.props.role === "collab.choice";

const none: readonly string[] = [];
const noPicks: Readonly<Record<string, string>> = {};

/**
 * The day's store. It keeps the decisions that wait, in the order they came, and what the page sent
 * from each: a decision sent stays closed, its answer named, until the recording closes it or the day
 * starts again. TspStore's own lock opens on the next frame, since the recording never answers a click.
 */
export class DayStore extends TspStore {
  readonly end: FakeEnd;
  #open: readonly string[] = none;
  #waiting: readonly string[] = none;
  readonly #sent = new Map<string, string>();
  readonly #picks = new Map<string, Readonly<Record<string, string>>>();
  readonly #decided = new Set<() => void>();
  readonly #dock = new Map<string, Set<() => void>>();
  readonly #touched = new Set<string>();
  readonly #toastAt = new Map<string, number>();

  constructor(registry: Registry, end: FakeEnd) {
    let self: DayStore | undefined;
    super(registry, event => self!.#acted(event));
    self = this;
    this.end = end;
  }

  /** The open decisions, oldest first; a sent one stays until the recording closes it. */
  decisions = () => this.#open;
  /** The open decisions nothing was sent from yet. */
  waiting = () => this.#waiting;

  /** Called when the open decisions or what was sent from them change. */
  onDecisions = (notify: () => void) => {
    this.#decided.add(notify);
    return () => { this.#decided.delete(notify); };
  };

  /** Called when a frame changes the dock's part `key` (as "dock.tray") or anything under it; "dock" hears a new or gone part. */
  onDock(key: string, notify: () => void) {
    const listeners = this.#dock.get(key) ?? new Set();
    listeners.add(notify);
    this.#dock.set(key, listeners);
    return () => { listeners.delete(notify); };
  }

  override sent(id: string) { return this.#sent.get(id); }
  toastAt(id: string) { return this.#toastAt.get(id) ?? 0; }

  override canAct(id: string) {
    for (let node = this.node(id); node; node = this.node(node.parent)) if (this.#sent.has(node.id)) return false;
    return super.canAct(id);
  }

  override update(surface?: Surface, delta?: Delta, at = 0) {
    super.update(surface, delta);
    let open = this.#open;
    const consider = (id: string) => {
      const node = this.node(id);
      const is = !!node && deciding(node);
      if (is !== open.includes(id)) open = is ? [...open, id] : open.filter(x => x !== id);
    };
    const walk = (id: string) => {
      consider(id);
      const node = this.node(id);
      if (node?.kind === "toast") this.#toastAt.set(id, at);
      for (const child of node?.children ?? none) walk(child);
    };
    const touched = this.#touched;
    touched.clear();
    const all = !delta || delta.reset || !!delta.error;
    if (all) {
      open = none;
      for (const root of this.roots()) walk(root);
    } else {
      for (const change of delta.changes) {
        if (change.type === "add") walk(change.id);
        else if (change.type === "set") consider(change.id);
        else if (change.type === "del") {
          this.#toastAt.delete(change.id);
          open = open.filter(id => this.node(id));
        }
        // the dock's part it changed: a new or gone part tells every part
        let node = this.node(change.id);
        if (change.type !== "text" && change.type !== "splice" && change.type !== "set") touched.add("dock");
        while (node && node.parent !== "dock" && node.id !== "dock") node = this.node(node.parent);
        if (node?.parent === "dock") touched.add(node.id);
      }
    }
    if (all || touched.has("dock")) this.#dock.forEach(listeners => listeners.forEach(notify => notify()));
    else touched.forEach(key => this.#dock.get(key)?.forEach(notify => notify()));
    // the recording closed a decision the page had answered: its answer goes with it
    let sentChanged = false;
    for (const id of this.#sent.keys()) if (!open.includes(id)) { this.#sent.delete(id); sentChanged = true; }
    for (const id of this.#picks.keys()) if (!open.includes(id)) this.#picks.delete(id);
    if (open !== this.#open || sentChanged) {
      this.#open = open;
      this.#emit();
    }
  }

  /** The answers picked in a decision's questions, by question; the talk and the desk show the same. */
  picked(decision: string) { return this.#picks.get(decision) ?? noPicks; }

  /** Picks an answer: it goes to the fake end at once, and every view of the decision shows it. */
  pick(decision: string, node: string, question: string, value: string) {
    this.#picks.set(decision, { ...this.picked(decision), [question]: value });
    this.end.record(node, "pick", `${question}=${value}`);
    this.redraw(decision);
  }

  /** Sends the picked answers, which closes the question as a button would. */
  submit(decision: string, node: string, value: string, label: string) {
    this.end.record(node, "submit", value);
    this.#close(decision, label);
  }

  #acted({ node, action }: ReplayAction) {
    this.end.record(node, action);
    const pressed = this.node(node);
    let decision: Node | undefined = pressed;
    while (decision && !deciding(decision)) decision = this.node(decision.parent);
    if (pressed && decision) this.#close(decision.id, actions(pressed).find(a => a.action === action)?.label ?? action);
  }

  #close(decision: string, label: string) {
    this.#sent.set(decision, `Sent: ${label}`);
    this.redraw(decision);
    this.#emit();
  }

  #emit() {
    const waiting = this.#open.filter(id => !this.#sent.has(id));
    if (waiting.length !== this.#waiting.length || waiting.some((id, i) => id !== this.#waiting[i])) this.#waiting = waiting;
    this.#decided.forEach(notify => notify());
  }
}

export interface PlayState { at: number; playing: boolean; failed?: string }

/** Plays a recording at its own pace into a DayStore; the end of the recording leaves its last view in place. */
export class Player {
  readonly end: FakeEnd;
  readonly store: DayStore;
  readonly total: number;
  readonly #replay: Replay;
  #next = 0;
  #from = 0;
  #timer = 0;
  #state: PlayState = { at: 0, playing: false };
  readonly #listeners = new Set<() => void>();

  constructor(registry: Registry, private readonly messages: readonly RecordedMessage[]) {
    this.total = messages.length ? messages[messages.length - 1].t : 0;
    this.end = new FakeEnd(() => this.#state.playing ? Math.min(performance.now() - this.#from, this.total) : this.#state.at);
    this.store = new DayStore(registry, this.end);
    this.#replay = new Replay(registry, {
      update: (surface, delta) => this.store.update(surface, delta, this.messages[this.#next - 1].t),
      close: () => {}, // the SDK's close at the end leaves the last view, and the plan still open, in place
      warn: failed => this.#set({ failed }),
    });
  }

  state = () => this.#state;
  subscribe = (notify: () => void) => {
    this.#listeners.add(notify);
    return () => { this.#listeners.delete(notify); };
  };

  play() {
    if (this.#state.playing || this.#next >= this.messages.length) return;
    this.#from = performance.now() - this.#state.at;
    this.#set({ playing: true });
    this.#tick();
  }

  pause() {
    window.clearTimeout(this.#timer);
    if (this.#state.playing) this.#set({ at: Math.min(performance.now() - this.#from, this.total), playing: false });
  }

  #tick = () => {
    const now = performance.now() - this.#from;
    const { messages } = this;
    while (this.#next < messages.length && messages[this.#next].t <= now) this.#replay.accept(messages[this.#next++]);
    const more = this.#next < messages.length;
    if (more) {
      const second = (Math.floor(now / 1000) + 1) * 1000;
      this.#timer = window.setTimeout(this.#tick, Math.min(messages[this.#next].t, second) - now);
    }
    const at = Math.min(now, this.total);
    // the clock shows whole seconds: a frame within the same second redraws nothing
    if (!more || Math.floor(at / 1000) !== Math.floor(this.#state.at / 1000)) this.#set({ at, playing: more });
  };

  #set(change: Partial<PlayState>) {
    this.#state = { ...this.#state, ...change };
    this.#listeners.forEach(notify => notify());
  }
}
