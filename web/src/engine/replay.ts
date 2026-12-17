import { type Delta, type Effect, type Registry, Surface, frameSequence, object } from "./index";

export type Notices = {
  update(surface: Surface, delta?: Delta, sequence?: number): void;
  close(id: string): void;
  warn(message: string): void;
  style?(surface: Surface): void;
  styleError?(id: string | undefined, name: string, message: string): void;
  frameError?(msg: string, sf?: string, s?: number, op?: number): void;
  hello?(body: unknown): void;
  listening?(surface: Surface, open: boolean): void;
  hiddenFrame?(surface: Surface, sequence: number): void;
};

export interface Message {
  dir: "in" | "out";
  verb: string;
  params?: unknown;
  body: unknown;
}

/** Keeps the model current even when a view cannot redraw. */
export class Replay {
  readonly #surfaces = new Map<string, Surface>();
  readonly #sheets = new WeakMap<Surface, Map<string, { css: string; bytes: number }>>();
  readonly #dirty = new Map<string, { focus?: Extract<Effect, { type: "focus" }> }>();
  readonly #closed = new Set<string>();
  #hidden = false;

  constructor(private readonly registry: Registry, private readonly view: Notices) {}

  surface(id: string) { return this.#surfaces.get(id); }
  *sheets(surface: Surface) {
    for (const [name, { css }] of this.#sheets.get(surface) ?? []) yield { name, css };
  }

  #style(body: unknown) {
    const name = object(body) && typeof body.name === "string" ? body.name : "";
    const id = object(body) && typeof body.sf === "string" ? body.sf : undefined;
    const surface = id ? this.#surfaces.get(id) : [...this.#surfaces.values()].at(-1);
    const reject = (message: string) => this.view.styleError?.(id ?? surface?.id, name, message);
    if (!surface || !object(body) || (body.sf !== undefined && !id)) return reject("Unknown surface");
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(name)) return reject("Invalid sheet name");
    const css = body.css;
    if (css != null && typeof css !== "string") return reject("Expected CSS text");
    const sheets = this.#sheets.get(surface) ?? new Map();
    if ((sheets.get(name)?.css ?? "") === (css ?? "")) return;
    if (css) {
      if (css.length > 262144) return reject("Surface stylesheet limit exceeded");
      const bytes = new TextEncoder().encode(css).length;
      let total = bytes - (sheets.get(name)?.bytes ?? 0);
      for (const sheet of sheets.values()) total += sheet.bytes;
      if (total > 262144) return reject("Surface stylesheet limit exceeded");
      sheets.set(name, { css, bytes });
      this.#sheets.set(surface, sheets);
    } else sheets.delete(name);
    if (this.#hidden) {
      if (!this.#dirty.has(surface.id)) this.#dirty.set(surface.id, {});
    } else this.view.style?.(surface);
  }

  visibility(hidden: boolean) {
    if (this.#hidden === hidden) return;
    this.#hidden = hidden;
    if (hidden) return;
    for (const id of this.#closed) this.view.close(id);
    this.#closed.clear();
    for (const [id, state] of this.#dirty) {
      const surface = this.#surfaces.get(id)!;
      const focus = state.focus;
      const effects = focus && (focus.id === null || surface.node(focus.id)) ? [focus] : [];
      this.view.update(surface, { reset: true, changes: [], effects });
    }
    this.#dirty.clear();
  }

  accept(message: Message) {
    const { dir, verb, body } = message;
    if (dir === "in" && (verb === "r" || verb === "e")) return;
    if (dir === "out" && verb === "q") return this.view.hello?.(body);
    if (dir === "out" && verb === "s") return this.#style(body);
    if (dir === "out" && (verb === "b" || verb === "t")) return;
    if (dir !== "out" || !["o", "f", "x"].includes(verb)) {
      this.view.warn(`Unknown recorded message: ${dir}/${verb}`);
      return;
    }
    const id = object(body) ? body[verb === "f" ? "sf" : "id"] : undefined;
    if (!object(body) || typeof id !== "string" || !id) {
      if (verb === "f") this.view.frameError?.("Invalid frame surface", undefined, object(body) ? frameSequence(body.s) : undefined);
      else this.view.warn(`Invalid recorded message: ${verb}`);
      return;
    }

    const surface = this.#surfaces.get(id);
    if (verb === "o") {
      if (surface) {
        this.view.warn(`Surface already open: ${id}`);
        return;
      }
      const opened = new Surface(id, this.registry, body);
      this.#surfaces.set(id, opened);
      if (this.#hidden) this.#dirty.set(id, {});
      else this.view.update(opened);
      if (body.listen !== false) this.view.listening?.(opened, true);
    } else if (!surface) {
      if (verb === "f") this.view.frameError?.("Frame surface is not open", id, frameSequence(body.s));
      else this.view.warn(`Surface is not open: ${id}`);
    } else if (verb === "x") {
      this.#surfaces.delete(id);
      this.#dirty.delete(id);
      if (this.#hidden) this.#closed.add(id);
      else this.view.close(id);
      if (surface.options.listen !== false) this.view.listening?.(surface, false);
    } else {
      const { s, ops } = body;
      const delta = surface.apply(s, ops);
      const listening = surface.options.listen !== false;
      const applied = surface.sequence;
      if (delta.error) {
        if (listening) this.view.frameError?.(delta.error, id, frameSequence(s));
        return;
      }
      if (listening && delta.rejected) {
        for (const { op, msg } of delta.rejected) this.view.frameError?.(msg, id, applied, op);
      }
      const sequence = listening && applied > 0 ? applied : undefined;
      if (this.#hidden) {
        const state = this.#dirty.get(id) ?? {};
        for (const effect of delta.effects) if (effect.type === "focus") state.focus = effect;
        this.#dirty.set(id, state);
        if (sequence !== undefined) this.view.hiddenFrame?.(surface, sequence);
      } else {
        this.view.update(surface, delta, sequence);
      }
    }
  }
}
