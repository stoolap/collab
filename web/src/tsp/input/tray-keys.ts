import { object } from "../../engine";
import { text } from "../common";
import type { ViewStore } from "../store";

interface TrayCard { ref: string; item: string; look: boolean }
interface TrayView {
  id: string;
  cards: readonly TrayCard[];
  viewed: string;
  exit: string;
  peek?: { id: string; ref: string };
  focus: unknown;
}

interface Selection {
  /** `undefined`: composer; `null`: the MAIN bar; a string: a card ref. */
  card?: string | null;
  row?: string;
}

const selectionOff: Selection = {};

/** Keyboard state shared by the tray view and the surface's one key handler. */
export class TrayKeys {
  #view?: TrayView;
  #selection = selectionOff;
  #leftAt = -Infinity;
  #escAt = -Infinity;
  readonly #listeners = new Set<() => void>();

  constructor(private readonly store: ViewStore) {}

  snapshot = () => this.#selection;
  subscribe = (notify: () => void) => {
    this.#listeners.add(notify);
    return () => { this.#listeners.delete(notify); };
  };

  #set(card: Selection["card"], row?: string) {
    if (this.#selection.card === card && this.#selection.row === row) return;
    this.#selection = card === undefined ? selectionOff : { card, row };
    this.#listeners.forEach(notify => notify());
  }

  select(card: Selection["card"]) {
    this.#leftAt = -Infinity;
    this.#set(card);
  }

  #first(view: TrayView) {
    return view.cards.find(card => card.ref === view.viewed)?.ref ?? view.cards[0]?.ref;
  }

  update(view: TrayView) {
    const previous = this.#view;
    this.#view = view;
    const { card, row } = this.#selection;
    if (card !== undefined && (card === null ? !view.exit : !view.cards.some(c => c.ref === card))) this.select(this.#first(view));
    else if (row && (view.peek?.id !== previous?.peek?.id || view.peek?.ref !== previous?.peek?.ref)) this.select(card);
    if (card === undefined && previous?.id === view.id && typeof previous.focus === "number" &&
      typeof view.focus === "number" && view.focus !== previous.focus && this.store.canAct(view.id)) this.select(this.#first(view));
  }

  remove(id: string) {
    if (this.#view?.id !== id) return;
    this.#view = undefined;
    this.#leftAt = this.#escAt = -Infinity;
    this.select(undefined);
  }

  back() {
    const id = this.#view?.exit;
    if (!id) return;
    const actions = this.store.node(id)?.props.actions;
    const act = object(actions) ? text(actions.click) : undefined;
    if (act) this.store.emit(act === "select" || act === "activate" ? { id, ev: act, item: id } : { id, ev: "action", act });
  }

  #act(view: TrayView, act: string, value: string) {
    this.store.emit({ id: view.id, ev: "action", act, value });
  }

  #rows(view: TrayView) {
    const peek = view.peek && this.store.node(view.peek.id);
    const list = peek?.children.map(this.store.node).find(node => node?.props.role === "collab.view.tray.done");
    return list?.children.flatMap(id => {
      const node = this.store.node(id);
      const ref = node?.props.role === "collab.view.tray.done.item" ? text(node.props.ref) : undefined;
      return ref ? [{ id, ref }] : [];
    }) ?? [];
  }

  key(e: KeyboardEvent, blankDraft: () => boolean) {
    const view = this.#view;
    if (!view || !view.cards.length || !this.store.canAct(view.id)) return false;
    const key = e.key;
    const plain = !e.altKey && !e.ctrlKey && !e.metaKey && (!e.shiftKey || key === "Tab");
    const lastLeft = this.#leftAt;
    this.#leftAt = -Infinity;
    if (!plain) return false;
    const { card, row } = this.#selection;
    if (key === "Escape") {
      if (e.timeStamp - this.#escAt < 350) return true;
      if (!view.peek) return false;
      this.#escAt = e.timeStamp;
      this.#act(view, "tray.peek", "");
      return true;
    }
    if (card === undefined) {
      if (key !== "ArrowLeft" || e.repeat || !blankDraft()) return false;
      if (e.timeStamp - lastLeft >= 500) {
        this.#leftAt = e.timeStamp;
        return false;
      }
      this.select(this.#first(view));
      return true;
    }

    const selected = view.cards.find(c => c.ref === card);
    if (key === "ArrowLeft" || key === "ArrowRight" || key === "Home" || key === "End") {
      const first = view.exit ? -1 : 0, last = view.cards.length - 1;
      const at = view.cards.findIndex(c => c.ref === card);
      const next = Math.max(first, Math.min(last, key === "Home" ? first : key === "End" ? last : at + (key === "ArrowLeft" ? -1 : 1)));
      const target = view.cards[next];
      this.select(target?.ref ?? null);
      const peek = target?.look ? target.ref : "";
      if (view.peek && view.peek.ref !== peek) this.#act(view, "tray.peek", peek);
      return true;
    }
    const done = selected?.item === "done" && view.peek?.ref === card;
    if (done && (key === "ArrowUp" || key === "ArrowDown" || key === "Enter")) {
      const rows = this.#rows(view);
      const at = rows.findIndex(r => r.id === row);
      if (key !== "Enter" && rows.length) {
        const next = at < 0 ? key === "ArrowDown" ? 0 : rows.length - 1 : at + (key === "ArrowDown" ? 1 : -1);
        this.#set(card, rows[Math.max(0, Math.min(rows.length - 1, next))].id);
        return true;
      }
      if (key === "Enter" && at >= 0) {
        this.#act(view, "tray.open", rows[at].ref);
        return true;
      }
    }
    if (key === "ArrowUp") return true;
    if (key === "ArrowDown" || key === "Tab") return this.select(undefined), true;
    if (key === "Enter" && card === null) return this.back(), true;
    if (key === " " || key === "Enter") {
      if (selected && key === " " && selected.look) this.#act(view, "tray.peek", view.peek?.ref === selected.ref ? "" : selected.ref);
      if (selected && key === "Enter") {
        this.#act(view, selected.item === "done" ? "tray.peek" : "tray.open", selected.ref);
        if (selected.item === "job") this.select(undefined);
      }
      return true;
    }
    return false;
  }
}
