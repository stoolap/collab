import { useEffect, useEffectEvent, useState, type CSSProperties } from "react";
import { object } from "../../engine";
import { classes, pick, plain, text, tone, type NodeView, type Renderers } from "../common";
import { ink, spans } from "./text";

const finite = (value: unknown) => typeof value === "number" && Number.isFinite(value) ? value : undefined;
export const clamp01 = (value: number) => Math.min(1, Math.max(0, value));
const hasSpans = (value: unknown) => plain(value) !== "";

const frames: Readonly<Record<string, string>> = { braille: "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏", starburst: "·✢✳✶✻✽✻✶✳✢" };

function Spinner({ node: { props: p }, attrs }: NodeView) {
  const style = pick(p.style, ["braille", "dots", "starburst", "orbit", "mark"]) ?? "braille";
  const label = plain(p.label);
  const named = text(p.aria) !== undefined;
  return <span {...attrs} role={named ? undefined : "img"} aria-label={named ? attrs["aria-label"] : label || "Working"}>
    {style === "dots" ? <span className="cb-dots" aria-hidden="true"><i /><i /><i /></span>
      : style === "orbit" ? <span className="cb-orbit" aria-hidden="true"><i /></span>
      : style === "mark" ? <span className="cb-spindle" aria-hidden="true"><i /><i /><i /></span>
      : <span className={`cb-spin ${style}`} aria-hidden="true"><span className="strip">{Array.from(frames[style], (glyph, i) => <span key={i}>{glyph}</span>)}</span></span>}
    <span className={classes("lbl", !label && "cb-hidden")}>{spans(p.label)}</span>
  </span>;
}

function Shimmer({ node: { props: p }, attrs }: NodeView) {
  const value = Array.isArray(p.spans) ? p.spans : text(p.text) ?? "";
  const palette = object(p.palette) ? p.palette : {};
  const colors = { "--sh-lo": ink(palette.low), "--sh-mid": ink(palette.mid), "--sh-hi": ink(palette.high) };
  const label = attrs["aria-label"] ?? plain(value);
  const workingLabel = p.role === "collab.view.working.label";
  return <span {...attrs} className={classes(attrs.className, p.mode === "kitt" && "kitt")} aria-label={label}
    title={attrs.title ?? (workingLabel ? label : undefined)}
    style={{ ...attrs.style, ...colors } as CSSProperties}>
    <span className={workingLabel ? undefined : "cb-fx-shimmer"}>{spans(value)}</span>
  </span>;
}

const pad = (n: number) => String(n).padStart(2, "0");
/** Tern's elapsed text: `short` is `12.3s`, `4m 05s`, `1h 02m`; `clock` is `0:12`, `4:05`, `1:02:03`.
 * `seconds` is `short` without tenths (`12s`): the working row changes once a second. */
export function formatElapsed(ms: number, format: "short" | "seconds" | "clock" | "compact") {
  const tenths = Math.floor(Math.max(0, ms) / 100);
  const s = Math.floor(tenths / 10);
  const [h, m, sec] = [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60];
  if (format === "clock") return h ? `${h}:${pad(m)}:${pad(sec)}` : `${m}:${pad(sec)}`;
  if (s < 60) return format === "seconds" ? `${s}s` : `${s}.${tenths % 10}s`;
  return h ? `${h}h ${pad(m)}m` : format === "compact" ? `${m}m` : `${m}m ${pad(sec)}s`;
}

