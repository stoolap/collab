import type { Node } from "../../engine";
import { text } from "../common";
import { chatPart, liveThought } from "../parts";
import { thoughtBlocks, type ThoughtSplit } from "../content/markdown-tokens";

type Lookup = (id: string) => Node | undefined;
const parsed = new WeakMap<Node, { live: boolean; value: ThoughtSplit }>();

export function thoughtSection(node?: Node) {
  return node?.kind === "section" && chatPart(node.props) === "thought";
}

export function thoughtBody(section: Node, lookup: Lookup) {
  return lookup(section.children.find(id => id !== section.props.head) ?? "");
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
