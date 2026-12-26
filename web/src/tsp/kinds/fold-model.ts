import type { Node } from "../../engine";
import { number, text } from "../common";
import { chatPart, liveThought } from "../parts";
import { recordsMove } from "./diff";
import { readThought, thoughtBodyId, thoughtLive } from "./thought-model";
import { toolIcon } from "./symbols";
import { changeCount, preparingWrite, workActor } from "./work-meta";

type Lookup = (id: string) => Node | undefined;
export type Step = {
  id: string;
  members: string[];
  actor?: string;
  label: string;
  detail?: string;
  command?: boolean;
  icon?: string;
  access?: string;
  at?: number;
  took: number;
  added: number;
  removed: number;
  moved?: number;
  status?: string;
  thought?: { section: string; index: number; live: boolean; segmented: boolean };
};

/** `working`: a step runs or the reply below streams. `openTail`: the last step shows open. `last`: a working member can still add to the run. */
export type Run = { steps: Step[]; working: boolean; openTail: boolean; last: boolean; took: number; added: number; removed: number; before: string };
export type FoldLayout = { runs: Run[]; chains: string[][] };

export function isTool(node: Node) {
  return node.kind === "tool" || node.kind === "card" && text(node.props.role)?.startsWith("collab.view.tool.") === true && node.props.role !== "collab.view.tool.spotlight";
}

const isReply = (node: Node) => (node.kind === "col" || node.kind === "message") && chatPart(node.props) === "reply";
export const mayFoldChildren = (node: Node) => isTool(node) || isReply(node);

function countDiff(node: Node, lookup: Lookup, count: { added: number; removed: number; moved: number }, done = false) {
  if (node.kind === "diff") {
    if (done && recordsMove(node.props)) count.moved++;
    return;
  }
  if (isTool(node)) {
    done = node.props.status === "done";
    const meta = Array.isArray(node.props.meta) ? node.props.meta : [node.props.meta];
    const preparing = preparingWrite(node);
    for (const value of meta) {
      const lines = changeCount(value, preparing);
      if (lines) { count.added += lines[0]; count.removed += lines[1]; }
    }
  }
  for (const id of node.children) {
    const child = lookup(id);
    if (child) countDiff(child, lookup, count, done);
  }
}

export function seconds(ms: number) {
  return `${Number((ms / 1000).toFixed(1))}s`;
}

function toolStep(node: Node, lookup: Lookup): Step {
  const p = node.props;
  const counts = { added: 0, removed: 0, moved: 0 };
  countDiff(node, lookup, counts);
  const name = text(p.name);
  const target = text(p.command) ?? text(p.target);
  const intent = text(p.intent);
  return { id: node.id, members: [node.id], label: intent ?? text(p.title) ?? name ?? "Tool", detail: intent ? undefined : target,
    actor: text(workActor(p.actor)?.text),
    command: p.targetKind === "command" || typeof p.command === "string",
    icon: p.chatPart === "notice" ? "note" : toolIcon(name), access: text(p.access),
    at: number(p.at), took: number(p.took) ?? 0, ...counts, status: text(p.status) };
}

const thoughtTime = (nodes: Node[]) => nodes.reduce((sum, item) => sum + (number(item.props.took) ?? 0), 0);

function childrenOf(node: Node, lookup: Lookup) {
  return node.children.flatMap(id => {
    const child = lookup(id);
    return child && child.props.hidden !== true ? [child] : [];
  });
}

function streaming(node: Node, lookup: Lookup): boolean {
  return liveThought(node.props) || node.props.stream === true || node.children.some(id => {
    const child = lookup(id);
    return child && streaming(child, lookup);
  });
}

/** The review controls and the activity row come after the transcript. */
export const isFooter = (node: Node) => node.id === "main.reviews" || node.props.role === "collab.view.stream.activity";
const countsAsRow = (node: Node | undefined): node is Node => !!node && node.props.hidden !== true && node.kind !== "toast";

