import { answerProof, nonce, proofHex, protocol } from "./proof";

export type AttachmentAccess = { token: string; max_bytes: number; post?: (path: string, options: RequestInit) => Promise<Response> };
export type LiveStatus = "connecting" | "retrying" | "keeps-closing" | "code" | "wrong" | "expired" | "ended" | "other-tab" | "reload-page";

export type LiveEvents = {
  status(state: LiveStatus, message: string): void;
  open(attachment?: AttachmentAccess, preview?: AttachmentAccess, projectFiles?: AttachmentAccess): void;
  bytes(bytes: Uint8Array): void;
  attachmentStopped?(): void;
  closed(): void;
  /** The connection stayed open long enough to forget earlier short ones. */
  steady?(): void;
  key(value?: string): void;
  reload(): void;
};
type Stage = "hello" | "code" | "pairing" | "proof" | "checking" | "answer" | "open";
const encoder = new TextEncoder();
/** An open connection that closes sooner than this is a short one. */
const steadyAfter = 10_000;
/** This many short connections in a row change the message. */
const shortLimit = 3;
const latencyFrame = /^\{"t":"latency","n":[1-9][0-9]{8}\}$/;
const firstProbe = 100_000_000, lastProbe = 999_999_999, probeTimeout = 5000;
type Probe = { message: string; sent: number; timer: ReturnType<typeof setTimeout>; sample(ms: number): void };

type Transport = Pick<LiveLink, "connect" | "pair" | "send" | "dispose"> & Partial<Pick<LiveLink, "canProbe" | "probe">>;

const packagedOrigins = ["tauri://localhost", "http://tauri.localhost", "https://tauri.localhost"];

/** Tauri puts its object in every window, also in one that shows a group's own Web address. */
export function packagedPage() {
  return "__TAURI_INTERNALS__" in window && packagedOrigins.includes(`${window.location.protocol}//${window.location.host}`);
}

export function liveLink(url: URL, key: string | null, events: LiveEvents): Transport {
  if (!packagedPage()) return new LiveLink(url, key, events);
  let wanted = false;
  let desktop: Omit<Transport, "pair"> | undefined;
  let loading: Promise<void> | undefined;
  return {
    connect() {
      wanted = true;
      if (desktop) desktop.connect();
      else loading ??= import("./desktop").then(({ DesktopLink }) => {
        desktop = new DesktopLink(events);
        if (wanted) desktop.connect();
      }).catch(() => {
        loading = undefined;
        if (wanted) events.status("ended", "The desktop connection could not load");
      });
    },
    send(bytes) { desktop?.send(bytes); },
    pair() {},
    dispose() { wanted = false; desktop?.dispose(); },
  };
}

/** Only an authenticated connection can drive a terminal or request a page update. */
export class LiveLink {
  #socket?: WebSocket;
  #pair?: (code: string) => void;
  #opened = false;
  #page?: string;
  #key?: string;
  #stopped = false;
  #retry = 250;
  #timer?: ReturnType<typeof setTimeout>;
  #short = 0;
  #steady?: ReturnType<typeof setTimeout>;
  #latency = false;
  #probe?: Probe;
  #nextProbe = firstProbe;

  constructor(private readonly url: URL, key: string | null, private readonly events: LiveEvents) {
    this.#key = proofHex(key) ? key : undefined;
  }

