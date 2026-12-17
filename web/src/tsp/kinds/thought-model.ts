import type { Node } from "../../engine";
import { text } from "../common";
import { chatPart, liveThought } from "../parts";
import { thoughtBlocks, type ThoughtSplit } from "../content/markdown-tokens";

const parsed = new WeakMap<Node, { live: boolean; value: ThoughtSplit }>();

export const thoughtBefore = 1;
export const thoughtAfter = 2;

export function thoughtSection(node?: Node) {
  return node?.kind === "section" && chatPart(node.props) === "thought";
}

/** Do not replace a section that has a separate head node or multiple body children. */
export function thoughtBodyId({ children, props: { head } }: Node) {
  if (children.length === 1 && children[0] !== head) return children[0];
}

export const thoughtLive = (section: Node, body?: Node) => liveThought(section.props) || body?.props.stream === true;

/** The fold and the renderer share the parse for the same Markdown node revision. */
export function readThought(body: Node, live: boolean, previous?: ThoughtSplit) {
  const cached = parsed.get(body);
  if (cached?.live === live) return cached.value;
  const value = thoughtBlocks(text(body.props.text) ?? "", live, cached?.value ?? previous);
  parsed.set(body, { live, value });
  return value;
}
