import { object, type Delta, type Node, type Registry, type Surface } from "../engine";

export interface ReplayAction { surface: string; node: string; action: string }

const empty: readonly string[] = [];
const appearance = new Set(["gap", "tone", "variant", "size", "shrink", "icon", "numbers", "lang", "wrap", "truncate", "role"]);
const has = (registry: Registry, kind: string) => Object.hasOwn(registry.kinds, kind);

export function actions(node: Node) {
  const { kind, props } = node;
  if (kind === "button" && typeof props.text === "string" && object(props.actions) && typeof props.actions.click === "string") {
    return [{ action: props.actions.click, label: props.text }];
  }
  const ask = props.ask;
  if (kind === "tool" && object(ask)) {
    // Tern's approval card: Allow, an Always that names its own scope, and Deny. A missing label
    // takes Tern's default; `always: false` hides that button.
    return (["allow", "always", "deny"] as const).flatMap(action => {
      const label = ask[action];
      if (label === false) return [];
      return [{ action, label: typeof label === "string" && label ? label : ASK_DEFAULT[action] }];
    });
  }
  return [];
}

const ASK_DEFAULT = { allow: "Allow", always: "Always", deny: "Deny" } as const;

interface Press { node: string; action: string; label: string; target: HTMLElement; key?: string; branch: string[]; cancelled: boolean }

/** One surface, with independent subscriptions for its regions and nodes. */
export class TspStore {
  #surface?: Surface;
  #sequence = -1;
  #spent = new Set<string>();
  #press?: Press;
  readonly #listeners = new Map<string, Set<() => void>>();

  constructor(readonly registry: Registry, private readonly send: (event: ReplayAction) => void) {}

  node(id: string) { return this.#surface?.node(id); }
  roots = () => this.#surface?.roots ?? empty;
  error = () => this.#surface?.error;
  warnings(node: Node) { return this.#surface?.inspect(node).warnings ?? empty; }

  pendingControls(node: Node) {
    const supported = this.registry.kinds[node.kind];
    const pending = Object.keys(node.props).filter(key => !supported?.includes(key) && !appearance.has(key));
    const ask = node.props.ask;
    // The scopes look picks a scope before Allow; the replay has no radio for it yet.
    if (node.kind === "tool" && object(ask) && (node.props.confirm === "scopes" ||
      Object.keys(ask).some(key => !["text", "allow", "always", "deny"].includes(key)))) pending.push("ask scopes");
    return pending;
  }

  subscribe(id: string, notify: () => void) {
    const listeners = this.#listeners.get(id) ?? new Set();
    listeners.add(notify);
    this.#listeners.set(id, listeners);
    return () => {
      listeners.delete(notify);
      if (!listeners.size) this.#listeners.delete(id);
    };
  }

  #notify(id: string) { this.#listeners.get(id)?.forEach(notify => notify()); }

  /** Redraws a node and every node under it. */
  protected redraw(id: string) {
    this.#notify(id);
    for (const child of this.node(id)?.children ?? empty) this.redraw(child);
  }

  /** What the page already sent from this node while the recording has not answered it; this store keeps none. */
  sent(_id: string): string | undefined { return undefined; }

  update(surface?: Surface, delta?: Delta) {
    const reset = this.#surface !== surface || !delta || delta.reset;
    this.#surface = surface;
    const unlocked = this.#spent;
    if (reset || this.#sequence !== surface?.sequence) {
      if (this.#spent.size) this.#spent = new Set();
      this.#sequence = surface?.sequence ?? -1;
    }
    const press = this.#press;
    if (press && (reset || !this.#matches(press) || delta?.changes.some(change => change.type === "del" && press.branch.includes(change.id)))) {
      press.cancelled = true;
    }
    // Structural frames can change parents, descendants and action eligibility.
    // A text-only frame notifies just the edited nodes.
    if (reset || !delta || delta.error || delta.changes.some(change => change.type === "add" || change.type === "del" || change.type === "move")) {
      this.#listeners.forEach((_, id) => this.#notify(id));
    } else {
      const changed = new Set<string>();
      const branch = (id: string) => {
        changed.add(id);
        for (const child of this.node(id)?.children ?? empty) branch(child);
      };
      for (const change of delta.changes) {
        // A set can hide a container, which disables every control under it.
        if (change.type === "set") branch(change.id);
        else changed.add(change.id);
      }
      if (unlocked !== this.#spent) for (const id of unlocked) changed.add(id);
      changed.forEach(id => this.#notify(id));
    }
  }

  canAct(id: string) {
    const surface = this.#surface;
    const node = surface?.node(id);
    if (!surface || !node || !surface.mayAct(id) || this.#spent.has(id) ||
      (node.props.disabled !== undefined && node.props.disabled !== false) ||
      (node.kind === "tool" && node.props.status !== "ask") || this.pendingControls(node).length) return false;
    for (let ancestor: Node | undefined = node; ancestor; ancestor = surface.node(ancestor.parent)) {
      if (!has(this.registry, ancestor.kind) || ancestor.props.hidden === true) return false;
    }
    return true;
  }

  #matches(press: Pick<Press, "node" | "action" | "label">) {
    const node = this.node(press.node);
    return !!node && this.canAct(node.id) && actions(node).some(action => action.action === press.action && action.label === press.label);
  }

  press(node: string, action: string, label: string, target: HTMLElement, key?: string) {
    const branch: string[] = [];
    for (let parent = this.node(node); parent; parent = this.node(parent.parent)) branch.push(parent.id);
    const press = { node, action, label, target, key, branch, cancelled: false };
    press.cancelled = !this.#matches(press);
    this.#press = press;
  }

  cancel(target: HTMLElement) {
    if (this.#press?.target === target) this.#press.cancelled = true;
  }

  activate(node: string, action: string, label: string, target: HTMLElement, key?: string, direct = false) {
    const press = this.#press;
    this.#press = undefined;
    if (press ? press.cancelled || press.node !== node || press.action !== action || press.label !== label ||
      press.target !== target || press.key !== key : !direct) return;
    if (!this.#matches({ node, action, label })) return;
    this.#spent.add(node);
    this.#notify(node);
    this.send({ surface: this.#surface!.id, node, action });
  }
}
