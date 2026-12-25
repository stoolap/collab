import type { RecordedMessage } from "./recording";

type Message = Omit<RecordedMessage, "t">;
/**
 * A program's OSC 7501 status, as Tern reads it: `state` such as `blocked`, its `kind`, and the base64 `title` and `msg` decoded.
 * `event` is another number for each thing that came for the person.
 */
export type ProgramStatus = { state: string; kind?: string; title?: string; msg?: string; quiet: boolean; working?: boolean; waiting?: number; event?: number };
type Events = { message(message: Message): void; clipboard(text: string): void; error(message: string): void; status?(status: ProgramStatus): void };
type Chunks = { verb: string; id: string; params: Record<string, string>; parts: Uint8Array[]; length: number };

const ESC = 27, BEL = 7, ST = 92, APC = 95, OSC = 93, SEMI = 59;
const apcLimit = 262_144, otherLimit = 24 * 1024 * 1024, frameLimit = 400_000_000, statusLimit = 2048;
const encoder = new TextEncoder(), decoder = new TextDecoder("utf-8", { fatal: true });

const packet = (verb: string, body: unknown) => `\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`;

/**
 * The terminal input path takes APC replies and events, and raw bytes for keys and pastes. A numbered input goes
 * between `typing` and `typed`, so the program draws no frame with the input and without its number.
 */
export function terminalInput(message: { verb: string; body: unknown; typed?: number }): Uint8Array<ArrayBuffer> {
  const { verb, body, typed } = message;
  let input;
  if (verb === "k" && body && typeof body === "object" && "data" in body && typeof body.data === "string") input = body.data;
  else if (verb === "r" || verb === "e") input = packet(verb, body);
  else throw new Error("Unknown terminal input");
  return encoder.encode(typed === undefined ? input : packet("e", { ev: "typing" }) + input + packet("e", { ev: "typed", n: typed }));
}

/** One decoder per SDK connection. Discard partial packets when the connection closes. */
export class TerminalWire {
  #buffer: Uint8Array<ArrayBuffer> = new Uint8Array(1024);
  #length = 0;
  #kind = 0;
  #escape = false;
  #discard = false;
  #chunks?: Chunks;
  #oversized?: Pick<Chunks, "verb" | "id">;

  constructor(private readonly events: Events) {}