// Keep the pending tick on frame updates. Read the latest anchor when it fires.
export function useNow(next: (now: number) => number | undefined, schedule: (now: number) => number | undefined) {
  const [now, setNow] = useState(Date.now);
  const active = next(now) !== undefined;
  const scheduleKey = schedule(now);
  const nextWait = useEffectEvent(next);
  useEffect(() => {
    if (!active) return;
    const doc = document;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const clear = () => {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
    };
    const arm = (at: number) => {
      const wait = nextWait(at);
      if (!doc.hidden && wait !== undefined) timer = setTimeout(() => {
        timer = undefined;
        refresh();
      }, Math.max(16, wait));
    };
    const refresh = () => {
      const at = Date.now();
      setNow(at);
      arm(at);
    };
    const show = () => {
      clear();
      if (!doc.hidden) refresh();
    };
    arm(Date.now());
    doc.addEventListener("visibilitychange", show);
    return () => { clear(); doc.removeEventListener("visibilitychange", show); };
  }, [active, scheduleKey]);
  return now;
}

type DigitRoll = { from: string; alternate: boolean };

function WorkingDigits({ value }: { value: string }) {
  const [tick, setTick] = useState(() => ({ value, rolls: [] as (DigitRoll | undefined)[] }));
  if (tick.value !== value) {
    const rolls = value.length === tick.value.length ? Array.from(value, (digit, index) => {
      const from = tick.value.charAt(index);
      const prev = tick.rolls[index];
      return digit !== from && /\d/.test(digit) && /\d/.test(from) ? { from, alternate: !prev?.alternate } : prev;
    }) : [];
    setTick({ value, rolls });
  }
  // Keep digit nodes in place. Replacing them on a tick can restyle the long transcript.
  return Array.from(value, (digit, index) => {
    const roll = tick.rolls[index];
    return /\d/.test(digit) ? <span key={index} className="cb-elapsed-roll" data-from={roll?.from}
      data-phase={roll ? Number(roll.alternate) : undefined} aria-hidden="true"><span>{digit}</span></span> : digit;
  });
}

function Elapsed({ node: { props: p }, attrs, compact, roll }: NodeView & { compact?: boolean; roll?: boolean }) {
  const format = p.format === "clock" ? "clock" : compact ? "compact" : roll ? "seconds" : "short";
  const stopped = finite(p.stopped);
  const age = finite(p.age) ?? 0;
  // A new age value starts the count again; a set of other props leaves it running.
  const [anchor, setAnchor] = useState(() => ({ age, at: Date.now() }));
  if (anchor.age !== age) setAnchor({ age, at: Date.now() });
  const shown = (now: number) => stopped ?? (age < 0 ? Math.max(0, -age - (now - anchor.at)) : age + now - anchor.at);
  // The clock's last tick may be older than a new anchor: then the anchor's time is now.
  const clock = (at: number) => Math.max(at, anchor.at);
  const precision = (ms: number) => format === "clock" || format === "seconds" ? 1000 : ms < 60000 ? 100 : format === "compact" ? 60000 : 1000;
  const now = clock(useNow(at => {
    if (stopped !== undefined) return;
    const ms = shown(clock(at));
    if (age < 0 && ms <= 0) return;
    const step = precision(ms);
    return age < 0 ? (ms % step || step) : step - (ms % step);
  }, at => precision(shown(clock(at)))));
  const ms = shown(now);
  const value = formatElapsed(ms, format);
  // Tern rolls the whole-second clock in the working row after its first minute, not the card clocks.
  const rolling = format === "seconds" && stopped === undefined && age >= 0 && ms >= 60000;
  return <span {...attrs} className={classes(attrs.className, rolling && "cb-elapsed-rolling")}
    role="timer" aria-label={attrs["aria-label"] ?? (rolling ? value : undefined)}>
    {rolling ? <WorkingDigits value={value} /> : value}
  </span>;
}

function SurfaceElapsed(view: NodeView) {
  const roll = view.useNodeValue(view.node.parent, parent => parent?.props.role === "collab.view.working");
  return <Elapsed {...view} roll={roll} />;
}

export function TrayElapsed(view: NodeView) {
  const compact = view.useNodeValue(view.node.parent, (head, node) => head?.props.role === "collab.view.tray.head" && node(head.parent)?.props.item === "agent");
  return <Elapsed {...view} compact={compact} />;
}

