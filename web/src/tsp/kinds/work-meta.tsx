import { object, type Node } from "../../engine";
import { text } from "../common";
import { pixelMark } from "./symbols";

export function workActor(value: unknown) {
  return object(value) && text(value.text) ? value : undefined;
}

/** A transcript row has an actor and status but no decision card payload. */
export function waitingForPermission(node: Node | undefined) {
  const p = node?.props;
  return p?.status === "ask" && !!workActor(p.actor) && p.ask === undefined && p.permission === undefined && p.confirm === undefined;
}

export function WorkActor({ actor, lead }: { actor: ReturnType<typeof workActor>; lead: boolean }) {
  const name = text(actor?.text);
  if (!lead || !actor || !name) return null;
  return <>
    {pixelMark(actor, "cb-step-face")}
    <span className="cb-step-name" title={name} aria-hidden="true">{name}</span>
  </>;
}

export function preparingWrite(node: Node) {
  const { name, status, meta } = node.props;
  return name === "write" && status === "running" && node.children.length > 0 && Array.isArray(meta) && meta.includes("Preparing");
}

/** Work metadata uses a signed count, or a line count while Write receives text. */
export function changeCount(value: unknown, preparing: boolean): [number, number] | undefined {
  if (typeof value !== "string") return;
  const signed = /^\s*(?:\+(\d+)(?:\s+[−-](\d+))?|[−-](\d+))\s*$/.exec(value);
  if (signed) return [Number(signed[1] ?? 0), Number(signed[2] ?? signed[3] ?? 0)];
  const lines = preparing && /^(\d+) lines?$/.exec(value);
  if (lines) return [Number(lines[1]), 0];
}

export function ChangeCounts({ added, removed }: { added: number; removed: number }) {
  return <>{added > 0 && <span className="add">+{added}</span>}{added > 0 && removed > 0 && " "}
    {removed > 0 && <span className="del">−{removed}</span>}</>;
}
