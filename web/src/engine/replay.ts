import { type Delta, type Effect, type Registry, Surface, object } from "./index";

export type Notices = {
  update(surface: Surface, delta?: Delta): void;
  close(id: string): void;
  warn(message: string): void;
};

interface Message {
  dir: "in" | "out";
  verb: string;
  body: unknown;
}

/** Keeps the model current even when a view cannot redraw. */
export class Replay {
  readonly #surfaces = new Map<string, Surface>();
  readonly #dirty = new Map<string, { focus?: Extract<Effect, { type: "focus" }> }>();
  readonly #closed = new Set<string>();
  #hidden = false;

  constructor(private readonly registry: Registry, private readonly view: Notices) {}

  surface(id: string) { return this.#surfaces.get(id); }

  visibility(hidden: boolean) {
    if (this.#hidden === hidden) return;
    this.#hidden = hidden;
    if (hidden) return;
    for (const id of this.#closed) this.view.close(id);
    this.#closed.clear();
    for (const [id, state] of this.#dirty) {
      const surface = this.#surfaces.get(id)!;
      const focus = state.focus;
      const effects = !surface.error && focus && (focus.id === null || surface.node(focus.id)) ? [focus] : [];
      this.view.update(surface, { reset: true, changes: [], effects, error: surface.error });
    }
    this.#dirty.clear();
  }

  accept(message: Message) {
    const { dir, verb, body } = message;
    if ((dir === "in" && (verb === "r" || verb === "e")) ||
      (dir === "out" && (verb === "q" || verb === "s"))) return;
    if (dir !== "out" || !["o", "f", "x"].includes(verb)) {
      this.view.warn(`Unknown recorded message: ${dir}/${verb}`);
      return;
    }
    const id = object(body) ? body[verb === "f" ? "sf" : "id"] : undefined;
    if (!object(body) || typeof id !== "string" || !id) {
      this.view.warn(`Invalid recorded message: ${verb}`);
      return;
    }

    const surface = this.#surfaces.get(id);
    if (verb === "o") {
      if (surface) {
        this.view.warn(`Surface already open: ${id}`);
        return;
      }
      const opened = new Surface(id, this.registry);
      this.#surfaces.set(id, opened);
      if (this.#hidden) this.#dirty.set(id, {});
      else this.view.update(opened);
    } else if (!surface) {
      this.view.warn(`Surface is not open: ${id}`);
    } else if (verb === "x") {
      this.#surfaces.delete(id);
      this.#dirty.delete(id);
      if (this.#hidden) this.#closed.add(id);
      else this.view.close(id);
    } else {
      const delta = surface.apply(body.s, body.ops);
      if (this.#hidden) {
        const state = this.#dirty.get(id) ?? {};
        for (const effect of delta.effects) if (effect.type === "focus") state.focus = effect;
        this.#dirty.set(id, state);
      } else {
        this.view.update(surface, delta);
      }
    }
  }
}