  connect() {
    if (this.#socket || this.#stopped) return;
    this.events.status("connecting", this.#key ? "Connecting to your group…" : "Connecting to the local group…");
    const socket = new WebSocket(this.url, protocol);
    socket.binaryType = "arraybuffer";
    this.#socket = socket;
    let stage: Stage = "hello", page = "", c = "";
    let offer = false, offerPreview = false, offerFiles = false, attachment: AttachmentAccess | undefined;
    const files = () => ({ ...(offer ? { attachments: true } : {}), ...(offerPreview ? { image_preview: true } : {}), ...(offerFiles ? { files: true } : {}) });
    const write = (value: object) => { if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify(value)); };
    const stop = (code: number) => {
      if (this.#socket !== socket) return;
      this.#socket = undefined;
      this.#pair = undefined;
      this.#endProbe();
      // A steady connection ended its timer. A group that does not answer is not one that keeps closing.
      this.#short = this.#opened && this.#steady !== undefined ? this.#short + 1 : 0;
      this.#endSteady();
      if (this.#opened) { this.#opened = false; this.events.closed(); }
      if (socket.readyState < WebSocket.CLOSING) socket.close(code === 1006 ? 4003 : code);
      this.#stopped = code === 4000 || code === 4001 || code === 4003 || code === 4004;
      if (code === 4000) this.events.status("other-tab", "This group is open in another tab");
      else if (code === 4001 || code === 4004) {
        this.#key = undefined;
        this.events.key();
        this.events.status("ended", code === 4001 ? "The group has ended" : "Your group is not at this address");
      } else if (code === 4003) this.events.status("ended", "The group sent an invalid message");
      else {
        if (this.#short >= shortLimit) this.events.status("keeps-closing", "The connection keeps closing");
        else this.events.status("retrying", "Connection lost. Reconnecting…");
        this.#timer = setTimeout(() => { this.#timer = undefined; this.connect(); }, this.#retry);
        this.#retry = Math.min(2000, this.#retry * 2);
      }
    };
    const pair = (state: "code" | "wrong" | "expired", message = "") => {
      stage = "code";
      this.#pair = code => {
        stage = "pairing";
        this.#pair = undefined;
        write({ t: "code", code, ...files() });
      };
      this.events.status(state, message);
    };
    const receive = async (data: unknown) => {
      if (stage === "open") {
        if (data instanceof ArrayBuffer) {
          this.events.bytes(new Uint8Array(data));
          return;
        }
        if (attachment && data === '{"t":"attachment_stopped"}') return this.events.attachmentStopped?.();
        if (this.#latency && typeof data === "string" && latencyFrame.test(data)) {
          const probe = this.#probe;
          if (probe?.message === data) {
            this.#endProbe();
            probe.sample(performance.now() - probe.sent);
          }
          return;
        }
        return stop(4003);
      }
      if (typeof data !== "string" || data.length > 1024 || encoder.encode(data).length > 1024) return stop(4003);
      const message = JSON.parse(data) as Record<string, unknown> | null;
      if (!message || typeof message !== "object" || Array.isArray(message)) return stop(4003);
      const key = this.#key;
      if (stage === "hello" && message.t === "hello" && proofHex(message.page)) {
        page = message.page;
        offer = message.attachments === true && this.events.attachmentStopped !== undefined;
        offerPreview = message.image_preview === true;
        offerFiles = message.files === true;
        if (!key) pair("code");
        else { c = nonce(); stage = "proof"; write({ t: "resume", c, ...files() }); }
      } else if (stage === "proof" && key && message.t === "proof" && proofHex(message.s) && proofHex(message.mac)) {
        stage = "checking";
        const mac = await answerProof(key, c, message.s, this.url.host, page, message.mac);
        if (this.#socket !== socket) return;
        if (!mac) return stop(4004);
        stage = "answer";
        write({ t: "answer", mac });
      } else if (stage === "pairing" && message.t === "no") {
        if (message.why === "wrong" && typeof message.left === "number" && Number.isInteger(message.left) && message.left >= 1 && message.left <= 4) {
          pair("wrong", `Incorrect code. ${message.left} ${message.left === 1 ? "try" : "tries"} left.`);
        } else if (message.why === "expired") pair("expired", "That code is no longer available. No tries left for that code.");
        else stop(4003);
      } else if (message.t === "open" && (stage === "pairing" && proofHex(message.key) || stage === "answer" && message.key === undefined)) {
        if (proofHex(message.key)) { this.#key = message.key; this.events.key(message.key); }
        if (this.#page !== undefined && this.#page !== page) { this.dispose(); this.events.reload(); return; }
        const grant = (value: unknown) => {
          const access = value as Partial<AttachmentAccess> | undefined;
          if (proofHex(access?.token) && typeof access.max_bytes === "number" && Number.isSafeInteger(access.max_bytes) && access.max_bytes > 0) {
            return { token: access.token, max_bytes: access.max_bytes };
          }
        };
        attachment = offer ? grant(message.attachment) : undefined;
        const preview = offerPreview ? grant(message.image_preview) : undefined;
        const projectFiles = offerFiles ? grant(message.files) : undefined;
        if (offer && !attachment || offerPreview && !preview || offerFiles && !projectFiles) return stop(4003);
        this.#page = page;
        this.#opened = true;
        this.#latency = message.latency === true;
        stage = "open";
        // Bytes do not prove a working connection: a loop of short ones can carry bytes each time.
        this.#steady = setTimeout(() => {
          this.#steady = undefined;
          this.#retry = 250;
          this.#short = 0;
          this.events.steady?.();
        }, steadyAfter);
        this.events.open(attachment, preview, projectFiles);
      } else stop(4003);
    };
    socket.addEventListener("open", () => { if (socket.protocol !== protocol) stop(4003); });
    socket.addEventListener("message", event => {
      if (this.#socket === socket) void receive(event.data).catch(() => stop(stage === "checking" ? 4004 : 4003));
    });
    socket.addEventListener("close", event => stop(event.code));
  }

  pair(code: string) {
    if (/^[0-9]{3} ?[0-9]{3}$/.test(code)) this.#pair?.(code.replace(" ", ""));
  }

  send(bytes: Uint8Array<ArrayBuffer>) {
    if (this.#opened && this.#socket?.readyState === WebSocket.OPEN) this.#socket.send(bytes);
  }

  canProbe() { return this.#opened && this.#latency; }

  /** Send one probe on the open socket. A timed-out sample has the timeout as its lower bound. */
  probe(sample: Probe["sample"]): boolean {
    const socket = this.#socket;
    if (!this.#opened || !this.#latency || this.#probe || !socket || socket.readyState !== WebSocket.OPEN) return false;
    const message = JSON.stringify({ t: "latency", n: this.#nextProbe });
    this.#nextProbe = this.#nextProbe === lastProbe ? firstProbe : this.#nextProbe + 1;
    const sent = performance.now();
    const timer = setTimeout(() => {
      this.#endProbe();
      sample(probeTimeout);
    }, probeTimeout);
    this.#probe = { message, sent, timer, sample };
    socket.send(message);
    return true;
  }

  #endProbe() {
    clearTimeout(this.#probe?.timer);
    this.#probe = undefined;
  }

  #endSteady() {
    clearTimeout(this.#steady);
    this.#steady = undefined;
  }

  dispose() {
    clearTimeout(this.#timer);
    this.#endSteady();
    this.#endProbe();
    const socket = this.#socket;
    this.#socket = undefined;
    this.#pair = undefined;
    this.#opened = false;
    socket?.close();
  }
}
