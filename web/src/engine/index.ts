export type Props = Readonly<Record<string, unknown>>;

interface Vocabulary {
  kinds: Readonly<Record<string, readonly string[]>>;
  roles: readonly string[];
}

export interface Registry extends Vocabulary {
  pending: Vocabulary;
  /** The props a node takes for its `role`, on top of its kind's: `omp.tray` takes `quiet`. */
  roleProps?: Readonly<Record<string, readonly string[]>>;
}

export interface Node {
  readonly id: string;
  readonly kind: string;
  readonly props: Props;
  readonly children: readonly string[];
  readonly parent: string;
}

export type Change =
  | { type: "add"; id: string; parent: string; before: string | null }
  | { type: "move"; id: string; parent: string; from: string; before: string | null }
  | { type: "del"; id: string; parent: string }
  | { type: "set"; id: string }
  | { type: "text"; id: string; mode: "append" | "replace"; text: string }
  | { type: "splice"; id: string; offset: number; count: number; text: string };

export type Effect =
  | { type: "focus"; id: string | null }
  | { type: "reveal" | "scroll"; id: string; direction: string };

export interface Delta {
  readonly changes: readonly Change[];
  readonly effects: readonly Effect[];
  readonly reset?: true;
  readonly error?: string;
  readonly rejected?: readonly { op: number; msg: string }[];
}

function requireValue(ok: unknown, message: string): asserts ok {
  if (!ok) throw new Error(message);
}

