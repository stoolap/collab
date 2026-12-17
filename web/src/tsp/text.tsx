import { Fragment, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { object } from "../engine";
import { classes, number, pick, text, type NodeView } from "./common";
import { linkKind } from "./markdown-tokens";
import { KeyChord } from "./symbols";

type Run = { t: string; s?: string; href?: string; title?: string; fx?: string };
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
    ? <a className={classes("sf-link", className)} data-href={href} href={href} title={href} target={href.startsWith("#") ? undefined : "_blank"}
      rel="noopener noreferrer" onPointerDown={e => e.stopPropagation()} onClick={e => {
        e.stopPropagation();
        if (!href.startsWith("#")) return;
        e.preventDefault();
        const slug = href.slice(1);
        Array.from(e.currentTarget.closest(".sf-md")?.querySelectorAll<HTMLElement>("[id]") ?? [])
          .find(heading => heading.id === slug || heading.id === `h-${slug}`)?.scrollIntoView({ block: "start" });
      }}>{children}</a>
    : <span className={className} data-href={href} title={href}>{children}</span>;
}

function paint(run: Run): ReactNode {
  const { t, s, fx, href } = run;
  if (!s && !fx && !href && !run.title) return t;
  const mapped = tokens(s).flatMap(token => semantic.has(token) ? [token] : Object.hasOwn(aliases, token) ? [aliases[token]] : []);
  const themed = tokens(s).find(token => Object.hasOwn(aliases, token));
  const dir = mapped.includes("path") ? t.lastIndexOf("/") + 1 : 0;
  const contents = mapped.includes("key") && /^[\w-]+(?:\+[\w-]+)*$/.test(t) ? <KeyChord keys={t} />
    : dir ? <><span className="dir">{t.slice(0, dir)}</span>{t.slice(dir)}</> : t;
  const cls = classes([...new Set(mapped)].map(token => `sf-t-${token}`).join(" "), fx && `sf-fx-${fx}`);
  const span = <span className={cls || undefined} title={run.title ?? (mapped.includes("key") ? t : undefined)} aria-hidden={mapped.includes("icon") || undefined}
    style={themed ? { color: `var(--omp-${themed}, var(--sf-ink, currentColor))` } : undefined}>{contents}</span>;
  return href ? <ProseLink href={href}>{span}</ProseLink> : span;
}

const paintRuns = (runs: Run[]) => runs.map((run, i) => <Fragment key={i}>{paint(run)}</Fragment>);
/** Spans (a string or a span list) with their style tokens and `fx`, as `text` draws them. */
export const styled = (value: unknown): ReactNode => paintRuns(readRuns(value));

// The color a span token draws text in; the same defaults as the `.sf-t-*` rules in text.css.
const inks: Readonly<Record<string, string>> = {
  muted: "var(--sf-c-muted, color-mix(in srgb, var(--t1) 68%, var(--page)))",
  dim: "var(--sf-c-dim, color-mix(in srgb, var(--t1) 53%, var(--page)))",
  accent: "var(--sf-c-accent)", link: "var(--sf-c-link, var(--sf-c-accent))", path: "var(--sf-c-path, var(--sf-c-accent))",
  success: "var(--sf-c-success, light-dark(#236349, #89d2a8))", warning: "var(--sf-c-warning, light-dark(#775114, #edc277))",
  error: "var(--sf-c-error, light-dark(#a13049, #ffa1ad))", info: "var(--sf-c-info, light-dark(#245b85, #8bc6f2))",
};
Object.assign(inks, { ins: inks.success, pending: inks.warning, del: inks.error, num: inks.info });
/** The color of a span token (its first word, an omp theme token maps to its own), or undefined for one that names no color. */
export function ink(value: unknown): string | undefined {
  const first = tokens(text(value))[0];
  const name = first && Object.hasOwn(aliases, first) ? aliases[first] : first;
  return name && Object.hasOwn(inks, name) ? inks[name] : undefined;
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
  return <><span className="sf-text-ruler" aria-hidden="true" ref={ruler} />{paintRuns(fit(visible(runs), columns, mode))}</>;
}

export function TextView({ node: { props: p }, attrs }: NodeView) {
  const clamp = Math.floor(number(p.lines) ?? 0);
  const cut = pick(p.truncate, ["end", "start", "middle"]);
  const single = p.wrap === "none" || clamp === 1 || (p.wrap == null && p.lines == null && !!cut);
  const spans = Array.isArray(p.spans) ? p.spans : undefined;
  const plain = spans ? undefined : text(p.text);
  const edge = cut === "start" || cut === "middle" ? cut : undefined;
  const runs = spans || (single && edge) ? readRuns(spans ?? plain) : undefined;
  const title = attrs.title ?? (single && (runs ? visible(runs).map(run => run.t).join("") : plain) || undefined);
  const style = (clamp > 1 ? { ...attrs.style, "--sf-lines": clamp } : attrs.style) as CSSProperties;
  return <div {...attrs} style={style} className={classes(attrs.className, single && "nowrap", !single && p.wrap === "char" && "char", p.measure === "prose" && "prose", clamp > 1 && "sf-text-clamp")}
    title={title}>
    {runs && single && edge ? <FitText runs={runs} mode={edge} /> : runs ? paintRuns(runs) : plain}
  </div>;
}
