import { memo, useState, type CSSProperties } from "react";
import { object } from "../../engine";
import { classes, number, text, type NodeView, type Renderers } from "../common";
import { highlight, language } from "../content/highlight";
import type { SourceColors } from "../content/source-colors";
import { coloredLine } from "../content/source-syntax";
import { Icon } from "./symbols";

const encoder = new TextEncoder();
const tone = (mark: Record<string, unknown> | undefined) => mark && (text(mark.tone) ?? "accent");
export const sourceLines = (source: string) => source.replace(/\r\n/g, "\n").split("\n");
export const previewLines = (value: unknown) => object(value) ? Math.floor(number(value.lines) ?? 0) : 0;

export function excerpt(line: string) {
  if (line.length <= 1024) return { line, extra: 0 };
  const bytes = encoder.encode(line);
  if (bytes.length <= 4096) return { line, extra: 0 };
  let end = 4096;
  while ((bytes[end] & 0xc0) === 0x80) end--;
  const head = new TextDecoder().decode(bytes.subarray(0, end));
  return { line: head, extra: Array.from(line.slice(head.length)).length };
}

const CodeLine = memo(function CodeLine({ value, lang, lineNo, gutter, mark, colors, row = 0 }: {
  value: string; lang: string; lineNo: number; gutter: boolean; mark?: Record<string, unknown>; colors?: SourceColors; row?: number;
}) {
  const { line, extra } = excerpt(value);
  const ranges = Array.isArray(mark?.ranges) ? mark.ranges : [];
  const bytes = ranges.length ? encoder.encode(line) : undefined;
  const decoder = bytes && new TextDecoder();
  let at = 0;
  const body = bytes && decoder ? ranges.map((range, i) => {
    if (!Array.isArray(range)) return null;
    const a = Math.max(at, Math.min(bytes.length, Math.floor(number(range[0]) ?? 0)));
    const b = Math.min(bytes.length, Math.floor(number(range[1]) ?? 0));
    if (b <= a || (bytes[a] & 0xc0) === 0x80 || (bytes[b] & 0xc0) === 0x80) return null;
    const before = decoder.decode(bytes.subarray(at, a));
    const selected = decoder.decode(bytes.subarray(a, b));
    const from = at;
    at = b;
    return <span key={i}>{highlight(before, lang, from)}<span className="cb-em">{highlight(selected, lang, a)}</span></span>;
  }) : undefined;
  return <div className={classes("cb-ln", !!mark && "mk")} data-tone={tone(mark)}>
    {gutter && <span className="cb-gut" aria-hidden="true">{lineNo}</span>}
    <span className="cb-lt">{body}{colors && !bytes ? coloredLine(line, colors, row) : highlight(bytes && decoder ? decoder.decode(bytes.subarray(at)) : line, lang, at)}{extra > 0 && <span className="cb-elided">… {extra} more characters</span>}</span>
  </div>;
});

export function More({ count, open, tail, kind, toggle }: { count: number; open: boolean; tail?: boolean; kind: "ansi" | "code"; toggle(): void }) {
  return <button type="button" className={classes("cb-more", `cb-${kind}-more`, open && "open", tail && "tail")} aria-expanded={open}
    onClick={e => { e.stopPropagation(); toggle(); }}>{open ? "Show less" : `${count} ${tail ? "earlier" : "more"} ${count === 1 ? "line" : "lines"}`}
    <Icon name={open || tail ? "chevron-up" : "chevron-down"} /></button>;
}

export function CodeView({ node: { props: p }, attrs, colors, rowOffset = 0 }: {
  node: Pick<NodeView["node"], "props">; attrs: Pick<NodeView["attrs"], "className" | "style">; colors?: SourceColors; rowOffset?: number;
}) {
  const lines = sourceLines(text(p.text) ?? "");
  const lang = language(text(p.lang), text(p.path));
  const path = text(p.path);
  const dir = path ? path.lastIndexOf("/") + 1 : 0;
  const start = Math.floor(number(p.start) ?? 1);
  const nums = Array.isArray(p.nums) ? p.nums : undefined;
  const valid = nums?.length === lines.length && nums.every((n, i) => Number.isSafeInteger(n) && (i === 0 || n > nums[i - 1]));
  const gutter = p.numbers === true;
  const marks = new Map<number, Record<string, unknown>>();
  if (Array.isArray(p.marks)) for (const m of p.marks) if (object(m) && typeof m.line === "number") marks.set(m.line, m);
  const matches = marks.size > 0 && lines.some((_, i) => tone(marks.get(valid ? nums[i] : start + i)) === "accent");
  const limit = previewLines(p.preview);
  const [expanded, setExpanded] = useState<object>();
  const open = expanded !== undefined && p.preview === expanded;
  const more = limit > 0 && lines.length > limit;
  const count = more && !open ? limit : lines.length;
  return <div {...attrs} className={classes(attrs.className, "cb-output", gutter && "numbers", p.wrap !== false && "wrap", more && !open && "clamped", matches && "matches")}
    style={{ ...attrs.style, "--cb-gw": `${String(valid ? nums.at(-1) : start + lines.length - 1).length + 1}ch` } as CSSProperties}>
    {path && <div className="cb-code-head"><span className="cb-code-file" aria-hidden="true" /><span className="cb-code-path" title={path}><span className="dir">{path.slice(0, dir)}</span><span className="name">{path.slice(dir)}</span></span></div>}
    <div className="cb-code-body"><div className="cb-code-lines">{lines.slice(0, count).map((value, i) => {
      const n = valid ? nums[i] : start + i;
      const prev = valid && i > 0 ? nums[i - 1] : n - 1;
      const mark = marks.get(n);
      const gap = n !== prev + 1 && !(tone(mark) === "accent" && tone(marks.get(prev)) === "accent");
      return <div key={n}>{gap && <div className="cb-ln cb-gap" aria-hidden="true">…</div>}<CodeLine value={value} lang={lang} lineNo={n} gutter={gutter} mark={mark} colors={colors} row={colors ? rowOffset + i : undefined} /></div>;
    })}</div></div>
    {more && <More count={lines.length - limit} kind="code" open={open} toggle={() => setExpanded(open || !object(p.preview) ? undefined : p.preview)} />}
  </div>;
}

export const code = {
  code: { View: CodeView, props: ["text", "lang", "path", "numbers", "start", "nums", "marks", "wrap", "preview"] },
} satisfies Renderers;
