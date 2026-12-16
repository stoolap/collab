export type StepState = "todo" | "done" | "now" | "you" | "bad";

/**
 * How far something has come: one station per step, joined by a line. It is one picture to a screen
 * reader, named by `label` (say "Review, step 4 of 5"), so it can sit inside a button.
 */
export function Steps({ steps, label }: { steps: StepState[]; label: string }) {
  return (
    <span className="c-steps" role="img" aria-label={label}>
      {steps.map((s, i) => <span key={i} className="c-step" data-state={s} data-reached={s !== "todo" || undefined} />)}
    </span>
  );
}
