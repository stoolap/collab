// `el` checkboxes and radios: the user's flips, radio groups and a form's `values`, as Tern's elements/el documents them.
import type { Delta, Node } from "../../engine";

type Value = string | boolean | null | string[];
interface Tree {
  node(id: string): Node | undefined;
  roots(): readonly string[];
  notify(id: string): void;
}

export const isEl = (node: Node | undefined, tag: string) => node?.kind === "el" && node.props.tag === tag;
export const isControl = (node: Node | undefined): node is Node =>
  node?.kind === "el" && node.props.tag === "input" && (node.props.type === "checkbox" || node.props.type === "radio");
const isRadio = (node: Node) => node.props.type === "radio";
export const disabled = (node: Node) => node.props.disabled === true;
export const nameOf = (node: Node) => typeof node.props.name === "string" && node.props.name ? node.props.name : undefined;
export const valueOf = (node: Node) => typeof node.props.value === "string" ? node.props.value : "on";

/**
 * The checks users flipped. A flip is kept by the node's `key` under its parent, else by its id, and holds until the
 * program sends a `checked` other than the one last drawn. A radio the program checks drops its group's flips.
 */
export class Controls {
  readonly #flips = new Map<string, boolean>();
  readonly #drawn = new Map<string, boolean>();

  constructor(private readonly tree: Tree) {}

  #slot(node: Node) {
    const key = node.props.key;
    return typeof key === "string" || typeof key === "number" ? `${node.parent}\nk${key}` : `${node.parent}\ni${node.id}`;
  }

  checked(node: Node) {
    return this.#flips.get(this.#slot(node)) ?? node.props.checked === true;
  }

  /** The program's `checked` of each added or changed control wins over a flip when it differs from the one drawn before. */
  sync(delta: Delta) {
    const seen = (id: string) => {
      const node = this.tree.node(id);
      if (!isControl(node)) return;
      const slot = this.#slot(node), prop = node.props.checked === true, before = this.#drawn.get(slot);
      this.#drawn.set(slot, prop);
      if (before === undefined || before === prop) return;
      this.#flips.delete(slot);
      if (isRadio(node) && prop) for (const other of this.group(node)) if (this.#flips.delete(this.#slot(other))) this.tree.notify(other.id);
    };
    const added = (id: string) => {
      seen(id);
      this.tree.node(id)?.children.forEach(added);
    };
    for (const change of delta.changes) {
      if (change.type === "add") added(change.id);
      else if (change.type === "set") seen(change.id);
    }
  }

  /** A click: a checkbox flips, an unchecked radio checks and unchecks its group. False when nothing changed. */
  flip(node: Node) {
    const on = this.checked(node);
    if (isRadio(node)) {
      if (on) return false;
      for (const other of this.group(node)) {
        if (other.id === node.id || !this.checked(other)) continue;
        this.#flips.set(this.#slot(other), false);
        this.tree.notify(other.id);
      }
    }
    this.#flips.set(this.#slot(node), !on);
    this.tree.notify(node.id);
    return true;
  }

  /** The same-named radios of the nearest form, not of a form inside it; outside every form, those outside every form. */
  group(radio: Node) {
    const name = nameOf(radio);
    if (!name) return [];
    const form = this.form(radio.id);
    return this.#walk(form ? [form.id] : this.tree.roots(), !form).filter(node => isRadio(node) && nameOf(node) === name);
  }

  /** The nearest `form` around the node, or the node itself. */
  form(id: string) {
    for (let node = this.tree.node(id); node; node = this.tree.node(node.parent)) if (isEl(node, "form")) return node;
  }

  /** The form's enabled, named controls as drawn, in document order, by name: Tern's `values`. */
  values(id: string): Record<string, Value> | undefined {
    const form = this.form(id);
    if (!form) return;
    const groups = new Map<string, Node[]>();
    for (const control of this.#walk([form.id], false)) {
      const name = nameOf(control);
      if (!name || disabled(control)) continue;
      const group = groups.get(name);
      if (group) group.push(control);
      else groups.set(name, [control]);
    }
    // No prototype: a control named `__proto__` or `constructor` keeps its value.
    const values: Record<string, Value> = Object.create(null);
    for (const [name, members] of groups) {
      const radios = members.filter(isRadio);
      const picked = radios.find(radio => this.checked(radio));
      values[name] = radios.length ? picked ? valueOf(picked) : null
        : members.length === 1 ? this.checked(members[0]) : members.filter(box => this.checked(box)).map(valueOf);
    }
    return values;
  }

  // The controls under `ids` in document order. Below the first level, a form and all in it are skipped; with
  // `outside`, every form is.
  #walk(ids: readonly string[], outside: boolean) {
    const found: Node[] = [];
    const visit = (id: string, top: boolean) => {
      const node = this.tree.node(id);
      if (!node || isEl(node, "form") && (outside || !top)) return;
      if (isControl(node)) found.push(node);
      for (const child of node.children) visit(child, false);
    };
    for (const id of ids) visit(id, true);
    return found;
  }
}
