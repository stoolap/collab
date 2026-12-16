import type { Delta, Node, Surface } from "../engine";

interface Row {
  box: HTMLElement;
  notice: HTMLElement;
  children: HTMLElement;
  action: HTMLButtonElement;
  text: Text;
  node: Node;
  parent: string;
}

interface Anchor { index: number; offset: number }

function label(value: unknown) {
  return typeof value === "string" || typeof value === "number" ? String(value) : "";
}

export function closestRow(order: readonly string[], index: number, exists: (id: string) => boolean) {
  for (let distance = 0; distance < order.length; distance++) {
    const next = order[index + distance];
    if (next !== undefined && exists(next)) return next;
    const previous = order[index - distance];
    if (distance && previous !== undefined && exists(previous)) return previous;
  }
}

/** The playground renders plain text, never TSP CSS, HTML, links or actions. */
export class PlainReplay {
  readonly #rows = new Map<string, Row>();
  readonly #doc: Document;
  readonly #tree: HTMLElement;
  readonly #status: HTMLElement;
  readonly #resize?: ResizeObserver;
  #order: readonly string[] = [];
  #lastAnchor?: Anchor;
  #draws = 0;

  constructor(private readonly viewport: HTMLElement) {
    this.#doc = viewport.ownerDocument;
    this.#tree = this.#doc.createElement("div");
    this.#status = this.#doc.createElement("output");
    this.#status.setAttribute("role", "status");
    this.#status.style.cssText = "position:sticky; top:0; z-index:1; display:block; background:Canvas";
    viewport.replaceChildren(this.#status, this.#tree);
    viewport.addEventListener("scroll", this.#readAnchor);
    if (typeof ResizeObserver !== "undefined") {
      this.#resize = new ResizeObserver(() => this.resize());
      this.#resize.observe(viewport);
    }
  }

  get draws() { return this.#draws; }

  #newRow(node: Node): Row {
    const box = this.#doc.createElement("section");
    const content = this.#doc.createElement("span");
    const notice = this.#doc.createElement("small");
    const children = this.#doc.createElement("div");
    const action = this.#doc.createElement("button");
    const text = this.#doc.createTextNode("");
    content.style.whiteSpace = "pre-wrap";
    content.append(text);
    if (node.props.collapsible) {
      const details = this.#doc.createElement("details");
      const summary = this.#doc.createElement("summary");
      summary.append(content);
      details.open = !node.props.collapsed;
      details.append(summary, children);
      box.append(details, action, notice);
    } else {
      box.append(content, action, notice, children);
    }
    box.dataset.node = node.id;
    box.tabIndex = -1;
    action.type = "button";
    action.hidden = true;
    return { box, notice, children, action, text, node, parent: node.parent };
  }

  #paint(surface: Surface, row: Row, node: Node, text: boolean) {
    this.#draws++;
    const props = node.props;
    if (text) row.text.data = label(props.text ?? props.title ?? props.label);
    const warnings = surface.inspect(node).warnings;
    row.notice.textContent = warnings.length ? ` — ${warnings.join(" · ")}` : "";
    const ask = props.ask as { allow?: unknown } | undefined;
    row.action.textContent = label(ask?.allow) || "Action";
    row.action.hidden = !ask && !props.actions && !props.action;
    row.action.disabled = !surface.mayAct(node.id);
    row.node = node;
    row.parent = node.parent;
  }

  #sync(surface: Surface, ids: readonly string[], parent: HTMLElement, deep: boolean) {
    // Move or insert only out-of-order elements to preserve focus and selection.
    let cursor = parent.firstElementChild;
    for (const id of ids) {
      const node = surface.node(id)!;
      let row = this.#rows.get(id);
      if (row && row.node.kind !== node.kind) {
        if (cursor === row.box) cursor = cursor.nextElementSibling;
        this.#forget(id);
        row = undefined;
      }
      const fresh = !row;
      if (!row) {
        row = this.#newRow(node);
        this.#rows.set(id, row);
      }
      if (row.box !== cursor) parent.insertBefore(row.box, cursor);
      cursor = row.box.nextElementSibling;
      if (fresh || (deep && row.node !== node)) this.#paint(surface, row, node, true);
      if (deep && !row.action.hidden) row.action.disabled = !surface.mayAct(id);
      if (fresh || deep) this.#sync(surface, node.children, row.children, deep);
    }
    while (cursor) {
      const next = cursor.nextElementSibling;
      cursor.remove();
      cursor = next;
    }
  }

