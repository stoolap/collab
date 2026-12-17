/** One action the draft sent: where in the recording, from which node, and what. */
export interface Sent { at: number; node: string; action: string; value?: string }

/** How long the fake app takes to echo an edit back. */
export const ECHO_MS = 100;

/**
 * The app's end of the draft: it records each action by its node and action id, and echoes each
 * edit of the draft back after ECHO_MS, as an app that owns the text would. Nothing leaves the page.
 */
export class FakeEnd {
  #log: readonly Sent[] = [];
  readonly #listeners = new Set<() => void>();

  constructor(private readonly clock: () => number) {}

  log = () => this.#log;

  subscribe = (notify: () => void) => {
    this.#listeners.add(notify);
    return () => { this.#listeners.delete(notify); };
  };

  record(node: string, action: string, value?: string) {
    this.#log = [...this.#log, { at: this.clock(), node, action, ...(value === undefined ? {} : { value }) }];
    this.#listeners.forEach(notify => notify());
  }

  /** The edit comes back with its number after ECHO_MS. */
  edit(text: string, seq: number, echo: (text: string, seq: number) => void) {
    window.setTimeout(() => echo(text, seq), ECHO_MS);
  }
}
