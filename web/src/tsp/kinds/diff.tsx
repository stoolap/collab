import { Fragment, createContext, useContext, useMemo, type CSSProperties, type HTMLAttributes, type ReactNode } from "react";
import { object, type Props } from "../../engine";
import { excerpt } from "./code";
import { classes, number, text, type NodeView, type Renderers } from "../common";
import { highlight, language } from "../content/highlight";

type Hunk = { old: number; next: number; lines: string[]; label?: string };
type Row = { kind: "ctx" | "add" | "del"; mark: string; old: number; next: number; value: string };

export function parse(raw: string, hunks: unknown) {
  if (Array.isArray(hunks)) return { hunks: hunks.flatMap(h => object(h) && Array.isArray(h.lines) ? [{
    old: number(h.oldStart) ?? 1, next: number(h.newStart) ?? 1, lines: h.lines.filter(line => typeof line === "string") as string[],
  }] : []) as Hunk[], path: undefined, from: undefined };
  const result: Hunk[] = [];
  let current: Hunk | undefined;
  let path: string | undefined;
  let from: string | undefined;
  const lines = raw.replace(/\r\n/g, "\n").split("\n");
  if (lines.at(-1) === "") lines.pop();
  for (const line of lines) {
    const start = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@\s*(.*)$/.exec(line);
    if (start) {
      current = { old: +start[1], next: +start[2], label: start[3], lines: [] };
      result.push(current);
    } else if (!current && line.startsWith("rename from ")) {
      from = line.slice(12);
    } else if (!current && line.startsWith("rename to ")) {
      path = line.slice(10);
    } else if (!current && line.startsWith("+++ ")) {
      path = line.slice(4).split("\t", 1)[0];
    } else if (current || /^[+\- ]/.test(line) && !line.startsWith("--- ")) {
      if (!current) result.push(current = { old: 1, next: 1, lines: [] });
      current.lines.push(line);
    }
  }
  return { hunks: result, path, from };
}

const patches = new WeakMap<Props, ReturnType<typeof parse>>();
export function readPatch(props: Props) {
  let patch = patches.get(props);
  if (!patch) {
    patch = parse(text(props.text) ?? "", props.hunks);
    patches.set(props, patch);
  }
  return patch;
}

const moves = new WeakMap<Props, boolean>();
export function recordsMove(props: Props) {
  if (typeof props.text !== "string" || Array.isArray(props.hunks)) return false;
  let moved = moves.get(props);
  if (moved === undefined) {
    moved = props.text.includes("rename from ") && !!readPatch(props).from;
    moves.set(props, moved);
  }
  return moved;
}

function rows(hunk: Hunk): Row[] {
  let { old, next } = hunk;
  return hunk.lines.flatMap(value => {
    if (value[0] === "\\") return [];
    const mark = /^[+\- ]/.test(value) ? value[0] : " ";
    const row: Row = { kind: mark === "+" ? "add" : mark === "-" ? "del" : "ctx", mark, old, next, value: mark === value[0] ? value.slice(1) : value };
    if (row.kind !== "add") old++;
    if (row.kind !== "del") next++;
    return [row];
  });
}

function change(value: string, other: string) {
  if (value === other || value.length > 1000 || other.length > 1000) return;
  const a = value.match(/\w+|\s+|[^\w\s]/gu) ?? [];
  const b = other.match(/\w+|\s+|[^\w\s]/gu) ?? [];
  let head = 0, tail = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head++;
  while (tail < a.length - head && tail < b.length - head && a.at(-1 - tail) === b.at(-1 - tail)) tail++;
  if (head + tail === 0) return;
  return [a.slice(0, head).join(""), a.slice(head, a.length - tail).join(""), a.slice(a.length - tail).join("")];
}

export function DiffCells({ at, mark, children }: { at: string | number; mark: string; children: ReactNode }) {
  return <><span className="cb-dg" aria-hidden="true">{at}</span><span className="cb-dm">{mark}</span><span className="cb-dt">{children}</span></>;
}

export function DiffCounts({ value }: { value: string }) {
  return <>{value.split(/([+−]\d+)/).map((part, i) => i % 2
    ? <span key={i} className={part.startsWith("+") ? "cb-count-add" : "cb-count-del"}>{part}</span> : part)}</>;
}