  feed(bytes: Uint8Array) {
    let i = 0;
    while (i < bytes.length) {
      if (this.#escape) {
        this.#escape = false;
        const byte = bytes[i++];
        if (this.#kind) {
          if (byte === ST) this.#finish();
          else {
            this.#kind = this.#length = 0;
            this.#discard = false;
            this.#start(byte);
          }
        } else this.#start(byte);
        continue;
      }
      if (!this.#kind) {
        const next = bytes.indexOf(ESC, i);
        if (next < 0) return;
        this.#escape = true;
        i = next + 1;
      } else {
        let end = i;
        while (end < bytes.length && bytes[end] !== ESC && bytes[end] !== BEL) end++;
        this.#append(bytes.subarray(i, end));
        i = end;
        if (i < bytes.length) {
          if (bytes[i++] === ESC) this.#escape = true;
          else if (this.#kind === OSC) this.#finish();
          else this.#kind = this.#length = 0;
        }
      }
    }
  }

  #start(byte: number) {
    if (byte === APC || byte === OSC) { this.#kind = byte; this.#discard = false; }
    else if (byte === ESC) this.#escape = true;
  }

  #append(bytes: Uint8Array) {
    if (this.#discard) return;
    const limit = this.#kind === APC ? apcLimit : otherLimit;
    const need = this.#length + bytes.length;
    if (need > limit) {
      this.#discard = true;
      this.#length = 0;
      this.#chunks = undefined;
      this.events.error("Terminal packet exceeds its size limit.");
      return;
    }
    if (need > this.#buffer.length) {
      const grown = new Uint8Array(Math.min(limit, Math.max(need, this.#buffer.length * 2)));
      grown.set(this.#buffer.subarray(0, this.#length));
      this.#buffer = grown;
    }
    this.#buffer.set(bytes, this.#length);
    this.#length = need;
  }

  #finish() {
    const bytes = this.#buffer.subarray(0, this.#length);
    const kind = this.#kind;
    this.#kind = this.#length = 0;
    if (this.#discard) return;
    if (kind === OSC && bytes[0] === 55 && bytes[1] === 53 && bytes[2] === 48 && bytes[3] === 49 && bytes[4] === SEMI) {
      this.#status(bytes.subarray(5));
      return;
    }
    try {
      if (kind === APC) this.#apc(bytes);
      else if (bytes[0] === 53 && bytes[1] === 50 && bytes[2] === SEMI) {
        const payload = bytes.indexOf(SEMI, 3);
        if (payload < 0) throw new Error();
        const text = decoder.decode(bytes.subarray(payload + 1));
        // The program only writes clipboard values. It cannot read the browser clipboard.
        if (text !== "?") this.events.clipboard(decoder.decode(Uint8Array.from(atob(text), c => c.charCodeAt(0))));
      }
    } catch {
      this.events.error("Malformed terminal packet.");
    }
  }

  /** Tern's `key=value` fields split by `:`. Unknown keys are ignored; an oversized or malformed record is dropped silently. */
  #status(bytes: Uint8Array) {
    if (!this.events.status || bytes.length > statusLimit) return;
    const fields: Record<string, string> = Object.create(null);
    const text = (value?: string) => value === undefined ? undefined : decoder.decode(Uint8Array.from(atob(value), c => c.charCodeAt(0)));
    let status: ProgramStatus;
    try {
      for (const field of decoder.decode(bytes).split(":")) {
        const equal = field.indexOf("=");
        if (equal > 0) fields[field.slice(0, equal)] = field.slice(equal + 1);
      }
      status = { state: fields.state, kind: fields.kind, title: text(fields.title), msg: text(fields.msg), quiet: fields.quiet === "1" };
      if (fields.working === "0" || fields.working === "1") status.working = fields.working === "1";
      if (/^(?:0|[1-9][0-9]?)$/.test(fields.waiting)) status.waiting = Number(fields.waiting);
      if (/^[1-9][0-9]{0,14}$/.test(fields.event)) status.event = Number(fields.event);
    } catch { return; }
    if (status.state) this.events.status(status);
  }

  #apc(bytes: Uint8Array) {
    if (bytes.length < 6 || bytes[0] !== 116 || bytes[1] !== 115 || bytes[2] !== 112 || bytes[3] !== SEMI || bytes[5] !== SEMI) return;
    const verb = String.fromCharCode(bytes[4]);
    const params: Record<string, string> = Object.create(null);
    let at = 6;
    for (let end = bytes.indexOf(SEMI, at); end !== -1; end = bytes.indexOf(SEMI, at)) {
      const equal = bytes.indexOf(61, at);
      if (equal <= at || equal >= end) break;
      const key = String.fromCharCode(...bytes.subarray(at, Math.min(equal, at + 129)));
      if (key.length !== equal - at || !/^[\w-]+$/.test(key)) break;
      const value = bytes.subarray(equal + 1, end);
      if (value.some(byte => byte < 33 || byte > 126)) break;
      params[key] = decoder.decode(value);
      at = end + 1;
    }
    const id = params.c, more = params.m === "1";
    if (this.#oversized?.verb === verb && this.#oversized.id === id) {
      if (!more) this.#oversized = undefined;
      return;
    }
    this.#oversized = undefined;
    let group = this.#chunks;
    if (group && (group.verb !== verb || group.id !== id)) {
      this.#chunks = group = undefined;
      this.events.error("Interrupted chunked terminal packet.");
    }
    if (!"qofbsx".includes(verb)) return;
    const body = bytes.subarray(at);
    if (id !== undefined && (more || group)) {
      delete params.c;
      delete params.m;
      group ??= { verb, id, params, parts: [], length: 0 };
      group.length += body.length;
      this.#chunks = undefined;
      if (group.length > (verb === "f" ? frameLimit : otherLimit)) {
        if (more) this.#oversized = { verb, id };
        this.events.error("Chunked terminal packet exceeds its size limit.");
        return;
      }
      if (more) {
        group.parts.push(body.slice());
        this.#chunks = group;
        return;
      }
      const joined = new Uint8Array(group.length);
      let offset = 0;
      for (const piece of group.parts) { joined.set(piece, offset); offset += piece.length; }
      joined.set(body, offset);
      this.#message(verb, group.params, joined);
    } else this.#message(verb, params, body);
  }

  #message(verb: string, params: Record<string, string>, bytes: Uint8Array) {
    const body = decoder.decode(bytes);
    this.events.message({ dir: "out", verb, ...(verb === "b" && { params }), body: verb === "b" ? body : JSON.parse(body) });
  }
}
