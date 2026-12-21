import { useId, type CSSProperties, type ReactNode } from "react";
import { object } from "../../engine";
import { classes, pick, plain, text, tone, type NodeView, type Renderers } from "../common";
import { ChartTooltip, tipMark, type TipRow } from "./chart-tooltip";
import { clamp01 } from "./motion";
import { ink, spans } from "./text";

const finite = (value: unknown) => typeof value === "number" && Number.isFinite(value) ? value : undefined;
const records = (value: unknown) => Array.isArray(value) ? value.filter(object) : [];
const vars = (values: Record<string, string | number | undefined>) => values as CSSProperties;
// Series after the first take --chart-2 … --chart-10, then start over.
const palette = (i: number) => i % 10 === 0 ? "var(--chart-c)" : `var(--chart-${(i % 10) + 1})`;

/** Up to three significant digits, thousands as k, millions M, billions B, with a true minus sign. */
export function short(value: number) {
  const size = Math.abs(value);
  const [scaled, suffix] = size >= 1e9 ? [value / 1e9, "B"] : size >= 1e6 ? [value / 1e6, "M"] : size >= 1e3 ? [value / 1e3, "k"] : [value, ""];
  const digits = Number(scaled.toPrecision(3));
  return `${digits < 0 ? "−" : ""}${Math.abs(digits)}${suffix}`;
}
/** A value with its unit: a currency leads, %, × and ° attach, others follow a space. */
export function withUnit(value: number, unit?: string) {
  const number = short(value);
  if (!unit) return number;
  if (/^[$€£¥]$/.test(unit)) return number.startsWith("−") ? `−${unit}${number.slice(1)}` : `${unit}${number}`;
  return /^[%×°]$/.test(unit) ? `${number}${unit}` : `${number} ${unit}`;
}
// Rounded out to 1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6 or 8 times a power of ten.
function niceAbove(value: number) {
  if (value <= 0) return 0;
  const power = 10 ** Math.floor(Math.log10(value));
  return ([1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10].find(step => step * power >= value * (1 + 1e-9)) ?? 10) * power;
}

type Mark = { value: number; tone?: string; title?: string };
const readMarks = (value: unknown): Mark[] => records(value).flatMap(mark => {
  const at = finite(mark.value);
  return at === undefined ? [] : [{ value: at, tone: tone(mark.tone), title: text(mark.title) }];
});
const markLines = (marks: Mark[], place: (value: number) => number, unit?: string) =>
  marks.map((mark, i) => <span key={`m${i}`} className="mk" data-tone={mark.tone} {...tipMark(mark.title ?? withUnit(mark.value, unit))}
    style={vars({ "--v": clamp01(place(mark.value)) })} />);

function Heatmap({ p }: { p: Record<string, unknown> }) {
  const cells = Array.isArray(p.cells) ? p.cells.map(row => Array.isArray(row) ? row : []) : [];
  const tips = Array.isArray(p.tips) ? p.tips.map(row => Array.isArray(row) ? row : []) : [];
  const rows = Array.isArray(p.rows) ? p.rows.map(row => text(row) ?? "") : [];
  const height = Math.max(cells.length, rows.length);
  const width = cells.reduce((widest, row) => Math.max(widest, row.length), 0);
  const level = (value: unknown) => {
    const v = finite(value);
    return v === undefined ? "n" : v <= 0 ? "0" : v <= 0.25 ? "1" : v <= 0.5 ? "2" : v <= 0.75 ? "3" : "4";
  };
  const cols = records(p.cols).filter(col => Number.isInteger(col.at) && (col.at as number) >= 0 && text(col.label) !== undefined);
  return <div className="hm" style={vars({ "--weeks": Math.max(1, width) })}>
    {cols.length > 0 && <div className="mls">{cols.map((col, i) => <span key={i} className="ml" style={vars({ "--at": col.at as number })}>{text(col.label)}</span>)}</div>}
    <div className="grid">
      {rows.length > 0 && <div className="rls">{Array.from({ length: height }, (_, r) => <span key={r} className="rl">{rows[r] ?? ""}</span>)}</div>}
      {Array.from({ length: width }, (_, x) => <div key={x} className="wk" style={vars({ "--x": x })}>
        {Array.from({ length: height }, (_, r) => <span key={r} className="c" data-l={level(cells[r]?.[x])} {...tipMark(text(tips[r]?.[x]))} />)}
      </div>)}
    </div>
    <ChartTooltip />
  </div>;
}

