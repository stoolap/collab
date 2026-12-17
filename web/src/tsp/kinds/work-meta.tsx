import type { Node } from "../../engine";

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
