import type { ReactNode } from "react";

export interface CardProps {
  /** The small line on top: what kind of thing this is. */
  kind?: ReactNode;
  /** The head's right end: a time, a state. */
  end?: ReactNode;
  title?: ReactNode;
  children?: ReactNode;
  actions?: ReactNode;
  /** The card open elsewhere (on a desk). */
  current?: boolean;
  /** Settled: drawn quieter. */
  answered?: boolean;
  label?: string;
}

/** One object on its paper: a question, a poll, a tool call. A card never holds another card. */
export function Card({ kind, end, title, children, actions, current, answered, label }: CardProps) {
  return (
    <article className="c-card" aria-current={current || undefined} data-answered={answered || undefined} aria-label={label}>
      {kind || end ? (
        <div className="c-card-head">
          {kind}
          {end ? <span className="c-card-head-end">{end}</span> : null}
        </div>
      ) : null}
      <div className="c-card-body">
        {title ? <h3 className="c-card-title">{title}</h3> : null}
        {children}
        {actions ? <div className="c-card-actions">{actions}</div> : null}
      </div>
    </article>
  );
}
