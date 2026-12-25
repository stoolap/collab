import type { ProgramStatus } from "../link/terminal";

/** The person's choice: "on", "off", or "never" (Later). It outlives the tab, per address and port. */
const choiceKey = "collab-web.1 notifications";
/** The last status this tab saw, so a reconnect, reload or restart does not notify of it again. */
const seenKey = "collab-web.1 status";
/** The last event this tab saw, from a collab that numbers them. */
const eventKey = "collab-web.1 event";
const loud = new Set(["blocked", "error", "done"]);
const bodyLimit = 120;

export const texts = {
  offer: "Get a notification when a member needs you and this tab is in the background.",
  denied: "Blocked by the browser. Allow notifications for this page in its site settings.",
  dismissed: "The browser did not grant permission. Try again to turn on notifications.",
  unsupported: "This browser does not support notifications.",
};

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;
export type NotifyEnv = {
  Notification?: Pick<typeof Notification, "permission" | "requestPermission"> & (new (title: string, options?: NotificationOptions) => Notification);
  /** The desktop app sends the notifications of this page itself. */
  native?: boolean;
  document: Pick<Document, "hidden" | "hasFocus">;
  local?: Store;
  session?: Store;
  /** Brings this tab forward. */
  focus(): void;
  /** Tells collab the notice was clicked, so it opens what the notice told of. */
  returned(): void;
  icon?(): string | undefined;
};

const read = (store: Store | undefined, key: string) => { try { return store?.getItem(key) ?? null; } catch { return null; } };
const write = (store: Store | undefined, key: string, value: string | null) => {
  try { if (value === null) store?.removeItem(key); else store?.setItem(key, value); } catch { /* The choice holds for this page only. */ }
};
const cut = (text: string) => text.length > bodyLimit ? `${text.slice(0, bodyLimit - 1)}…` : text;

/**
 * The system notification for collab's status (OSC 7501, as Tern gets it). It notifies of a permission ask,
 * plan, message, failed turn or finished work while the tab is hidden or the window unfocused, once per event.
 */
export class SystemNotices {
  #open?: { note: Notification; done: boolean; msg: string };
  #last?: ProgramStatus;
  #event?: string;
  #missed = false;
  #listeners = new Set<() => void>();

  constructor(private readonly env: NotifyEnv) {}

  get native() { return !!this.env.native; }
  get supported() { return !this.native && !!this.env.Notification; }
  get on() { return this.supported && this.env.Notification!.permission === "granted" && read(this.env.local, choiceKey) === "on"; }
  get unavailable() {
    const N = this.env.Notification;
    return !N ? texts.unsupported : N.permission === "denied" ? texts.denied : undefined;
  }

  subscribe(listener: () => void) {
    this.#listeners.add(listener);
    return () => { this.#listeners.delete(listener); };
  }

  status(status: ProgramStatus) {
    const last = this.#last;
    this.#last = status;
    // A change to the desktop tab's marks is not a new notice.
    if (last && last.event === status.event && ((last.working !== undefined && status.working !== undefined && last.working !== status.working) ||
      (last.waiting !== undefined && status.waiting !== undefined && last.waiting !== status.waiting)) &&
      last.state === status.state && last.kind === status.kind && last.msg === status.msg && last.quiet === status.quiet) return;
    const event = status.event === undefined ? undefined : String(status.event);
    const told = event !== undefined && (event === this.#event || event === read(this.env.session, eventKey));
    if (event !== undefined) {
      this.#event = event;
      if (!told) write(this.env.session, eventKey, event);
    }
    if (!loud.has(status.state)) {
      // Working or idle: the event is over, and the same text later is a new one. All work finished stays until read.
      write(this.env.session, seenKey, null);
      if (!this.#open?.done) this.close();
      return;
    }
    // Seen in Tern, this event or one before it: no notice stays open, and no offer comes for it.
    if (status.quiet) {
      this.close();
      this.#missed = false;
    }
    const key = `${status.state}:${status.kind ?? ""}:${status.msg ?? ""}`;
    const same = read(this.env.session, seenKey) === key;
    // The number tells a new event with an old text, and an old event whose text is back.
    if (event === undefined ? same : told && same) return;
    write(this.env.session, seenKey, key);
    if (told) {
      // What the notice names still waits when its text begins with the one now.
      if (this.#open && !this.#open.done && !this.#open.msg.startsWith(status.msg ?? "")) this.close();
      return;
    }
    this.close();
    if (status.quiet || !this.#away()) return;
    this.#missed = true;
    if (!this.on) return;
    try {
      const note = new this.env.Notification!(status.title || "Collab", { body: cut(status.msg ?? ""), tag: "collab", icon: this.env.icon?.() });
      note.onclick = () => {
        // Decided before focus: focus can run back(), which closes this notice at once.
        const current = this.#open?.note === note;
        this.env.focus();
        // A notice closed since (resolved, or replaced by a newer one) only brings the tab forward.
        if (!current) return;
        this.close();
        this.env.returned();
      };
      this.#open = { note, done: status.state === "done", msg: status.msg ?? "" };
    } catch { /* A browser that refuses a page notification still shows the page. */ }
  }

  /** The person is back on the tab. True once, when a notice was missed and the offer may show. */
  back() {
    if (this.#away()) return false;
    this.close();
    const missed = this.#missed;
    this.#missed = false;
    return missed && this.supported && this.env.Notification!.permission === "default" && read(this.env.local, choiceKey) === null;
  }

  close() {
    this.#open?.note.close();
    this.#open = undefined;
  }

  /** Turns notifications on from the person's click. Returns why they stay off. */
  async turnOn(): Promise<string | undefined> {
    const N = this.env.Notification;
    if (!N) return texts.unsupported;
    let permission = N.permission;
    if (permission === "default") {
      try { permission = await N.requestPermission(); } catch { permission = "denied"; }
    }
    if (permission === "granted") write(this.env.local, choiceKey, "on");
    this.#changed();
    return permission === "granted" ? undefined : permission === "denied" ? texts.denied : texts.dismissed;
  }

  turnOff() {
    write(this.env.local, choiceKey, "off");
    this.close();
    this.#changed();
  }

  notNow() {
    write(this.env.local, choiceKey, "never");
    this.#changed();
  }

  #away() { return this.env.document.hidden || !this.env.document.hasFocus(); }
  #changed() { for (const listener of this.#listeners) listener(); }
}
