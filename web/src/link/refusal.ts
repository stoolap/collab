/** A refusal in Collab's own words: the message says what happened, `next` what to do. */
export class Refusal extends Error {
  constructor(message: string, readonly next: string) { super(message); }
}

/** A reply that started and did not come whole. */
export class IncompleteReply extends Error {
  readonly incomplete = true;
}
export const whole = <T>(body: Promise<T>) => body.catch(() => { throw new IncompleteReply("Incomplete reply."); });

const elsewhere = "Open it in another program.";
export const readRefusals: Record<string, readonly [string, string]> = {
  path: ["This project path is not valid", "Check the path, then open it again."],
  outside: ["This path points outside the project", "Open a file inside the project folder."],
  unavailable: ["Not found or not readable", "Check that it exists and that you may read it, then open it again."],
  binary: ["This file is not UTF-8 text", elsewhere],
  type: ["This file is not a supported image", elsewhere],
  size: ["This file is too large to preview", elsewhere],
  forbidden: ["This tab no longer has access to project files", "Reload the page."],
};

export const object = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value);

/** The JSON object of a reply. A body that the connection cut off throws; one that is not JSON reads as no detail. */
export async function replyDetail(result: Response) {
  const body = await whole(result.text());
  let detail: unknown;
  try { detail = JSON.parse(body); } catch { detail = undefined; }
  return object(detail) ? detail : {};
}

/** The reply to a read, or the refusal that its code names. */
export async function readReply(result: Response) {
  if (result.ok) return result;
  const code = (await replyDetail(result)).error;
  if (typeof code === "string" && Object.hasOwn(readRefusals, code)) throw new Refusal(...readRefusals[code]);
  throw new Error("Could not read this path.");
}
