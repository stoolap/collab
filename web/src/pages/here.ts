/**
 * Tells collab whether the person is at this page: it is shown and has the focus. A message that comes to the
 * open conversation counts as read only then.
 */
export class Presence {
  #told?: boolean;
  #ready = false;

  constructor(private readonly page: Pick<Document, "hidden" | "hasFocus">, private readonly send: (here: boolean) => void) {}

  /** The program listens. */
  ready() {
    this.#ready = true;
    this.tell();
  }

  /** The connection ended: the next one gets it again. */
  reset() {
    this.#ready = false;
    this.#told = undefined;
  }

  tell() {
    const here = !this.page.hidden && this.page.hasFocus();
    if (!this.#ready || here === this.#told) return;
    this.#told = here;
    this.send(here);
  }
}