function Bars({ p }: { p: Record<string, unknown> }) {
  const series = records(p.series);
  const unit = text(p.unit);
  const marks = readMarks(p.marks);
  const values = series.map(entry => finite(entry.value));
  const min = finite(p.min) ?? 0;
  const max = finite(p.max) ?? Math.max(0, ...values.filter(v => v !== undefined), ...marks.map(mark => mark.value));
  // A degenerate domain draws every bar empty.
  const place = (value: number) => max > min ? (Math.min(max, Math.max(min, value)) - min) / (max - min) : 0;
  return <div className="bars">
    {series.map((entry, x) => {
      const value = values[x];
      const label = text(entry.title) ?? [text(entry.label), value === undefined ? "" : withUnit(value, unit)].filter(Boolean).join(" · ");
      return <span key={x} className="b" data-tone={tone(entry.tone)} {...tipMark(label, x)}
        style={vars({ "--v": value === undefined || value <= 0 ? 0 : place(value), "--x": x })} />;
    })}
    {markLines(marks, place, unit)}
    <ChartTooltip find={mark => {
      if (!mark.classList.contains("b")) return;
      const i = Number(mark.getAttribute("data-chart-tip"));
      const entry = series[i], value = values[i];
      if (text(entry?.title) || value === undefined) return;
      return { label: text(entry.label), rows: [{ name: "Value", value: withUnit(value, unit), color: palette(0), tone: tone(entry.tone) }] };
    }} />
  </div>;
}

type Point = { value?: number; title?: string };
type Series = { label?: string; color?: string; contextColor?: string; points: Point[] };
const point = (entry: unknown): Point => typeof entry === "number" ? { value: finite(entry) }
  : object(entry) ? { value: finite(entry.value), title: text(entry.title) } : {};

function readSeries(p: Record<string, unknown>): { series: Series[]; several: boolean; labels: string[] } {
  const raw = Array.isArray(p.series) ? p.series : [];
  const several = raw.some(entry => object(entry) && Array.isArray(entry.values));
  const series = several
    ? raw.filter(entry => object(entry) && Array.isArray(entry.values)).map((entry, i) => {
      const e = entry as Record<string, unknown>;
      const token = text(e.token);
      const contextColor = token && /^chart-(?:[1-9]|10)$/.test(token) ? token : undefined;
      return { label: text(e.label), contextColor, color: contextColor ? undefined : ink(token) ?? palette(i), points: (e.values as unknown[]).map(point) };
    })
    : [{ color: palette(0), points: raw.map(point) }];
  const labels = Array.isArray(p.labels) ? p.labels.map(label => text(label) ?? "")
    : several ? [] : raw.map(entry => object(entry) ? text(entry.label) ?? "" : "");
  return { series, several, labels };
}

const seriesColor = (s: Series, style: Record<string, number> = {}) => ({
  "data-context-color": s.contextColor, style: vars({ "--sc": s.color, ...style }),
});

