import { Channel, invoke } from "@tauri-apps/api/core";
import type { LiveEvents } from "./live";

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
};

/** The desktop WebView has an app-local transport, not a browser pairing key. */
export class DesktopLink {
  #session?: Session;
  #retry?: ReturnType<typeof setTimeout>;

  constructor(private readonly events: LiveEvents) {}

  connect() {
    if (this.#session) return;
    clearTimeout(this.#retry);
    const session: Session = {
      channel: new Channel(), input: [], inputBytes: 0, sending: false, received: 0, confirmed: 0, acking: false,
    };
    this.#session = session;
    session.channel.onmessage = message => {
      if (this.#session !== session) return;
      if (!(message instanceof ArrayBuffer) || message.byteLength === 0) return this.#lost(session);
      this.events.bytes(new Uint8Array(message));
      ++session.received;
      this.#scheduleAck(session);
    };
    void invoke<number>("terminal_connect", { channel: session.channel }).then(id => {
      if (this.#session !== session) return invoke("terminal_disconnect", { id }).catch(() => {});
      session.id = id;
      // Check an idle link too: an interrupted WebView callback can leave a gap in channel delivery.
      session.probe = setInterval(() => { if (!document.hidden) this.#scheduleAck(session, true); }, 1000);
      this.events.open();
    }).catch(() => this.#lost(session));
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
    const id = session.id;
    session.ackFrame = requestAnimationFrame(() => {
      session.ackFrame = undefined;
      session.acking = true;
      const count = session.received;
      void invoke("terminal_ack", { id, count }).then(() => {
        session.confirmed = count;
        session.acking = false;
        if (this.#session === session) this.#scheduleAck(session);
      }).catch(() => this.#lost(session));
    });
  }

  #lost(session: Session) {
    if (this.#session !== session) return;
    this.dispose();
    if (session.id !== undefined) this.events.closed();
    this.events.status("retrying", "Connection lost. Reconnecting…");
    this.#retry = setTimeout(() => this.connect(), 250);
  }

  dispose() {
    clearTimeout(this.#retry);
    const session = this.#session;
    this.#session = undefined;
    if (!session) return;
    clearInterval(session.probe);
    if (session.ackFrame !== undefined) cancelAnimationFrame(session.ackFrame);
    if (session.id !== undefined) void invoke("terminal_disconnect", { id: session.id }).catch(() => {});
  }
}
