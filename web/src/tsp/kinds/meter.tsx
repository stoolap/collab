import { useEffect, useRef, type CSSProperties } from "react";
import { object } from "../../engine";
import { classes, pick, plain, text, tone, type NodeView, type Renderers } from "../common";
import { clamp01 } from "./motion";
import { Icon } from "./symbols";
import { ink, spans } from "./text";

const finite = (value: unknown) => typeof value === "number" && Number.isFinite(value) ? value : undefined;
type Part = { start: number; size: number; color?: string; gap: boolean; hatch: boolean; label?: string };
type Mark = { at: number; tone?: string; title?: string; icon?: string; act?: string };

// Parts are clamped in order so they never sum past 1.
function readParts(value: unknown): Part[] | undefined {
  if (!Array.isArray(value)) return undefined;
  let start = 0;
  return value.filter(object).map(part => {
    const size = Math.min(1 - start, Math.max(0, finite(part.value) ?? 0));
    const entry = { start, size, color: ink(part.token), gap: part.token === "track", hatch: part.hatch === true, label: text(part.label) };
    start += size;
    return entry;
  });
}

const readMarks = (value: unknown): Mark[] => Array.isArray(value) ? value.filter(object).flatMap(mark => {
  const at = finite(mark.at);
  return at === undefined ? [] : [{ at: clamp01(at), tone: tone(mark.tone), title: text(mark.title), icon: text(mark.icon), act: text(mark.act) }];
}) : [];

const pct = (value: number) => `${Math.round(value * 100)}%`;
const partStyle = (part: Part) => (part.color ? { "--mt": part.color } : {}) as CSSProperties;

function Bar({ view, parts, value, marks }: { view: NodeView; parts?: Part[]; value?: number; marks: Mark[] }) {
  const icons = marks.filter(mark => mark.icon);
  // Icon marks break the rail and the fills around them, --cb-mt-gap wide.
  const mask = icons.length ? `linear-gradient(90deg, ${icons.slice().sort((a, b) => a.at - b.at).map(({ at }) =>
    `#000 calc(${pct(at)} - var(--cb-mt-gap, 14px) / 2), transparent 0 calc(${pct(at)} + var(--cb-mt-gap, 14px) / 2), #000 0`).join(", ")})` : undefined;
  const masked = mask ? { maskImage: mask } : {};
  const act = (mark: Mark) => mark.act && view.press(current => readMarks(current.props.marks).some(m => m.act === mark.act) ? mark.act : undefined,
    action => view.emit({ ev: "action", act: action }));
  return <div className={classes("cb-mt-track", !!mask && "gapped")}>
    {mask && <div className="cb-mt-rail" style={masked} />}
    {parts ? parts.map((part, i) => <div key={i} data-tip={part.label}
      className={classes("cb-mt-part", i === 0 && "first", i === parts.length - 1 && "last", part.hatch && "hatch", part.gap && "gap")}
      style={{ ...partStyle(part), ...masked, left: pct(part.start), width: pct(part.size) }} />)
      : value !== undefined && <div className="cb-mt-fill" style={{ ...masked, width: pct(value) }} />}
    {marks.map((mark, i) => {
      const handlers = act(mark);
      return <div key={i} className={classes("cb-mt-mark", !!mark.icon && "icon", !!handlers && "cb-act")} data-tone={mark.tone} data-tip={mark.title}
        aria-label={handlers ? mark.title : undefined} role={handlers ? "button" : undefined} tabIndex={handlers ? 0 : undefined} style={{ left: pct(mark.at) }} {...(handlers || {})}>
        {mark.icon && <Icon name={mark.icon} />}
      </div>;
    })}
  </div>;
}

function Ring({ parts, value, marks }: { parts?: Part[]; value?: number; marks: Mark[] }) {
  const arcs = parts ?? [{ start: 0, size: value ?? 0, gap: false, hatch: false }];
  return <svg className="cb-mt-ring" viewBox="0 0 16 16" aria-hidden="true">
    <circle className="track" cx="8" cy="8" r="6.7" />
    {arcs.map((arc, i) => <circle key={i} className={classes("arc", arc.gap && "gap", arc.size <= 0 && "cb-hidden")} cx="8" cy="8" r="6.7"
      pathLength={100} transform="rotate(-90 8 8)" strokeDasharray={`${arc.size * 100} 100`} strokeDashoffset={-arc.start * 100}
      style={partStyle(arc as Part)} data-tip={arc.label} />)}
    {marks.map((mark, i) => {
      const angle = mark.at * 2 * Math.PI;
      const [x, y] = [Math.sin(angle), -Math.cos(angle)];
      return <line key={i} className="mark" data-tone={mark.tone} x1={8 + x * 4.6} y1={8 + y * 4.6} x2={8 + x * 8.8} y2={8 + y * 8.8} />;
    })}
  </svg>;
}

function Blocks({ parts, value, cells }: { parts?: Part[]; value?: number; cells: number }) {
  // Each part gets its rounded share, and the cells lit match the rounded sum.
  const lit: (Part | undefined)[] = [];
  for (const part of parts ?? [{ start: 0, size: value ?? 0, gap: false, hatch: false }]) {
    const end = Math.round((part.start + part.size) * cells);
    while (lit.length < end) lit.push(part);
  }
  return <div className="cb-mt-blocks" aria-hidden="true">
    {Array.from({ length: cells }, (_, i) => {
      const part = lit[i];
      return <i key={i} className={classes(part && !part.gap && "on", part?.hatch && "hatch")} style={part ? partStyle(part) : undefined} />;
    })}
  </div>;
}

