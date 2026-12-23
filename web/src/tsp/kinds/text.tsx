import { Fragment, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { object } from "../../engine";
import { classes, number, pick, text, type NodeAttrs, type NodeView, type Renderers } from "../common";
import { linkKind } from "../content/markdown-tokens";
import { revealElement } from "../effects";
import { DiffPathHead } from "./diff";
import { FileLink } from "./file-link";
import { KeyChord } from "./symbols";

type Run = { t: string; s?: string; href?: string; title?: string; fx?: string };
type Hits = readonly (readonly [number, number])[];
const noHits: Hits = [];
const semantic = new Set("muted dim strong em accent success warning error info pending title code mono path key link num ins del mark typo icon hide".split(" "));
const aliases: Record<string, string> = {
  borderAccent: "accent", customMessageLabel: "accent", mdListBullet: "accent", statusLineModel: "accent", syntaxFunction: "accent", thinkingMedium: "accent",
  borderMuted: "dim", statusLineSep: "dim", thinkingOff: "dim", border: "muted", mdCodeBlockBorder: "muted", mdHr: "muted",
  mdLinkUrl: "muted", mdQuote: "muted", mdQuoteBorder: "muted", statusLineOutput: "muted", statusLineSpend: "muted", statusLineUntracked: "muted",
  syntaxComment: "muted", syntaxOperator: "muted", syntaxPunctuation: "muted", thinkingText: "muted", thinkingMinimal: "muted", toolDiffContext: "muted",
  thinkingXhigh: "error", thinkingMax: "error", toolDiffRemoved: "error", statusLineCost: "success", statusLineGitClean: "success", statusLineStaged: "success", syntaxString: "success",
  bashMode: "warning", statusLineDirty: "warning", statusLineGitDirty: "warning", thinkingHigh: "warning", pythonMode: "info", statusLineContext: "info",
  statusLineSubagents: "info", syntaxKeyword: "info", syntaxType: "info", thinkingLow: "info", mdCode: "code", mdCodeBlock: "code",
  mdHeading: "strong", toolTitle: "strong", mdLink: "link", statusLinePath: "path", syntaxNumber: "num", toolDiffAdded: "ins",
};
const tokens = (s?: string) => s?.split(/\s+/).filter(Boolean) ?? [];
const has = (run: Run, name: string) => tokens(run.s).some(part => part === name || Object.hasOwn(aliases, part) && aliases[part] === name);

function readRuns(value: unknown): Run[] {
  if (!Array.isArray(value)) return typeof value === "string" && value ? [{ t: value }] : [];
  return value.flatMap(run => {
    if (typeof run === "string") return run ? [{ t: run }] : [];
    if (!object(run) || typeof run.t !== "string" || !run.t) return [];
    return [{ t: run.t, s: text(run.s), href: text(run.href), title: text(run.title), fx: pick(run.fx, ["pulse", "shimmer"]) }];
  });
}

export function ProseLink({ href, children, className }: { href: string; children: ReactNode; className?: string }) {
  return linkKind(href) === "web" || href.startsWith("#")
    ? <a className={classes("cb-link", "cb-prose-link", className)} data-href={href} href={href} title={href} target={href.startsWith("#") ? undefined : "_blank"}
      rel="noopener noreferrer" onPointerDown={e => e.stopPropagation()} onClick={e => {
        e.stopPropagation();
        if (!href.startsWith("#")) return;
        e.preventDefault();
        let slug = href.slice(1);
        try { slug = decodeURIComponent(slug); } catch { /* Keep an unescaped percent sign. */ }
        const headings = Array.from(e.currentTarget.closest(".cb-md")?.querySelectorAll<HTMLElement>("[id]") ?? []);
        const heading = headings.find(heading => heading.id === slug || heading.id === `h-${slug}`) ??
          headings.find(heading => heading.id === `html-h-${slug}`);
        if (heading) revealElement(heading, "start");
      }}>{children}</a>
    : <FileLink href value={href} className={className}>{children}</FileLink>;
}

function paint(run: Run, from: number, hits: Hits): ReactNode {
  const { t, s, fx, href } = run;
  if (!s && !fx && !href && !run.title) return hits.length ? marked(t, from, hits) : t;
  const names = tokens(s);
  const mapped = names.flatMap(token => semantic.has(token) ? [token] : Object.hasOwn(aliases, token) ? [aliases[token]] : []);
  const themed = names.find(token => Object.hasOwn(aliases, token));
  const dir = mapped.includes("path") ? t.lastIndexOf("/") + 1 : 0;
  const key = mapped.includes("key");
  const chord = !hits.length && key && /^[\w-]+(?:\+[\w-]+)*$/.test(t);
  const contents = chord ? <KeyChord keys={t} tip={run.title} />
    : dir ? <><span className="dir">{marked(t.slice(0, dir), from, hits)}</span>{marked(t.slice(dir), from + dir, hits)}</> : marked(t, from, hits);
  const cls = classes("cb-run", [...new Set(mapped)].map(token => `cb-t-${token}`).join(" "), fx && `cb-fx-${fx}`);
  const tip = !chord && !href && !mapped.includes("path") ? run.title ?? (key ? t : undefined) : undefined;
  const span = <span className={cls} title={tip ? "" : !chord ? run.title : undefined} data-tip={tip} aria-description={tip} aria-hidden={mapped.includes("icon") || undefined}
    style={themed ? { color: `var(--omp-${themed}, var(--cb-ink, currentColor))` } : undefined}>{contents}</span>;
  return href ? <ProseLink href={href}>{span}</ProseLink> : span;
}

const inkNames = new Set(["muted", "dim", "accent", "link", "path", "success", "warning", "error", "info", "ins", "pending", "del", "num"]);
/** Resolve the first token against the span palette. No ink lets the caller use its default. */
export function ink(value: unknown): string | undefined {
  const first = tokens(text(value))[0];
  const name = first && Object.hasOwn(aliases, first) ? aliases[first] : first;
  return name && inkNames.has(name) ? `var(--cb-ink-${name})` : undefined;
}

function paintRuns(runs: Run[], hits: Hits = noHits) {
  let from = 0;
  return runs.map((run, i) => {
    const contents = paint(run, from, hits);
    from += run.t.length;
    return <Fragment key={i}>{contents}</Fragment>;
  });
}

export function spans(value: unknown, hits: Hits = noHits): ReactNode {
  return Array.isArray(value) ? paintRuns(readRuns(value), hits) : hits.length ? marked(text(value) ?? "", 0, hits) : text(value);
}

const visible = (runs: Run[]) => runs.filter(run => !has(run, "hide"));
export const visibleText = (value: unknown) => typeof value === "string" ? value : visible(readRuns(value)).map(run => run.t).join("");
const join = (runs: Run[]) => runs.map(run => run.t).join("");
let canvas: CanvasRenderingContext2D | null | undefined;

function fit(runs: Run[], fits: (runs: Run[]) => boolean, mode: "middle" | "start"): Run[] {
  if (fits(runs)) return runs;
  if (mode === "middle") {
    const shortened = runs.slice();
    for (;;) {
      const i = shortened.findIndex(run => (has(run, "path") || shortened.length === 1 && !run.s) && /[/\\]/.test(run.t.replace(/^…[/\\]/, "")));
      if (i < 0) break;
      const t = shortened[i].t.replace(/^…[/\\]/, "").replace(/^[^/\\]*([/\\])/, "…$1");
      shortened[i] = { ...shortened[i], t };
      if (fits(shortened)) return shortened;
    }
    runs = shortened;
  }
  const chars = runs.map(run => Array.from(run.t));
  const take = (keep: number, fromEnd = false) => {
    const result: Run[] = [];
    for (let n = 0; keep && n < runs.length; n++) {
      const i = fromEnd ? runs.length - 1 - n : n;
      const part = chars[i];
      result.push(part.length <= keep ? runs[i] : { ...runs[i], t: (fromEnd ? part.slice(-keep) : part.slice(0, keep)).join("") });
      keep -= Math.min(keep, part.length);
    }
    return fromEnd ? result.reverse() : result;
  };
  let low = 0;
  let high = chars.reduce((sum, part) => sum + part.length, 0) - 1;
  let best: Run[] = [];
  while (low <= high) {
    const keep = (low + high) >>> 1;
    const left = mode === "start" ? 0 : Math.ceil(keep / 2);
    const prefix = take(left);
    const suffix = take(keep - left, true);
    const next = [...prefix, { ...(prefix.at(-1) ?? suffix[0] ?? runs[0]), t: "…" }, ...suffix];
    if (fits(next)) { best = next; low = keep + 1; }
    else high = keep - 1;
  }
  return best;
}

function sameRuns(left: Run[], right: Run[]) {
  return left === right || left.length === right.length && left.every(({ t, s, href, title, fx }, i) => {
    const other = right[i];
    return t === other.t && s === other.s && href === other.href && title === other.title && fx === other.fx;
  });
}

function FitText({ value, mode, attrs }: { value: unknown; mode: "start" | "middle"; attrs: NodeAttrs }) {
  const runs = useMemo(() => visible(readRuns(value)), [value]);
  const full = join(runs);
  const label = useRef<HTMLSpanElement>(null);
  const [display, setDisplay] = useState<{ source: Run[]; mode: typeof mode; runs: Run[] }>();
  useLayoutEffect(() => {
    const box = label.current?.parentElement;
    if (!box || typeof ResizeObserver === "undefined") return;
    canvas ??= box.ownerDocument.createElement("canvas").getContext("2d");
    const context = canvas;
    if (!context) { setDisplay({ source: runs, mode, runs }); return; }
    let lastWidth: number | undefined;
    const measure = (width: number) => {
      if (width === lastWidth) return;
      lastWidth = width;
      const style = getComputedStyle(box);
      const spacing = Number.parseFloat(style.letterSpacing) || 0;
      context.font = `${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
      const nativeSpacing = "letterSpacing" in context;
      if (nativeSpacing) context.letterSpacing = `${spacing}px`;
      const result = fit(runs, candidate => {
        const value = join(candidate);
        return context.measureText(value).width + (nativeSpacing || !spacing ? 0 : Array.from(value).length * spacing) <= width + 0.01;
      }, mode);
      setDisplay({ source: runs, mode, runs: result });
    };
    const observer = new ResizeObserver(([entry]) => measure(entry.contentRect.width));
    observer.observe(box);
    return () => observer.disconnect();
  }, [runs, mode]);
  const shown = display?.mode === mode && sameRuns(display.source, runs) ? display.runs : typeof ResizeObserver === "undefined" ? runs : undefined;
  const tip = attrs.title !== full ? attrs.title : undefined;
  return <div {...attrs} title={tip ? "" : full || undefined} data-tip={tip} aria-description={tip} data-fit={full}>
    <span className="cb-text-fit" ref={label}>{shown && paintRuns(shown)}</span>
  </div>;
}

export function TextView({ node: { props: p }, attrs }: NodeView) {
  if (p.role === "collab.view.review.path") {
    // The Branch preview's two runs carry the path and its change counts.
    const [path = "", counts = ""] = readRuns(p.spans).map(run => run.t);
    const slash = path.lastIndexOf("/");
    return <DiffPathHead dir={path.slice(0, slash < 0 ? 0 : slash)} name={path.slice(slash + 1)} counts={counts.trimStart()} attrs={attrs} />;
  }
  const clamp = Math.floor(number(p.lines) ?? 0);
  const cut = pick(p.truncate, ["end", "start", "middle"]);
  const single = p.wrap === "none" || clamp === 1 || (p.wrap == null && p.lines == null && !!cut);
  const spans = Array.isArray(p.spans) ? p.spans : undefined;
  const plain = spans ? undefined : text(p.text);
  const edge = cut === "start" || cut === "middle" ? cut : undefined;
  const style = (clamp > 1 ? { ...attrs.style, "--cb-lines": clamp } : attrs.style) as CSSProperties;
  const className = classes(attrs.className, single && "nowrap", !single && p.wrap === "char" && "char", p.measure === "prose" && "prose", clamp > 1 && "cb-text-clamp");
  if (single && edge) return <FitText value={spans ?? plain} mode={edge} attrs={{ ...attrs, className, style }} />;
  const runs = spans && readRuns(spans);
  const full = single && (runs ? join(visible(runs)) : plain) || undefined;
  const tip = attrs.title !== full ? attrs.title : undefined;
  return <div {...attrs} style={style} className={className} title={tip ? "" : full} data-tip={tip} aria-description={tip}>{runs ? paintRuns(runs) : plain}</div>;
}
// `hits` are sorted, disjoint UTF-16 ranges over the whole value; `from` is where `t` starts in it.
function marked(t: string, from: number, hits: Hits): ReactNode {
  if (!hits.length) return t;
  const parts: ReactNode[] = [];
  let at = 0;
  for (const [start, end] of hits) {
    const a = Math.max(start - from, at), b = Math.min(end - from, t.length);
    if (b <= a) continue;
    if (a > at) parts.push(t.slice(at, a));
    parts.push(<mark key={a} className="cb-mark">{t.slice(a, b)}</mark>);
    at = b;
  }
  if (!parts.length) return t;
  if (at < t.length) parts.push(t.slice(at));
  return parts;
}

export const prose = {
  text: { View: TextView, props: ["text", "spans", "wrap", "truncate", "lines", "measure"] },
} satisfies Renderers;
