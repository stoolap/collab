import type { ReactNode } from "react";

export type Tone = "working" | "wait" | "ok" | "bad" | "idle";

/** A dot and a word: what something is doing. The word carries the meaning; the colour only repeats it. */
export function Status({ tone, children }: { tone: Tone; children: ReactNode }) {
  return (
    <span className="c-status" data-tone={tone}>
      <span className="c-status-dot" aria-hidden="true" />
      {children}
    </span>
  );
}
