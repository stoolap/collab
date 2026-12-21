import { createContext, memo, type CSSProperties, type ReactNode } from "react";
import { object } from "../../engine";
import { text } from "../common";
import { MarkdownInline } from "./markdown";
import { Icon, pixelMark } from "./symbols";

export const TaskReviewLayout = createContext(false);

export function ReviewCapsule({ state, reviewer, plan }: { state?: string; reviewer?: string; plan?: boolean }) {
  const label = state === "yours" ? (plan ? "Needs your approval" : "Needs your review")
    : state === "review" ? (reviewer ? `In review · ${reviewer}` : "In review")
      : state === "approved" ? "Approved" : state === "merged" ? "Merged" : state === "back" ? "Sent back"
        : state === "cancelled" ? "Cancelled" : state === "replaced" ? "Replaced" : undefined;
  return label && <span className="cb-review-state" data-state={state}>{label}</span>;
}

export function ReviewHead({ actor, title, state, reviewer, plan, details, close }: {
  actor: unknown; title: string; state?: string; reviewer?: string; plan?: boolean; details?: ReactNode; close: ReactNode;
}) {
  const mark = object(actor) ? actor : undefined;
  return <>
    {mark && <>{pixelMark(mark, "cb-review-face")}<strong className="cb-review-author">{text(mark.text)}</strong></>}
    <span className="cb-review-title">{title}</span>
    {details}
    <div className="cb-review-head-end"><ReviewCapsule state={state} reviewer={reviewer} plan={plan} />{close}</div>
  </>;
}

export const PlanLine = memo(function PlanLine({ source }: { source: string }) {
  const raw = source.trimStart();
  if (raw.startsWith("```")) {
    const lines = raw.split("\n").slice(1);
    if (lines.at(-1)?.trimStart().startsWith("```")) lines.pop();
    return <pre className="cb-review-code">{lines.join("\n")}</pre>;
  }
  const heading = /^(#{1,6})\s+(.+)$/.exec(raw);
  if (heading) return <div className="cb-review-heading" role="heading" aria-level={heading[1].length}><MarkdownInline source={heading[2]} /></div>;
  const list = /^(\d+[.)]|[-+*])\s+(.+)$/.exec(raw);
  if (list) {
    const indent = Math.min(4, Math.floor((source.length - raw.length) / 2));
    return <div className="cb-review-bullet" style={{ "--indent": indent } as CSSProperties}>
      <span>{/^\d/.test(list[1]) ? list[1] : "•"}</span><span><MarkdownInline source={list[2]} /></span>
    </div>;
  }
  const quote = /^>\s?(.*)$/.exec(raw);
  if (quote) return <blockquote><MarkdownInline source={quote[1]} /></blockquote>;
  if (/^(?:-{3,}|\*{3,}|_{3,})\s*$/.test(raw)) return <hr />;
  if (/^\|.*\|\s*$/.test(raw)) {
    // A table's source rows remain separate note targets, including its divider.
    const cells = raw.trim().slice(1, -1).split(/(?<!\\)\|/).map(cell => cell.trim());
    if (cells.every(cell => /^:?-{3,}:?$/.test(cell))) return <hr className="cb-review-table-divider" />;
    return <div className="cb-review-table" style={{ "--cells": cells.length } as CSSProperties}>
      {cells.map((cell, i) => <span key={i}><MarkdownInline source={cell} /></span>)}
    </div>;
  }
  return <MarkdownInline source={raw} />;
});

export function ReviewTarget({ target }: { target: string }) {
  return <span className="cb-review-target" data-target={target}><Icon name="pen" />{target}</span>;
}
