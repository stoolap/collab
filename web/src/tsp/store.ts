import { type Delta, type Node, type Surface } from "../engine";
import type { EventBody, NodeView, Renderers } from "./common";

const empty: readonly string[] = [];
const regions = new Set(["main", "dock", "layer"]);
export type SurfaceEvent = EventBody & { sf: string };

type Press = { id: string; element: HTMLElement; branch: string[]; action: string; resolve: (node: Node) => string | undefined; key?: string; cancelled: boolean };

export class ViewStore {
  readonly #listeners = new Map<string, Set<() => void>>();
  readonly #spent = new Set<string>();
  #press?: Press;
  #sequence = 0;
  #live = true;

  constructor(readonly surface: Surface, readonly kinds: Renderers, private readonly send: (event: SurfaceEvent) => void) {}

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

  update(delta?: Delta) {
    this.#roots = this.surface.roots;
    const press = this.#press;
    if (press && (!delta || delta.reset || !this.#matches(press) ||
      delta.changes.some(change => change.type === "del" && press.branch.includes(change.id)))) press.cancelled = true;
    if (this.surface.sequence !== this.#sequence) this.#spent.clear();
    this.#sequence = this.surface.sequence;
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

  close() { this.#live = false; this.#press = undefined; }

  canAct(id?: string) {
    if (!this.#live || this.surface.error || this.surface.options.listen === false) return false;
    if (!id) return true;
    if (!this.surface.mayAct(id)) return false;
    for (let node = this.node(id); node; node = this.node(node.parent)) {
      if (node.parent === this.surface.id && regions.has(node.id)) continue;
      if (!Object.hasOwn(this.kinds, node.kind) || node.props.hidden === true || node.props.disabled === true) return false;
    }
    return true;
  }

  emit(event: EventBody) {
    if (!this.canAct(event.id)) return;
    // Each action of a node goes once per frame: an item's click and dblclick actions both go.
    if (event.ev === "action" && event.id) {
      const spent = `${event.id}\n${String(event.act)}`;
      if (this.#spent.has(spent)) return;
      this.#spent.add(spent);
    }
    // An action named `name=value` goes as `act` and `value`.
    const act = event.ev === "action" && typeof event.act === "string" ? event.act : "";
    const split = act.indexOf("=");
    if (split >= 0) event = { ...event, act: act.slice(0, split), value: act.slice(split + 1) };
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
      onBlur: cancel,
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
      onClick: e => finish(e.currentTarget, undefined, e.detail === 0),
    };
  }
}
