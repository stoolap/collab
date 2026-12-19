import { useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { object } from "../../engine";
import { classes, number, text, type NodeView, type Renderers } from "../common";
import { pinToEnd, updateScrollPin, useScrollIntent } from "../input/scroll-intent";
import { More, previewLines } from "./code";

type Paint = { fg?: string; bg?: string; bold?: boolean; dim?: boolean; italic?: boolean; underline?: boolean; inverse?: boolean; strike?: boolean; href?: string };
type Cell = { char: string; paint: Paint };
const rgb = ([r, g, b]: number[]) => `rgb(${r} ${g} ${b})`;
function palette(n: number) {
  if (n < 16) return `var(--ansi${n})`;
  if (n >= 232) return rgb(Array(3).fill(8 + (n - 232) * 10));
  const cube = [0, 95, 135, 175, 215, 255];
  n -= 16;
  return rgb([cube[Math.floor(n / 36)], cube[Math.floor(n / 6) % 6], cube[n % 6]]);
}

function sgr(paint: Paint, params: string) {
  const values = params.replaceAll(":", ";").split(";").map(Number);
  const next = { ...paint };
  for (let i = 0; i < values.length; i++) {
    const n = values[i];
    switch (n) {
      case 0: Object.assign(next, { fg: undefined, bg: undefined, bold: false, dim: false, italic: false, underline: false, inverse: false, strike: false }); break;
      case 1: next.bold = true; break;
      case 2: next.dim = true; break;
      case 3: next.italic = true; break;
      case 4: next.underline = true; break;
      case 7: next.inverse = true; break;
      case 9: next.strike = true; break;
      case 22: next.bold = next.dim = false; break;
      case 23: next.italic = false; break;
      case 24: next.underline = false; break;
      case 27: next.inverse = false; break;
      case 29: next.strike = false; break;
      case 39: next.fg = undefined; break;
      case 49: next.bg = undefined; break;
      case 38: case 48: {
        const mode = values[++i];
        const count = mode === 2 ? 3 : mode === 5 ? 1 : 0;
        const color = values.slice(i + 1, i + 1 + count);
        i += count;
        if (count && color.length === count && color.every(v => Number.isInteger(v) && v >= 0 && v <= 255)) {
          next[n === 38 ? "fg" : "bg"] = mode === 2 ? rgb(color) : palette(color[0]);
        }
        break;
      }
      default:
        if (n >= 30 && n <= 37) next.fg = palette(n - 30);
        if (n >= 40 && n <= 47) next.bg = palette(n - 40);
        if (n >= 90 && n <= 97) next.fg = palette(n - 82);
        if (n >= 100 && n <= 107) next.bg = palette(n - 92);
    }
  }
  return next;
}

function decode(source: string) {
  const lines: Cell[][] = [[]];
  let line = lines[0], at = 0;
  let paint: Paint = {};
  // Parse only SGR, line controls, erase-line and OSC 8 metadata. Other escapes do not act on the browser.
  const parts = source.matchAll(/\x1b\[[0-?]*[ -/]*[@-~]|\x1b[\]PX^_][^\x07\x1b]*(?:\x07|\x1b\\|$)|\x1b[ -/]*[0-~]|[\r\n\b\t]|[^\x00-\x1f\x7f]+/g);
  for (const [part] of parts) {
    if (part === "\r") { at = 0; continue; }
    if (part === "\b") { at = Math.max(0, at - 1); continue; }
    if (part === "\n") { lines.push(line = []); at = 0; continue; }
    if (part === "\t") {
      const stop = at + (3 - at % 3);
      while (at < stop) line[at++] = { char: " ", paint };
      continue;
    }
    if (part.startsWith("\x1b")) {
      const params = /^\x1b\[([\d:;]*)m$/.exec(part);
      if (params) paint = sgr(paint, params[1]);
      else if (/^\x1b\[[02]?K$/.test(part)) {
        if (part[2] === "2") line.fill({ char: " ", paint });
        else line.length = Math.min(at, line.length);
      } else if (part.startsWith("\x1b]8;")) {
        const separator = part.indexOf(";", 4);
        if (separator >= 0) paint = { ...paint, href: part.slice(separator + 1).replace(/(?:\x07|\x1b\\)$/, "") || undefined };
      }
      continue;
    }
    for (const char of part) line[at++] = { char, paint };
  }
  return lines;
}

function runs(cells: Cell[]) {
  const parts: { value: string; paint: Paint }[] = [];
  for (const cell of cells) {
    const last = parts.at(-1);
    if (last?.paint === cell.paint) last.value += cell.char;
    else parts.push({ value: cell.char, paint: cell.paint });
  }
  return parts.map(({ value, paint: p }, i) => <span key={i} title={p.href} data-href={p.href} className={p.href ? "cb-link" : undefined}
    style={{ color: p.inverse ? p.bg ?? "var(--page)" : p.fg, backgroundColor: p.inverse ? p.fg ?? "var(--t1)" : p.bg,
      fontWeight: p.bold ? "var(--theme-semibold)" : undefined, opacity: p.dim ? .65 : undefined, fontStyle: p.italic ? "italic" : undefined,
      textDecoration: [p.underline && "underline", p.strike && "line-through"].filter(Boolean).join(" ") || undefined }}>{value}</span>);
}

export function AnsiView({ node: { props: p }, attrs }: NodeView) {
  const source = text(p.text) ?? "";
  const lines = useMemo(() => decode(source), [source]);
  const [expanded, setExpanded] = useState<object>();
  const open = expanded !== undefined && expanded === p.preview;
  const limit = previewLines(p.preview);
  const follow = p.follow === true;
  const scroll = !!attrs.style?.maxHeight;
  const scroller = useRef<HTMLDivElement>(null);
  const pin = useRef({ active: true, top: 0 });
  const userScroll = useScrollIntent(scroller, scroll && follow);
  const cols = Math.floor(number(p.cols) ?? 0);
  const wrapped = useMemo(() => cols < 1 ? lines : lines.flatMap(line => line.length <= cols ? [line]
    : Array.from({ length: Math.ceil(line.length / cols) }, (_, i) => line.slice(i * cols, (i + 1) * cols))), [cols, lines]);
  const more = limit > 0 && wrapped.length > limit;
  const clamped = more && !open;
  const visible = clamped ? (follow ? wrapped.slice(-limit) : wrapped.slice(0, limit)) : wrapped;
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && scroll && follow && pin.current.active) pinToEnd(el, pin.current);
  }, [scroll, follow, wrapped, open]);
  const button = more && <More count={wrapped.length - limit} open={open} tail={follow} kind="ansi"
    toggle={() => setExpanded(open || !object(p.preview) ? undefined : p.preview)} />;
  return <div {...attrs} ref={scroller} className={classes(attrs.className, "cb-output", scroll && "scroll")} onScroll={e => {
    if (scroll && follow) updateScrollPin(e.currentTarget, pin.current, e.nativeEvent, userScroll.current);
    else {
      const { scrollHeight, clientHeight, scrollTop } = e.currentTarget;
      pin.current.active = scrollHeight - clientHeight - scrollTop < 2;
    }
  }}>
    {follow && button}
    <div className={classes("cb-term-clip", clamped && "clamped", clamped && (follow ? "fade-top" : "fade-bottom"))}>
      <div className="tv-mini" style={{ maxWidth: cols >= 1 ? `${cols}ch` : undefined } as CSSProperties}>{visible.map((line, i) => <div key={i} className="tv-row">{runs(line)}</div>)}</div>
    </div>
    {!follow && button}
  </div>;
}

export const ansi = {
  ansi: { View: AnsiView, props: ["text", "cols", "preview", "follow"] },
} satisfies Renderers;
