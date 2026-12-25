import type { ReactNode } from "react";
import { classes } from "../common";
import { Icon } from "./symbols";

/** What happened, what to do, and a small technical line for a cause with no words of its own. */
export type Problem = { title: string; next: string; detail?: string };

/** How the connection broke a request: before a reply came (fetch rejects with a TypeError) or inside the reply. */
export const brokenReply = (error: unknown) =>
  error instanceof Error && "incomplete" in error ? "incomplete reply" : error instanceof TypeError ? "no reply" : undefined;

/** The problem that a refused request names in its message and `next`. Any other error may hold a program's own
 * words, so it reads as `other`, with one of three technical lines about `work`. */
function problemOf(error: unknown, work: string, other: Problem): Problem {
  if (error instanceof Error && "next" in error && typeof error.next === "string") return { title: error.message, next: error.next };
  return { ...other, detail: `${work} · ${brokenReply(error) ?? "unrecognized reply"}` };
}

export const saveProblem = (error: unknown) =>
  problemOf(error, "file save", { title: "This file was not saved", next: "Check the connection, then save again." });

export const readProblem = (error: unknown, what: "file" | "folder" | "image") =>
  problemOf(error, `${what} read`, { title: `Could not read this ${what}`, next: "Check the connection, then open it again." });

/** A problem in a file window, with the actions that answer it. */
export function FileNotice({ title, next, detail, warning, children }: Problem & { warning?: boolean; children?: ReactNode }) {
  return <div className={classes("cb-file-notice", warning && "warning")} role="alert">
    <Icon name="warning" />
    <div className="cb-file-notice-text"><b>{title}</b><span>{next}</span>{detail && <small>{detail}</small>}</div>
    {children && <span className="cb-file-notice-acts">{children}</span>}
  </div>;
}
