const slowAfter = 300, verySlowAfter = 1000, goodBelow = 200, slowBelow = 700;
const recovery = 10_000, normalInterval = 30_000, fastInterval = 2000, inputWait = 250;
const automaticInterval = 60 * 60 * 1000;

type Connected = "good" | "slow" | "very-slow";
export type LinkQualityValue = Readonly<{ level: Connected | "lost"; ms: number }>;
const good: LinkQualityValue = { level: "good", ms: 0 };
type Timer = ReturnType<typeof setTimeout>;

export class LinkQuality {
  #value = good;
  #listeners = new Set<() => void>();
  #readings: number[] = [];
  #recoveringSince?: number;
  #fast = false;
  #lastProbe = -Infinity;
  #timer?: Timer;
  #inputTimer?: Timer;
  #inputs: { due: number; n: number }[] = [];
  #pending = false;
  #generation = 0;
  #active = false;
  #lastAutomatic = -Infinity;

  constructor(private readonly probe: (sample: (ms: number) => void) => boolean,
    private readonly hidden: () => boolean, private readonly confirmed: () => number | undefined) {}

  snapshot = () => this.#value;
  subscribe = (listener: () => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  start() {
    this.stop();
    this.#active = true;
    this.#schedule();
  }

  stop(lost = false) {
    this.#active = false;
    this.#generation++;
    this.#pending = false;
    this.#fast = false;
    this.#lastProbe = -Infinity;
    this.#recoveringSince = undefined;
    this.#readings.length = 0;
    clearTimeout(this.#timer);
    this.#clearInputs();
    this.#show(lost ? "lost" : "good", 0);
  }

  visibility() {
    if (this.hidden()) this.#clearInputs();
    this.#schedule();
  }

  input(n: number) {
    if (!this.#active || this.#fast || this.hidden()) return;
    this.#inputs.push({ due: performance.now() + inputWait, n });
    if (this.#inputs.length === 1) this.#watchInput();
  }

  takeAutomaticNotice() {
    const now = performance.now();
    if (now - this.#lastAutomatic < automaticInterval) return false;
    this.#lastAutomatic = now;
    return true;
  }

  #clearInputs() {
    clearTimeout(this.#inputTimer);
    this.#inputs.length = 0;
  }

  #watchInput() {
    const first = this.#inputs[0];
    if (!first) return;
    this.#inputTimer = setTimeout(() => {
      const confirmed = this.confirmed();
      if (confirmed === undefined || this.hidden()) return this.#clearInputs();
      if (confirmed < first.n) {
        this.#faster();
        this.#schedule();
      } else {
        while (this.#inputs.length && this.#inputs[0]!.n <= confirmed) this.#inputs.shift();
        this.#watchInput();
      }
    }, Math.max(0, first.due - performance.now()));
  }

  #faster() {
    this.#fast = true;
    this.#clearInputs();
  }

  #schedule() {
    clearTimeout(this.#timer);
    if (!this.#active || this.#pending || this.hidden()) return;
    const interval = this.#fast ? fastInterval : normalInterval;
    this.#timer = setTimeout(() => {
      if (this.hidden()) return;
      const generation = this.#generation;
      this.#lastProbe = performance.now();
      this.#pending = true;
      if (!this.probe(ms => {
        if (generation !== this.#generation) return;
        this.#pending = false;
        if (!this.hidden()) this.#sample(ms);
        this.#schedule();
      })) this.#pending = false;
    }, Math.max(0, this.#lastProbe + interval - performance.now()));
  }

  #sample(ms: number) {
    if (ms > slowAfter) this.#faster();
    this.#readings.push(ms);
    if (this.#readings.length > 5) this.#readings.shift();
    const over = (limit: number) => this.#readings.filter(value => value > limit).length >= 3;
    let level = this.#value.level as Connected;
    if (level !== "very-slow" && over(verySlowAfter)) level = "very-slow";
    else if (level === "good" && over(slowAfter)) level = "slow";
    if (level !== this.#value.level) this.#recoveringSince = undefined;

    const below = level === "very-slow" ? slowBelow : goodBelow;
    if (this.#fast && ms < below) {
      const now = performance.now();
      const since = this.#recoveringSince ??= now;
      if (now - since >= recovery) {
        this.#recoveringSince = undefined;
        if (level === "very-slow") level = "slow";
        else { level = "good"; this.#fast = false; }
      }
    } else this.#recoveringSince = undefined;
    this.#show(level, level === "good" ? 0 : Math.round(ms / 10) * 10);
  }

  #show(level: LinkQualityValue["level"], ms: number) {
    if (level === this.#value.level && ms === this.#value.ms) return;
    this.#value = { level, ms };
    for (const listener of this.#listeners) listener();
  }
}