function Progress({ node: { props: p }, attrs }: NodeView) {
  const raw = finite(p.value);
  const value = raw === undefined ? undefined : Math.round(clamp01(raw) * 100);
  return <div {...attrs} className={classes(attrs.className, value === undefined && "indeterminate")} role="progressbar"
    aria-valuemin={0} aria-valuemax={100} aria-valuenow={value} style={{ ...attrs.style, "--v": value === undefined ? undefined : value / 100 } as CSSProperties}>
    <div className="track"><div className="fill" /></div>
    <span className={classes("lbl", !hasSpans(p.label) && "cb-hidden")}>{spans(p.label)}</span>
  </div>;
}

const rungs = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const rungColor: Readonly<Record<string, string>> = { minimal: "muted", low: "info", medium: "accent", high: "warning", xhigh: "error", max: "error" };

function Effort({ node: { props: p }, attrs }: NodeView) {
  const level = text(p.level) ?? "";
  const rung = rungs.indexOf(level);
  const persistent = level === "persistent";
  const name = attrs["aria-label"] ?? "Thinking effort";
  const value = persistent ? { role: "img" } : { role: "meter", "aria-valuemin": 0, "aria-valuemax": 6, "aria-valuenow": Math.max(0, rung), "aria-valuetext": level || undefined };
  return <span {...attrs} {...value} aria-label={name} data-level={level || undefined}
    className={classes(attrs.className, rung < 0 && !persistent && "unknown")} style={{ ...attrs.style, "--eff": ink(rungColor[level] ?? "accent") } as CSSProperties}>
    <svg className="cb-eff" viewBox="0 0 16 16" aria-hidden="true">
      {persistent ? <path className="inf" d="M8 8c-1.6-2.2-5-2.2-5 0s3.4 2.2 5 0 5-2.2 5 0-3.4 2.2-5 0Z" /> : <>
        <path className="crown" d="M3.2 7.2C3.6 4.6 5.4 4.4 5.6 1.8c1.4 1.2 1.9 2.4 1.7 3.6C8 3.8 9 3 9.2.8c2.4 1.8 3.8 4 3.6 6.4" />
        <circle className="track" cx="8" cy="8" r="6" />
        <circle className="arc" cx="8" cy="8" r="6" pathLength={6} transform="rotate(-90 8 8)"
          strokeDasharray={`${Math.max(0, rung)} 6`} opacity={rung > 0 ? undefined : 0} />
        <circle className="blaze" cx="8" cy="8" r="6" />
        <path className="ember" d="M8 8.6c1.1 1 1.4 1.7 1.4 2.3a1.4 1.4 0 0 1-2.8 0c0-.6.3-1.3 1.4-2.3Z" />
      </>}
    </svg>
  </span>;
}

function Stats({ node: { props: p }, attrs }: NodeView) {
  const items = Array.isArray(p.items) ? p.items.filter(object) : [];
  return <div {...attrs} role="list">
    {items.map((item, i) => <div key={i} className="cb-stat" role="listitem" data-tone={tone(item.tone)} title={text(item.title)}>
      <div className="cb-stat-label">{spans(item.label)}</div>
      <div className="cb-stat-value">{spans(item.value)}</div>
      {item.sub != null && <div className="cb-stat-sub">{spans(item.sub)}</div>}
    </div>)}
  </div>;
}

// Not done: `effort.levels` (the phone composer's level list; this view has no composer).
export const motion = {
  spinner: { View: Spinner, props: ["style", "label"] },
  shimmer: { View: Shimmer, props: ["spans", "text", "mode", "palette"] },
  elapsed: { View: SurfaceElapsed, props: ["age", "stopped", "format"] },
  progress: { View: Progress, props: ["value", "label"] },
  effort: { View: Effort, props: ["level"] },
  stats: { View: Stats, props: ["items"] },
} satisfies Renderers;