export function object(value: unknown): value is Props {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function lookup(vocabulary: Vocabulary, kind: string) {
  return Object.hasOwn(vocabulary.kinds, kind) ? vocabulary.kinds[kind] : undefined;
}

export const frameSequence = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : 0;
const maxNodes = 200_000;
const maxDepth = 64;

function splitsPair(text: string, at: number) {
  const previous = text.charCodeAt(at - 1), next = text.charCodeAt(at);
  return previous >= 0xd800 && previous <= 0xdbff && next >= 0xdc00 && next <= 0xdfff;
}

export class Surface {
  readonly #nodes = new Map<string, Node>();
  #sequence = 0;

  constructor(readonly id: string, private readonly registry: Registry, readonly options: Props = {}) {
    this.#nodes.set(id, { id, parent: "", kind: "", props: {}, children: [] });
  }

  get roots() { return this.#nodes.get(this.id)!.children; }
  get sequence() { return this.#sequence; }

  node(id: string): Node | undefined {
    return id === this.id ? undefined : this.#nodes.get(id);
  }

  inspect(node: Node) {
    const supported = lookup(this.registry, node.kind);
    const pending = lookup(this.registry.pending, node.kind);
    const known = !!(supported || pending);
    const warnings = known ? [] : [`Unknown kind: ${node.kind}`];
    const role = node.props.role;
    const roleProps = typeof role === "string" && this.registry.roleProps && Object.hasOwn(this.registry.roleProps, role)
      ? this.registry.roleProps[role] : undefined;
    const props = known
      ? Object.keys(node.props).filter(key => !supported?.includes(key) && !pending?.includes(key) && !roleProps?.includes(key))
      : [];
    for (const key of props) warnings.push(`Unknown property: ${node.kind}.${key}`);
    if (typeof role === "string" && !this.registry.roles.includes(role) && !this.registry.pending.roles.includes(role)) {
      warnings.push(`Unknown role: ${role}`);
    }
    return { warnings, known, ownActionAllowed: known && !props.length };
  }

  mayAct(id: string): boolean {
    let node = this.node(id);
    if (!node || !this.inspect(node).ownActionAllowed) return false;
    while ((node = this.node(node.parent))) {
      if (!lookup(this.registry, node.kind) && !lookup(this.registry.pending, node.kind)) return false;
    }
    return true;
  }

  apply(sequence: unknown, operations: unknown): Delta {
    if (!Array.isArray(operations)) return { changes: [], effects: [], error: "Expected frame operations" };
    const changes: Change[] = [];
    const effects: Effect[] = [];
    let rejected: { op: number; msg: string }[] | undefined;
    // Only add can fail halfway through a write. Its new IDs are not linked
    // to the existing tree until the whole subtree validates.
    const added: string[] = [];
    const write = (id: string, node: Node) => this.#nodes.set(id, node);
    const get = (id: unknown): Node => {
      const node = typeof id === "string" ? this.#nodes.get(id) : undefined;
      if (!node) throw new Error(typeof id === "string" ? `Unknown ID: ${id}` : "Invalid node ID");
      return node;
    };
    const target = (id: unknown) => {
      const node = get(id);
      requireValue(node.id !== this.id, "Expected a node ID, got the surface ID");
      return node;
    };
    const depth = (node: Node) => {
      let count = 0;
      for (; node.id !== this.id; node = get(node.parent)) count++;
      return count;
    };
    const place = (parent: Node, id: string, before: string | null) => {
      const children = [...parent.children];
      const index = before === null ? children.length : children.indexOf(before);
      children.splice(index, 0, id);
      write(parent.id, { ...parent, children });
    };
    const remove = (node: Node) => {
      const parent = get(node.parent);
      write(parent.id, { ...parent, children: parent.children.filter(id => id !== node.id) });
    };
    const add = (raw: unknown, parent: string, level: number): string => {
      requireValue(level <= maxDepth, "Node depth limit exceeded");
      requireValue(this.#nodes.size < maxNodes, "Surface node limit exceeded");
      requireValue(object(raw) && typeof raw.id === "string" && typeof raw.k === "string", "Invalid node");
      const { id, k, p = {}, c = [] } = raw;
      if (!id || !k || this.#nodes.has(id)) throw new Error(`Duplicate or empty ID: ${id}`);
      if (!object(p) || !Array.isArray(c)) throw new Error(`Invalid node: ${id}`);
      const children: string[] = [];
      write(id, { id, parent, kind: k, props: p, children });
      added.push(id);
      for (const child of c) children.push(add(child, id, level + 1));
      return id;
    };
    const del = (node: Node) => {
      for (const child of node.children) del(get(child));
      this.#nodes.delete(node.id);
    };

    const checkDepth = (node: Node, level: number) => {
      requireValue(level <= maxDepth, "Node depth limit exceeded");
      for (const child of node.children) checkDepth(get(child), level + 1);
    };

    for (let index = 0; index < operations.length; index++) {
      try {
        const op: unknown = operations[index];
        requireValue(Array.isArray(op), "Invalid operation");
        const [type, id, a, b, c] = op as unknown[];
        switch (type) {
          case "add":
          case "move": {
            requireValue(typeof id === "string" && (b === null || typeof b === "string"), "Invalid placement");
            const parent = get(a);
            requireValue(b === null || (b !== id && parent.children.includes(b)), "Invalid sibling");
            if (type === "add") {
              requireValue(object(c) && c.id === id, "Conflicting add IDs");
              add(c, parent.id, depth(parent) + 1);
              added.length = 0;
              changes.push({ type, id, parent: parent.id, before: b });
            } else {
              const node = target(id);
              let parentDepth = 0;
              for (let ancestor = parent; ancestor.id !== this.id; ancestor = get(ancestor.parent)) {
                requireValue(ancestor.id !== id, "Move would create a cycle");
                parentDepth++;
              }
              if (parentDepth + 1 > depth(node)) checkDepth(node, parentDepth + 1);
              remove(node);
              write(id, { ...node, parent: parent.id });
              changes.push({ type, id, parent: parent.id, from: node.parent, before: b });
            }
            place(get(parent.id), id, b);
            break;
          }
          case "set": {
            const node = target(id);
            requireValue(object(a), "Invalid props");
            const props: Record<string, unknown> = Object.assign(Object.create(null), node.props);
            for (const [key, value] of Object.entries(a)) {
              if (value === null) delete props[key];
              else props[key] = value;
            }
            write(node.id, { ...node, props });
            changes.push({ type, id: node.id });
            break;
          }
          case "text":
          case "splice": {
            const node = target(id);
            const previous = node.props.text ?? "";
            let text: string;
            if (type === "text") {
              requireValue((a === "append" || a === "replace") && typeof b === "string", "Invalid text operation");
              requireValue(a === "replace" || typeof previous === "string", "Append needs plain text");
              text = a === "append" ? previous + b : b;
              changes.push({ type, id: node.id, mode: a, text: b });
            } else {
              requireValue(typeof previous === "string" && typeof c === "string" && typeof a === "number" && typeof b === "number" &&
                Number.isSafeInteger(a) && Number.isSafeInteger(b) && a >= 0 && b >= 0 && a + b <= previous.length &&
                !splitsPair(previous, a) && !splitsPair(previous, a + b), "Invalid splice");
              text = previous.slice(0, a) + c + previous.slice(a + b);
              changes.push({ type, id: node.id, offset: a, count: b, text: c });
            }
            write(node.id, { ...node, props: { ...node.props, text } });
            break;
          }
          case "del": {
            const node = target(id);
            remove(node);
            del(node);
            changes.push({ type, id: node.id, parent: node.parent });
            break;
          }
          case "focus":
            effects.push({ type, id: id === null ? null : target(id).id });
            break;
          case "reveal":
          case "scroll":
            requireValue(typeof a === "string", "Missing scroll direction");
            effects.push({ type, id: target(id).id, direction: a });
            break;
          case "settle":
            target(id);
            break;
          case "suspend":
          case "resume":
            break;
          default:
            throw new Error("Unknown operation");
        }
      } catch (error) {
        for (const id of added) this.#nodes.delete(id);
        added.length = 0;
        (rejected ??= []).push({ op: index, msg: error instanceof Error ? error.message : "Invalid operation" });
      }
    }
    this.#sequence = frameSequence(sequence);
    return rejected ? { changes, effects, rejected } : { changes, effects };
  }
}
