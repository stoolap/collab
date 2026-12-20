import type { ComponentType, CSSProperties, HTMLAttributes, KeyboardEvent, PointerEvent, ReactNode } from "react";
import { object, type Node } from "../engine";
import { partProps, partsFor } from "./parts";

export type EventBody = { ev: string; id?: string; [field: string]: unknown };
export type NodeAttrs = HTMLAttributes<HTMLElement> & { "data-id": string; "data-role"?: string; "data-tone"?: string };

type ClickHandlers = Pick<HTMLAttributes<HTMLElement>, "onPointerDown" | "onClick">;

// Neither a local click nor a TSP press should start or end an ancestor's press.
export function ownClick<T extends ClickHandlers>(handlers: T): T & Required<ClickHandlers> {
  return {
    ...handlers,
    onPointerDown: e => { e.stopPropagation(); handlers.onPointerDown?.(e); },
    onClick: e => { e.stopPropagation(); handlers.onClick?.(e); },
  };
}

export function localButton(onClick: () => void) {
  return {
    ...ownClick({ onClick }),
    // Do not hand focus to the program's IME field after opening a local fold.
    onPointerUp: (event: PointerEvent) => event.stopPropagation(),
    onKeyDown: (event: KeyboardEvent) => {
      if (event.key === "Enter" || event.key === " " || event.key === "Tab") event.stopPropagation();
    },
  };
}

export type WorkFold = { open: boolean; added: number; removed: number; setOpen(id: string, open: boolean): void };

export interface NodeView {
  node: Node;
  attrs: NodeAttrs;
  rail?: boolean;
  work?: WorkFold;
  trail?: boolean;
  thought?: { hidden?: ReadonlySet<number>; links: readonly number[]; leads: readonly boolean[]; pin(index: number, open: boolean): void };
  // Call unconditionally at the top of a renderer. Return a stable value, not a new object.
  // `lookup` reads other nodes, but only a change of node `id` runs `select` again.
  useNodeValue<T>(id: string, select: (node: Node | undefined, lookup: (id: string) => Node | undefined) => T): T;
  child(id: string): ReactNode;
  children: ReactNode[];
  canAct(): boolean;
  emit(event: EventBody): void;
  // Resolve the command at both ends of a press against the current node.
  press(resolve: (node: Node) => string | undefined, activate: (action: string) => void): {
    onPointerDown: NonNullable<HTMLAttributes<HTMLElement>["onPointerDown"]>;
    onPointerCancel: NonNullable<HTMLAttributes<HTMLElement>["onPointerCancel"]>;
    onBlur: NonNullable<HTMLAttributes<HTMLElement>["onBlur"]>;
    onKeyDown: NonNullable<HTMLAttributes<HTMLElement>["onKeyDown"]>;
    onKeyUp: NonNullable<HTMLAttributes<HTMLElement>["onKeyUp"]>;
    onClick: NonNullable<HTMLAttributes<HTMLElement>["onClick"]>;
  };
}

// `ownClick`: the kind sends its own click event, so the common `actions.click` handler stays off.
export interface Renderer { props: readonly string[]; View: ComponentType<NodeView>; ownClick?: boolean }
export type Renderers = Readonly<Record<string, Renderer>>;
/** A role's props, on top of its kind's; with a `View`, the role draws its node instead of the kind. */
export type Roles = Readonly<Record<string, Omit<Renderer, "View"> & { View?: Renderer["View"] }>>;

export const commonProps = ["grow", "shrink", "basis", "min", "max", "hidden", "tone", "role", "title", "aria", "key", "mark", "href", "class", "actions", ...partProps] as const;
const tones = ["neutral", "accent", "info", "success", "warning", "error", "pending", "muted", "user"];
// These rendered Tern kinds use `title` as visible content, not a tooltip.
const visibleTitles = new Set(["empty", "picker", "tool"]);
/** A tone name, or undefined for any other value. */
export const tone = (value: unknown) => pick(value, tones);
export const text = (value: unknown) => typeof value === "string" ? value : undefined;
export const number = (value: unknown) => typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
export const token = (value: unknown) => typeof value === "string" && /^[\w-]+$/.test(value) ? value : undefined;
export const pick = (value: unknown, choices: string[]) => typeof value === "string" && choices.includes(value) ? value : undefined;
export const classes = (...values: (string | false | undefined)[]) => values.filter(Boolean).join(" ");
/** The first element under `root` whose `data-<name>` is `value`. */
export const byData = (root: ParentNode, name: string, value: string) =>
  root.querySelector<HTMLElement>(`[data-${name}="${value.replace(/["\\]/g, "\\$&").replace(/\n/g, "\\a ")}"]`);

export function extent(value: unknown): string | undefined {
  if (number(value) !== undefined) return `${(value as number) * 100}%`;
  const match = text(value)?.match(/^(\d+(?:\.\d+)?)(ch|lines)$/);
  if (match) return `calc(${match[1]} * var(--cb-${match[2] === "ch" ? "cw" : "lh"}))`;
}

export function attrsFor({ id, kind, props: p }: Node, implemented: boolean): NodeAttrs {
  const min = object(p.min) ? p.min : {};
  const max = object(p.max) ? p.max : {};
  const maxHeight = kind !== "scroll" ? extent(max.h) : undefined;
  const style: CSSProperties = {
    flexGrow: number(p.grow), flexShrink: p.basis === "content" ? 0 : number(p.shrink),
    flexBasis: p.basis === "content" ? "auto" : number(p.basis) !== undefined ? extent(p.basis) : undefined,
    minWidth: extent(min.w), minHeight: extent(min.h), maxWidth: extent(max.w), maxHeight,
  };
  return {
    className: classes("cb", implemented ? `cb-${kind}` : "cb-unsupported", text(p.class), p.hidden === true && "cb-hidden", !!maxHeight && "cb-clip"),
    "data-id": id, "data-role": text(p.role), "data-tone": tone(p.tone),
    ...{ "data-mark": text(p.mark), "data-href": text(p.href) },
    ...partsFor(p),
    title: visibleTitles.has(kind) ? undefined : text(p.title), "aria-label": text(p.aria), style,
  };
}

/** The plain text of a string or spans value. */
export const plain = (value: unknown) => Array.isArray(value) ? value.map(span => text(object(span) ? span.t : span) ?? "").join("") : text(value) ?? "";