function Line({ p, area }: { p: Record<string, unknown>; area: boolean }) {
  const id = useId();
  const { series, several, labels } = readSeries(p);
  const unit = text(p.unit);
  const marks = readMarks(p.marks);
  const count = series.reduce((longest, s) => Math.max(longest, s.points.length), 0);
  const all = series.flatMap(s => s.points.flatMap(pt => pt.value === undefined ? [] : [pt.value]));
  const low = Math.min(0, ...all);
  const min = finite(p.min) ?? (low < 0 ? -niceAbove(-low) : 0);
  const max = finite(p.max) ?? niceAbove(Math.max(...all, ...marks.map(mark => mark.value), min + 1e-9));
  const place = (value: number) => max > min ? clamp01((value - min) / (max - min)) : 0;
  const x = (i: number) => count > 1 ? i / (count - 1) : 0.5;
  const [W, H] = [1000, 100];
  const paths = series.map(s => {
    const runs: [number, number][][] = [];
    s.points.forEach((pt, i) => {
      if (pt.value === undefined) return void runs.push([]);
      if (!runs.length) runs.push([]);
      runs[runs.length - 1].push([x(i) * W, (1 - place(pt.value)) * H]);
    });
    const kept = runs.filter(run => run.length);
    const stroke = kept.map(run => run.map(([px, py], i) => `${i ? "L" : "M"}${px.toFixed(1)} ${py.toFixed(2)}`).join("")).join("");
    const fill = kept.map(run => `M${run[0][0].toFixed(1)} ${H}` + run.map(([px, py]) => `L${px.toFixed(1)} ${py.toFixed(2)}`).join("") + `L${run[run.length - 1][0].toFixed(1)} ${H}Z`).join("");
    return { stroke, fill };
  });
  const ends = series.map(s => {
    let i = s.points.length - 1;
    while (i >= 0 && s.points[i].value === undefined) i--;
    return i < 0 ? undefined : { x: x(i), v: place(s.points[i].value!), value: s.points[i].value! };
  });
  const lastValue = !several && ends[0] ? (p.last === false ? undefined : p.last === undefined || p.last === true ? withUnit(ends[0].value, unit) : spans(p.last)) : undefined;
  // More than 8 labels are thinned evenly; the first aligns left and the last right.
  const named = labels.map((label, i) => ({ label, i })).filter(entry => entry.label);
  const every = Math.ceil(named.length / 8);
  const shown = named.filter((_, n) => n % every === 0);
  const fills = !several || area;
  const tip = (i: number) => {
    const own = series.length === 1 ? series[0].points[i]?.title : undefined;
    if (own) return own;
    const values = series.flatMap(s => {
      const v = s.points[i]?.value;
      return v === undefined ? [] : [several ? `${s.label ?? ""} ${withUnit(v, unit)}`.trim() : withUnit(v, unit)];
    });
    return [labels[i], ...values].filter(Boolean).join(" · ");
  };
  return <>
    {several && <div className="lg">{series.map((s, i) => <span key={i} className="lgi" {...seriesColor(s)}><i className="dot" /><span className="t">{s.label}</span></span>)}</div>}
    <div className="ln">
      <div className="pc">
        <div className="plot">
          <div className="gl" aria-hidden="true">{[0, 1 / 3, 2 / 3, 1].map(g => <i key={g} className="g" style={vars({ "--g": g })} />)}</div>
          <svg className="sv" aria-hidden="true" viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none">
            {fills && <defs className="df">{series.map((s, i) => <linearGradient key={i} className="ag" id={`${id}a${i}`} x1="0" y1="0" x2="0" y2="1">
              <stop className="s0" offset="0" {...seriesColor(s)} /><stop className="s1" offset="1" {...seriesColor(s)} />
            </linearGradient>)}</defs>}
            {series.map((s, i) => <g key={i} className="se" {...seriesColor(s, { "--i": i })}>
              {fills && <path className="fa" d={paths[i].fill} fill={`url(#${id}a${i})`} />}
              <path className="st" d={paths[i].stroke} pathLength={1} vectorEffect="non-scaling-stroke" />
            </g>)}
          </svg>
          {ends.map((end, i) => end && <span key={i} className="end" {...seriesColor(series[i], { "--x": end.x, "--v": end.v, "--i": i })} />)}
          <div className="ov">
            {Array.from({ length: count }, (_, i) => {
              const [x0, x1] = [i ? (x(i - 1) + x(i)) / 2 : 0, i < count - 1 ? (x(i) + x(i + 1)) / 2 : 1];
              return <span key={i} className="col" {...tipMark(tip(i), i)} style={vars({ "--x0": x0, "--x1": x1, "--px": x1 > x0 ? (x(i) - x0) / (x1 - x0) : 0 })}>
                <i className="vl" />
                {series.map((s, n) => s.points[i]?.value !== undefined && <i key={n} className="pd" {...seriesColor(s, { "--v": place(s.points[i].value!) })} />)}
              </span>;
            })}
            {markLines(marks, place, unit)}
          </div>
        </div>
        {shown.length > 0 && <div className="xl" aria-hidden="true">{shown.map(({ label, i }, n) =>
          <span key={i} className={classes("x", n === 0 && "s", n === shown.length - 1 && n > 0 && "e")} style={vars({ "--x": x(i) })}>{label}</span>)}</div>}
      </div>
      {lastValue !== undefined && <div className="sd"><span className={classes("lv", !shown.length && "nx")} style={vars({ "--v": ends[0]!.v })}>{lastValue}</span></div>}
      <ChartTooltip find={mark => {
        if (!mark.classList.contains("col")) return;
        const i = Number(mark.getAttribute("data-chart-tip"));
        const own = series.length === 1 ? series[0].points[i]?.title : undefined;
        if (own) return { text: own };
        return { label: labels[i], rows: series.flatMap((s): TipRow[] => {
          const value = s.points[i]?.value;
          return value === undefined ? [] : [{ name: s.label ?? "Value", value: withUnit(value, unit), color: s.color, contextColor: s.contextColor }];
        }) };
      }} />
    </div>
  </>;
}