export function DiffPathHead({ dir, name, counts, attrs }: { dir: string; name: string; counts: string; attrs?: HTMLAttributes<HTMLElement> }) {
  return <div {...attrs} className={classes(attrs?.className, "cb-review-file-head")}>
    {dir && <span>{dir}/</span>}<strong>{name}</strong> <span className="cb-review-counts"><DiffCounts value={counts} /></span>
  </div>;
}

function Line({ row, other, side, lang }: { row?: Row; other?: Row; side?: "old" | "next"; lang: string }) {
  if (!row) return <div className="cb-dl half nil" />;
  const { line, extra } = excerpt(row.value);
  const words = other && row.kind !== "ctx" ? change(row.value, other.value) : undefined;
  return <div className={classes("cb-dl", row.kind, !!side && "half")}>
    <DiffCells at={row[side ?? (row.kind === "del" ? "old" : "next")]} mark={row.mark}>
      {words ? <>{highlight(words[0], lang)}<span className="cb-em">{highlight(words[1], lang)}</span>{highlight(words[2], lang)}</> : highlight(line, lang)}
      {extra > 0 && <span className="cb-elided">… {extra} more characters</span>}
    </DiffCells>
  </div>;
}

function draw(lines: Row[], split: boolean, lang: string) {
  const result = [];
  for (let i = 0; i < lines.length;) {
    if (lines[i].kind === "ctx") {
      const row = lines[i];
      result.push(split ? <div key={i} className="cb-dr"><Line row={row} side="old" lang={lang} /><Line row={row} side="next" lang={lang} /></div>
        : <Line key={i} row={row} lang={lang} />);
      i++;
      continue;
    }
    const from = i;
    while (i < lines.length && lines[i].kind !== "ctx") i++;
    const group = lines.slice(from, i);
    const old = group.filter(row => row.kind === "del"), next = group.filter(row => row.kind === "add");
    if (split) for (let j = 0; j < Math.max(old.length, next.length); j++) {
      result.push(<div key={from + j} className="cb-dr"><Line row={old[j]} other={next[j]} side="old" lang={lang} /><Line row={next[j]} other={old[j]} side="next" lang={lang} /></div>);
    } else {
      let a = 0, b = 0;
      result.push(...group.map((row, j) => <Line key={from + j} row={row} lang={lang} other={row.kind === "del" ? next[a++] : old[b++]} />));
    }
  }
  return result;
}

export const HiddenDiff = createContext(false);

export function DiffView({ node: { props }, attrs }: NodeView) {
  return <Diff props={props} attrs={attrs} hidden={useContext(HiddenDiff)} />;
}

/** A diff from its props alone, for a view that draws a diff it made, not a node. */
export function Diff({ props: p, attrs, hidden }: { props: Props; attrs: HTMLAttributes<HTMLElement>; hidden?: boolean }) {
  const patch = useMemo(() => hidden ? undefined : parse(text(p.text) ?? "", p.hunks), [hidden, p.text, p.hunks]);
  const split = p.mode === "split";
  const lang = patch ? language(text(p.lang), text(p.path) ?? patch.path) : "";
  const width = patch?.hunks.reduce((max, h) => Math.max(max, String(Math.max(h.old, h.next) + h.lines.length - 1).length), 1) ?? 1;
  let end = 0;
  return <div {...attrs} className={classes(attrs.className, "cb-output", split && "split", p.wrap === false && "nowrap")}
    style={{ ...attrs.style, "--cb-gw": `${width + 1}ch` } as CSSProperties}>
    {patch && <div className="cb-diff-body"><div className="cb-diff-lines">{patch.hunks.length ? patch.hunks.map((h, i) => {
      const lines = rows(h);
      const gap = h.next - end;
      end = h.next + lines.filter(row => row.kind !== "del").length;
      const items = draw(lines, split, lang);
      return <Fragment key={i}>{i > 0 && <div className="cb-dsep">⋯{gap > 0 ? ` ${gap} unchanged ${gap === 1 ? "line" : "lines"}` : ""}
        {h.label && <span className="fn">{h.label}</span>}</div>}
        {items.length > 64 ? Array.from({ length: Math.ceil(items.length / 64) }, (_, j) => <div key={j} className="cb-dgrp">{items.slice(j * 64, (j + 1) * 64)}</div>) : items}</Fragment>;
    }) : <div className="cb-diff-empty">No changes</div>}</div></div>}
  </div>;
}

export const diff = {
  diff: { View: DiffView, props: ["text", "hunks", "path", "lang", "mode", "stream", "wrap"] },
} satisfies Renderers;