// A live level: round bars mirrored about the middle that swing with the value. Still at zero, under
// reduced motion (also once it is turned on), and while the document is hidden.
function Wave({ value }: { value: number }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const level = useRef(value);
  level.current = value;
  useEffect(() => {
    const element = canvas.current;
    const context = element?.getContext("2d");
    if (!element || !context) return;
    const reduce = matchMedia("(prefers-reduced-motion: reduce)");
    let still = reduce.matches;
    let shown = still ? level.current : 0;
    let frame = 0;
    let last = 0;
    const paint = (time: number) => {
      const { width, height } = element.getBoundingClientRect();
      const ratio = devicePixelRatio || 1;
      if (element.width !== Math.round(width * ratio)) element.width = Math.round(width * ratio);
      if (element.height !== Math.round(height * ratio)) element.height = Math.round(height * ratio);
      const bar = height >= 40 ? 3 : 2;
      const step = bar * 2;
      const count = Math.max(1, Math.floor(width / step));
      shown += (level.current - shown) * (still ? 1 : 1 - Math.exp(-(time - last || 33) / 90));
      last = time;
      context.setTransform(ratio, 0, 0, ratio, 0, 0);
      context.clearRect(0, 0, width, height);
      context.fillStyle = getComputedStyle(element).color;
      for (let i = 0; i < count; i++) {
        const swing = still ? 1 : 0.55 + 0.3 * Math.sin(i * 0.35 - time / 260) + 0.15 * Math.sin(i * 0.9 + time / 170);
        const h = Math.max(bar, Math.min(height, height * clamp01(shown) * swing));
        context.beginPath();
        context.roundRect(i * step + (step - bar) / 2, (height - h) / 2, bar, h, bar / 2);
        context.fill();
      }
    };
    // One pending repaint at a time, at 30 Hz while the level is above zero.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = () => {
      timer = undefined;
      frame = requestAnimationFrame(time => {
        paint(time);
        if (!still && (level.current > 0 || shown > 0.001) && !document.hidden) timer = setTimeout(tick, 33);
      });
    };
    tick();
    const show = () => { if (!document.hidden && timer === undefined) { cancelAnimationFrame(frame); tick(); } };
    // A changed preference drops the pending repaint and draws once as it now says.
    const prefer = () => {
      still = reduce.matches;
      clearTimeout(timer);
      cancelAnimationFrame(frame);
      timer = undefined;
      if (!document.hidden) tick();
    };
    document.addEventListener("visibilitychange", show);
    reduce.addEventListener("change", prefer);
    return () => {
      clearTimeout(timer);
      cancelAnimationFrame(frame);
      document.removeEventListener("visibilitychange", show);
      reduce.removeEventListener("change", prefer);
    };
  }, [value]);
  return <canvas ref={canvas} className="cb-mt-wave" aria-hidden="true" />;
}

const shapes = ["bar", "ring", "blocks", "wave"];
const blockRows: Readonly<Record<string, number>> = { sm: 2, md: 5, lg: 10 };

function Meter(view: NodeView) {
  const { node: { props: p }, attrs } = view;
  const style = pick(p.style, shapes) ?? "bar";
  const size = pick(p.size, ["sm", "md", "lg"]) ?? "sm";
  const raw = finite(p.value);
  const value = raw === undefined ? undefined : clamp01(raw);
  const parts = readParts(p.parts);
  const marks = style === "bar" || style === "ring" ? readMarks(p.marks) : [];
  const steps = finite(p.steps);
  const stepped = style === "blocks" && steps !== undefined && Number.isInteger(steps) && steps >= 1 && steps <= 20 ? steps : undefined;
  const thresholds = object(p.thresholds) ? p.thresholds : {};
  const [warn, bad] = [finite(thresholds.warn), finite(thresholds.bad)];
  const level = value === undefined ? undefined : bad !== undefined && value >= bad ? "bad" : warn !== undefined && value >= warn ? "warn" : undefined;
  const whole = parts && style !== "wave" ? parts.reduce((sum, part) => sum + part.size, 0) : value;
  const summary = parts?.filter(part => part.label).map(part => `${part.label} ${pct(part.size)}`).join(" · ");
  const tip = attrs.title ?? (summary || undefined);
  const drawn = style === "wave" ? undefined : parts;
  return <div {...attrs} className={classes(attrs.className, whole === undefined && "unknown")} title={tip ? "" : undefined} data-tip={tip} aria-description={tip}
    data-style={style} data-size={size} data-level={level} data-steps={stepped} role="meter" aria-valuemin={0} aria-valuemax={100}
    aria-valuenow={whole === undefined ? undefined : Math.round(whole * 100)} style={{ ...attrs.style, "--cb-meter": whole } as CSSProperties}>
    {style === "ring" ? <Ring parts={drawn} value={value} marks={marks} />
      : style === "blocks" ? <Blocks parts={drawn} value={value} cells={stepped ?? blockRows[size] * 10} />
      : style === "wave" ? <Wave value={whole ?? 0} />
      : <Bar view={view} parts={drawn} value={value} marks={marks} />}
    {plain(p.label) !== "" && <span className="cb-mt-lbl">{spans(p.label)}</span>}
    {plain(p.total) !== "" && <span className="cb-mt-total">{spans(p.total)}</span>}
  </div>;
}

export const meter = {
  meter: { View: Meter, props: ["value", "parts", "thresholds", "style", "size", "steps", "marks", "label", "total"] },
} satisfies Renderers;
