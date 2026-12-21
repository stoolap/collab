import { Fragment, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { object } from "../../engine";
import { classes, number, pick, text, type NodeView, type Renderers } from "../common";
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
  const contents = !hits.length && mapped.includes("key") && /^[\w-]+(?:\+[\w-]+)*$/.test(t) ? <KeyChord keys={t} />
    : dir ? <><span className="dir">{marked(t.slice(0, dir), from, hits)}</span>{marked(t.slice(dir), from + dir, hits)}</> : marked(t, from, hits);
  const cls = classes("cb-run", [...new Set(mapped)].map(token => `cb-t-${token}`).join(" "), fx && `cb-fx-${fx}`);
  const span = <span className={cls} title={run.title ?? (mapped.includes("key") ? t : undefined)} aria-hidden={mapped.includes("icon") || undefined}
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
const size = (value: string) => Array.from(value).length;
const fits = (runs: Run[], max: number) => runs.reduce((sum, run) => sum + size(run.t), 0) <= max;

function fit(runs: Run[], columns: number, mode: "middle" | "start"): Run[] {
  if (fits(runs, columns) || columns === 0) return runs;
  if (mode === "middle") {
    const shortened = runs.slice();
    while (!fits(shortened, columns)) {
      const i = shortened.findIndex(run => has(run, "path") && run.t.replace(/^…\//, "").split("/").length > 1);
      if (i < 0) break;
      shortened[i] = { ...shortened[i], t: `…/${shortened[i].t.replace(/^…\//, "").replace(/^[^/]*\//, "")}` };
    }
    if (fits(shortened, columns)) return shortened;
    runs = shortened;
  }
  const endOnly = mode === "start";
  const left = endOnly ? 0 : Math.ceil((columns - 1) / 2);
  const right = columns - 1 - left;
  const take = (list: Run[], keep: number, fromEnd = false) => {
    const result: Run[] = [];
    for (const run of list) {
      if (!keep) break;
      const chars = Array.from(run.t);
      result.push(chars.length <= keep ? run : { ...run, t: (fromEnd ? chars.slice(-keep) : chars.slice(0, keep)).join("") });
      keep -= Math.min(keep, chars.length);
    }
    return result;
  };
  const prefix = take(runs, left);
  const suffix = take(runs.slice().reverse(), right, true).reverse();
  return [...prefix, { ...(prefix.at(-1) ?? suffix[0]), t: "…" }, ...suffix];
}

function FitText({ runs, mode }: { runs: Run[]; mode: "start" | "middle" }) {
  const ruler = useRef<HTMLSpanElement>(null);
  const [columns, setColumns] = useState(0);
  useLayoutEffect(() => {
    const mark = ruler.current;
    const box = mark?.parentElement;
    if (!mark || !box || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      const ch = mark.getBoundingClientRect().width;
      if (ch) setColumns(Math.floor(box.clientWidth / ch));
    };
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    observer.observe(mark);
    return () => observer.disconnect();
  }, []);
  return <><span className="cb-text-ruler" aria-hidden="true" ref={ruler} />{paintRuns(fit(visible(runs), columns, mode))}</>;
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
  const runs = spans || (single && edge) ? readRuns(spans ?? plain) : undefined;
  const title = attrs.title ?? (single && (runs ? visible(runs).map(run => run.t).join("") : plain) || undefined);
  const style = (clamp > 1 ? { ...attrs.style, "--cb-lines": clamp } : attrs.style) as CSSProperties;
  return <div {...attrs} style={style} className={classes(attrs.className, single && "nowrap", !single && p.wrap === "char" && "char", p.measure === "prose" && "prose", clamp > 1 && "cb-text-clamp")}
    title={title}>
    {runs && single && edge ? <FitText runs={runs} mode={edge} /> : runs ? paintRuns(runs) : plain}
  </div>;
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
