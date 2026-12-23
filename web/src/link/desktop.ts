import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
import type { AttachmentAccess, LiveEvents } from "./live";

const frames = 64, bytes = 8 << 20;

type Session = {
  id?: number;
  channel: Channel<ArrayBuffer>;
  input: Uint8Array<ArrayBuffer>[];
  inputBytes: number;
  sending: boolean;
  received: number;
  confirmed: number;
  ackFrame?: number;
  acking: boolean;
  probe?: ReturnType<typeof setInterval>;
  links: AbortController;
};

type Connected = { id: number; files?: { text: number; image: number } };

/** The desktop WebView has an app-local transport, not a browser pairing key. */
export class DesktopLink {
  #session?: Session;
  #retry?: ReturnType<typeof setTimeout>;
  #needsReload = false;

  constructor(private readonly events: LiveEvents) {}

  connect() {
    if (this.#session || this.#needsReload) return;
    clearTimeout(this.#retry);
    const session: Session = {
      channel: new Channel(), input: [], inputBytes: 0, sending: false, received: 0, confirmed: 0, acking: false,
      links: new AbortController(),
    };
    this.#session = session;
    session.channel.onmessage = message => {
      if (this.#session !== session) return;
      if (!(message instanceof ArrayBuffer) || message.byteLength === 0) return this.#lost(session);
      this.events.bytes(new Uint8Array(message));
      ++session.received;
      this.#scheduleAck(session);
    };
    const attachmentStopped = new Channel<null>();
    attachmentStopped.onmessage = () => { if (this.#session === session) this.events.attachmentStopped?.(); };
    const generation = new URLSearchParams(window.location.search).get("generation");
    void invoke<Connected>("terminal_connect", { channel: session.channel, attachmentStopped, generation }).then(({ id, files }) => {
      if (this.#session !== session) return invoke("terminal_disconnect", { id }).catch(() => {});
      session.id = id;
      // Check an idle link too: an interrupted WebView callback can leave a gap in channel delivery.
      session.probe = setInterval(() => { if (!document.hidden) this.#scheduleAck(session, true); }, 1000);
      document.addEventListener("visibilitychange", () => {
        if (!document.hidden || session.ackFrame === undefined) return;
        cancelAnimationFrame(session.ackFrame);
        this.#ack(session, id);
      }, { signal: session.links.signal });
      const links = (event: MouseEvent) => {
        if (event.defaultPrevented || (event.type === "auxclick" && event.button !== 1)) return;
        const anchor = event.composedPath().find(node => node instanceof HTMLAnchorElement);
        if (!(anchor instanceof HTMLAnchorElement) || !["http:", "https:"].includes(anchor.protocol)) return;
        event.preventDefault();
        void invoke("open_external", { id, url: anchor.href }).catch(() => {});
      };
      document.addEventListener("click", links, { capture: true, signal: session.links.signal });
      document.addEventListener("auxclick", links, { capture: true, signal: session.links.signal });
      if (files) {
        let sequence = 0;
        const filesOrigin = convertFileSrc("", "collab-files").replace(/\/$/, "");
        const post = async (path: string, options: RequestInit) => {
          options.signal?.throwIfAborted();
          // WebKitGTK can crash when a custom scheme reads a Blob request body.
          const body = options.body instanceof Blob ? await options.body.arrayBuffer() : options.body;
          options.signal?.throwIfAborted();
          const request = ++sequence;
          const headers = new Headers(options.headers);
          headers.set("collab-terminal", String(id));
          headers.set("collab-request", String(request));
          const cancel = () => { void invoke("file_cancel", { id, path, sequence: request }).catch(() => {}); };
          options.signal?.addEventListener("abort", cancel, { once: true });
          try {
            return await fetch(filesOrigin + path, { ...options, body, headers, mode: "cors", credentials: "omit" });
          } finally {
            options.signal?.removeEventListener("abort", cancel);
          }
        };
        const grant = (max_bytes: number): AttachmentAccess => ({ token: "", max_bytes, post });
        const images = grant(files.image);
        this.events.open(images, images, grant(files.text));
      } else this.events.open();
    }).catch(error => this.#lost(session, error === "Reload project page"));
  }

  send(message: Uint8Array<ArrayBuffer>) {
    const session = this.#session;
    if (session?.id === undefined) return;
    if (session.input.length === frames || message.byteLength > bytes - session.inputBytes) return this.#lost(session);
    session.input.push(message);
    session.inputBytes += message.byteLength;
    if (session.sending) return;
    session.sending = true;
    void this.#send(session, session.id).catch(() => this.#lost(session));
  }

  async #send(session: Session, id: number) {
    while (this.#session === session && session.input.length) {
      const message = session.input[0];
      await invoke("terminal_input", message, { headers: { "collab-terminal": String(id) } });
      session.input.shift();
      session.inputBytes -= message.byteLength;
    }
    session.sending = false;
  }

  #scheduleAck(session: Session, probe = false) {
    if (session.id === undefined || session.ackFrame !== undefined || session.acking || (!probe && session.received === session.confirmed)) return;
    // A hidden page draws no animation frame, and the app ends a connection that does not confirm in time.
    if (document.hidden) this.#ack(session, session.id);
    else session.ackFrame = requestAnimationFrame(() => this.#ack(session, session.id!));
  }

  #ack(session: Session, id: number) {
    session.ackFrame = undefined;
    session.acking = true;
    const count = session.received;
    void invoke("terminal_ack", { id, count }).then(() => {
      session.confirmed = count;
      session.acking = false;
      if (this.#session === session) this.#scheduleAck(session);
    }).catch(() => this.#lost(session));
  }

  #lost(session: Session, needsReload = false) {
    if (this.#session !== session) return;
    this.dispose();
    if (session.id !== undefined) this.events.closed();
    if (needsReload) {
      this.#needsReload = true;
      return this.events.status("reload-page", "Could not reconnect to the project.");
    }
    this.events.status("retrying", "Connection lost. Reconnecting…");
    this.#retry = setTimeout(() => this.connect(), 250);
  }

  dispose() {
    clearTimeout(this.#retry);
    const session = this.#session;
    this.#session = undefined;
    if (!session) return;
    session.links.abort();
    clearInterval(session.probe);
    if (session.ackFrame !== undefined) cancelAnimationFrame(session.ackFrame);
    if (session.id !== undefined) void invoke("terminal_disconnect", { id: session.id }).catch(() => {});
  }
}