  #forget(id: string) {
    const row = this.#rows.get(id);
    if (!row) return;
    for (const child of Array.from(row.children.children)) this.#forget((child as HTMLElement).dataset.node!);
    row.box.remove();
    this.#rows.delete(id);
  }

  #anchor() {
    const top = this.viewport.getBoundingClientRect().top;
    let lo = 0;
    let hi = this.#order.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      const row = this.#rows.get(this.#order[mid])!;
      if (row.box.getBoundingClientRect().bottom <= top) lo = mid + 1;
      else hi = mid;
    }
    const row = this.#rows.get(this.#order[lo]);
    return row && { index: lo, offset: row.box.getBoundingClientRect().top - top };
  }

  #readAnchor = () => { this.#lastAnchor = this.#anchor(); };

  #restore(row: Row, offset: number) {
    this.viewport.scrollTop += row.box.getBoundingClientRect().top - this.viewport.getBoundingClientRect().top - offset;
  }

  resize() {
    const anchor = this.#lastAnchor;
    if (!anchor) return;
    const row = this.#rows.get(this.#order[anchor.index]);
    if (row) this.#restore(row, anchor.offset);
    this.#readAnchor();
  }

  update(surface: Surface, delta?: Delta) {
    const anchor = this.#anchor();
    const previous = this.#order;
    const removed = new Set<string>();
    if (!delta || delta.reset) {
      this.#sync(surface, surface.roots, this.#tree, true);
      for (const id of this.#rows.keys()) if (!surface.node(id)) removed.add(id);
    } else {
      const parents = new Set<string>();
      const fullText = new Set<string>();
      for (const change of delta.changes) {
        const old = this.#rows.get(change.id);
        if (change.type === "add" || change.type === "move" || change.type === "del") {
          parents.add(change.parent);
          if (old) parents.add(old.parent);
          if (change.type === "del") removed.add(change.id);
        }
        if (change.type === "set") fullText.add(change.id);
      }
      for (const id of removed) this.#forget(id);
      removed.clear();
      for (const parent of parents) {
        if (parent === surface.id) this.#sync(surface, surface.roots, this.#tree, false);
        else {
          const row = this.#rows.get(parent);
          const node = surface.node(parent);
          if (row && node) this.#sync(surface, node.children, row.children, false);
        }
      }
      const moved = (id: string) => {
        const row = this.#rows.get(id);
        const node = surface.node(id);
        if (!row || !node) return;
        row.parent = node.parent;
        if (!row.action.hidden) row.action.disabled = !surface.mayAct(id);
        for (const child of node.children) moved(child);
      };
      for (const change of delta.changes) {
        if (change.type === "move") moved(change.id);
        const row = this.#rows.get(change.id);
        const node = surface.node(change.id);
        if (!row || !node || row.node === node) continue;
        if (fullText.has(node.id)) {
          this.#paint(surface, row, node, true);
        } else if (change.type === "text" || change.type === "splice") {
          // The first text replaces the fallback label and can change compatibility.
          if (row.node.props.text == null) this.#paint(surface, row, node, true);
          else if (change.type === "splice") row.text.replaceData(change.offset, change.count, change.text);
          else if (change.mode === "append") row.text.appendData(change.text);
          else row.text.data = change.text;
        }
      }
      // Mark completion after all text operations on a node, not after the first.
      for (const change of delta.changes) {
        if (change.type !== "text" && change.type !== "splice") continue;
        const row = this.#rows.get(change.id);
        const node = surface.node(change.id);
        if (row && node) row.node = node;
      }
    }
    for (const id of removed) this.#forget(id);
    this.#order = surface.node("main")?.children ?? [];
    const id = anchor && (closestRow(previous, anchor.index, id => this.#rows.has(id)) ?? this.#order[0]);
    if (surface.error) {
      for (const row of this.#rows.values()) row.action.disabled = true;
      this.#status.textContent = `Surface out of date: ${surface.error}`;
    } else if (anchor && id !== previous[anchor.index]) {
      this.#status.textContent = id ? "The row left the render window. Moved to the nearest available row." : "The row left the render window.";
    }
    const row = id && this.#rows.get(id);
    if (anchor && row) this.#restore(row, anchor.offset);
    for (const effect of delta?.effects ?? []) {
      if (effect.type === "focus" && effect.id) this.#rows.get(effect.id)?.box.focus({ preventScroll: true });
    }
    this.#readAnchor();
  }

  close() {
    this.#resize?.disconnect();
    this.viewport.removeEventListener("scroll", this.#readAnchor);
    this.#rows.clear();
    this.#order = [];
    this.#tree.replaceChildren();
    this.#status.textContent = "Surface closed.";
  }
}