function Donut({ p, size }: { p: Record<string, unknown>; size: string }) {
  const unit = text(p.unit);
  const raw = Array.isArray(p.series) ? p.series : [];
  const parts = raw.map((entry, i) => {
    const e = object(entry) ? entry : {};
    const value = typeof entry === "number" ? finite(entry) : finite(e.value);
    return { value: value !== undefined && value > 0 ? value : 0, shown: value, label: text(e.label), title: text(e.title), color: ink(e.token) ?? palette(i) };
  });
  const total = parts.reduce((sum, part) => sum + part.value, 0);
  const width = size === "sm" ? 14 : size === "lg" ? 10 : 12;
  const r = 50 - width / 2;
  // Lengths in pathLength units (100 per turn); a round end adds half the stroke at each end.
  const cap = (width / 2) / (2 * Math.PI * r) * 100;
  const gap = parts.filter(part => part.value).length > 1 ? 1.6 : 0;
  const round = parts.every(part => !part.value || part.value / total * 100 > gap + 2 * cap + 0.5);
  let start = 0;
  const arcs = parts.map(({ value }) => {
    const length = total ? value / total * 100 : 0;
    const from = start;
    start += length;
    return { angle: (from + length / 2) * Math.PI / 50, length: Math.max(0, length - gap - (round ? 2 * cap : 0)),
      offset: -(from + gap / 2 + (round ? cap : 0)) };
  });
  const share = (part: { value: number }) => total ? Math.round(part.value / total * 100) : 0;
  const tip = (part: typeof parts[number]) => part.title ?? [part.label, part.shown === undefined ? undefined : withUnit(part.shown, unit), `${share(part)}%`].filter(Boolean).join(" · ");
  return <div className="dn">
    <div className="fig">
      <div className="ring">
        <svg className={classes("dv", round && "rd")} viewBox="0 0 100 100">
          <circle className="tr" cx="50" cy="50" r={r} strokeWidth={width} />
          {parts.map((part, i) => <circle key={i} className={classes("sg", !part.value && "off")} cx="50" cy="50" r={r} strokeWidth={width} pathLength={100}
            transform="rotate(-90 50 50)" strokeDasharray={`${arcs[i].length} 100`} strokeDashoffset={arcs[i].offset}
            {...tipMark(tip(part), i)} style={vars({ "--sc": part.color, "--i": i })} />)}
        </svg>
        <div className="ctr"><span className="tot">{p.total != null ? spans(p.total) : withUnit(total, unit)}</span></div>
      </div>
      <span className={classes("cap", plain(p.caption) === "" && "off")}>{spans(p.caption)}</span>
    </div>
    <div className="leg">{parts.map((part, i) => <div key={i} className="lr" {...tipMark(tip(part), i)} style={vars({ "--sc": part.color, "--i": i })}>
      <i className="dot" /><span className="t">{part.label}</span><span className="v">{part.shown === undefined ? "" : withUnit(part.shown, unit)}</span>
    </div>)}</div>
    <ChartTooltip find={mark => {
      const i = Number(mark.getAttribute("data-chart-tip"));
      const part = parts[i];
      const angle = arcs[i]?.angle;
      if (!part) return;
      if (part.title) return { text: part.title, angle };
      const value = part.shown === undefined ? "" : withUnit(part.shown, unit);
      return { angle, rows: [{ name: part.label ?? "Share", color: part.color, value: [value, `${share(part)}%`].filter(Boolean).join(" · ") }] };
    }} />
  </div>;
}

const kinds = ["heatmap", "bars", "spark", "line", "area", "donut", "scatter"];

function Chart({ node: { props: p }, attrs }: NodeView) {
  const kind = pick(p.kind, kinds) ?? "heatmap";
  const size = pick(p.size, ["sm", "md", "lg"]) ?? "md";
  const summary = plain(p.summary);
  let body: ReactNode;
  if (kind === "heatmap") body = <Heatmap p={p} />;
  else if (kind === "bars" || kind === "spark") body = <Bars p={p} />;
  else if (kind === "line" || kind === "area") body = <Line p={p} area={kind === "area"} />;
  else if (kind === "donut") body = <Donut p={p} size={size} />;
  return <div {...attrs} data-kind={kind} data-size={size} role="figure" aria-label={attrs["aria-label"] ?? (summary || undefined)}
    style={{ ...attrs.style, ...vars({ "--chart-c": ink(p.token) }) }}>
    {body}
    {summary && <div className="sum">{spans(p.summary)}</div>}
  </div>;
}

// Not done: `scatter` (no recorded screen sends one; its points, frontier, axes and labels wait for task 1984
// with the other unused kinds). A scatter chart draws only its summary, and its props stay unclaimed.
export const chart = {
  chart: { View: Chart, props: ["kind", "size", "token", "summary", "series", "labels", "unit", "last", "min", "max", "marks", "total", "caption", "cells", "tips", "rows", "cols"] },
} satisfies Renderers;