function lastRow(ids: readonly string[], lookup: Lookup, footers: boolean) {
  for (let i = ids.length - 1; i >= 0; i--) {
    const node = lookup(ids[i]);
    if (countsAsRow(node) && (footers || !isFooter(node))) return ids[i];
  }
}

/** Derive presentation only. Members always keep their original parent and order. */
export function foldLayout(ids: readonly string[], lookup: Lookup, foldWork: boolean, foldThinking: boolean): FoldLayout {
  const runs: Run[] = [], chains: string[][] = [];
  let steps: Step[] = [], chain: string[] = [];
  let active = false;
  // A footer row closes the last step's look. It does not end a reply that streams above it.
  const lastChat = foldWork ? lastRow(ids, lookup, false) : undefined;
  const footed = foldWork && lastChat !== lastRow(ids, lookup, true);
  const flushChain = () => { if (chain.length) chains.push(chain); chain = []; };
  const end = (replying: boolean, next?: Node, thoughts: Node[] = []) => {
    const last = steps.at(-1);
    const before = steps[0]?.id ?? (thoughts.length ? next?.id : undefined);
    if (!before) return;
    const firstAt = steps[0]?.at, endAt = last?.at === undefined ? undefined : last.at + last.took;
    const nextAt = number(next?.props.at);
    const stopAt = nextAt === undefined ? endAt : endAt === undefined ? nextAt : Math.max(nextAt, endAt);
    const took = (firstAt !== undefined && stopAt !== undefined && stopAt >= firstAt
      ? stopAt - firstAt : steps.reduce((sum, step) => sum + step.took, 0)) + thoughtTime(thoughts);
    const goesOn = (replying || !next) && last?.status !== "cancelled" && !(next && last?.status === "error");
    runs.push({ steps, before, working: active || replying && goesOn, openTail: goesOn && !footed, took,
      last: (!next || isFooter(next)) && last?.status !== "cancelled",
      added: steps.reduce((total, step) => total + step.added, 0), removed: steps.reduce((total, step) => total + step.removed, 0) });
    steps = [];
    active = false;
  };
  for (const id of ids) {
    const node = lookup(id);
    if (!countsAsRow(node)) continue;
    const part = chatPart(node.props);
    const reply = isReply(node);
    const kids = reply ? childrenOf(node, lookup) : [];
    const leading = kids.findIndex(child => chatPart(child.props) !== "thought");
    const thoughts = leading < 0 ? kids : kids.slice(0, leading);
    if (foldThinking) {
      if (!reply) flushChain();
      else for (const child of kids) {
        if (child.kind === "section" && chatPart(child.props) === "thought" && !streaming(child, lookup)) chain.push(child.id);
        else flushChain();
      }
    }
    if (!foldWork) continue;
    if (isTool(node)) {
      const step = toolStep(node, lookup);
      active ||= step.status === "pending" || step.status === "running";
      steps.push(step);
    } else if (part === "notice" || part === "note" || reply && !kids.length) {
      steps.at(-1)?.members.push(id);
    } else if (reply && thoughts.length && leading < 0) {
      for (const section of thoughts) {
        const body = lookup(thoughtBodyId(section) ?? "");
        const segmented = body?.kind === "md";
        const live = segmented ? thoughtLive(section, body) : streaming(section, lookup);
        const count = segmented ? readThought(body, live).steps.length : 1;
        active ||= live && count > 0;
        for (let index = 0; index < count; index++) steps.push({
          id, members: [], actor: text(workActor(section.props.actor)?.text), label: "Thought", icon: "brain", at: number(node.props.at),
          took: index === count - 1 ? number(section.props.took) ?? 0 : 0, added: 0, removed: 0,
          thought: { section: section.id, index, live: live && index === count - 1, segmented },
        });
      }
    } else {
      const interrupted = reply && node.props.interrupted === true;
      if (interrupted) { steps = []; active = false; }
      else end(reply && id === lastChat && streaming(node, lookup), node, thoughts);
    }
  }
  end(false);
  flushChain();
  return { runs, chains };
}
