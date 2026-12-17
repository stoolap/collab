// The Work Tape's view of time, as Tern 0.9.60 moves it: which part of `start → now` shows, how
// zoom, pan, focus and the step keys change it, and the category each span's tool colors. Pure
// functions of plain numbers, so the drawing and the tests share them.

/** The window: `undefined` shows all of `start → now`; else `len` ms, from `from` or, without it, up to the live edge. */
export type Zoom = { len: number; from?: number } | undefined;
export type View = { from: number; to: number };

/** W and S divide and multiply the window by this. */
export const zoomBy = 1.3;
/** The narrowest window. */
export const narrowest = 5_000;
/** A and D move the window by this share of it. */
export const panShare = 0.2;
/** F leaves this share of the step's length free on each side. */
export const focusPad = 0.1;

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** The times the window shows, kept inside `start → now` as both move with each frame. */
export function shown(zoom: Zoom, start: number, now: number): View {
  const span = now - start;
  if (!zoom || zoom.len >= span) return { from: start, to: now };
  const from = zoom.from === undefined ? now - zoom.len : clamp(zoom.from, start, now - zoom.len);
  return { from, to: from + zoom.len };
}

/** A window `len` long from `from`, inside `start → now`: all of it once it is as long, held to the live edge once it reaches it. */
export function place(from: number, len: number, start: number, now: number): Zoom {
  len = Math.max(narrowest, len);
  if (len >= now - start) return undefined;
  return from + len >= now ? { len } : { len, from: Math.max(start, from) };
}

/** The window `len` long that keeps the time `anchor` where it is on screen; one outside the window keeps the middle. */
export function zoomTo(zoom: Zoom, start: number, now: number, len: number, anchor: number): Zoom {
  const view = shown(zoom, start, now), was = view.to - view.from;
  const inside = was > 0 && anchor >= view.from && anchor <= view.to;
  const share = inside ? (anchor - view.from) / was : 0.5;
  const at = inside ? anchor : view.from + was / 2;
  return place(at - share * Math.max(narrowest, len), len, start, now);
}

/** The window moved by `by` ms, stopping at either end. */
export function pan(zoom: Zoom, start: number, now: number, by: number): Zoom {
  if (!zoom) return zoom;
  const view = shown(zoom, start, now);
  return place(clamp(view.from + by, start, now - zoom.len), zoom.len, start, now);
}

/** The window over `t` when `t` is outside it, `t` in the middle; else the same window. */
export function center(zoom: Zoom, start: number, now: number, t: number): Zoom {
  if (!zoom) return zoom;
  const view = shown(zoom, start, now);
  return t >= view.from && t <= view.to ? zoom : place(t - zoom.len / 2, zoom.len, start, now);
}

/** F: the window over a step from `from` to `to`, with a margin on each side. */
export function focus(from: number, to: number, start: number, now: number): Zoom {
  const len = Math.max(narrowest, (to - from) * (1 + 2 * focusPad));
  return place((from + to) / 2 - len / 2, len, start, now);
}

/** The step before (`by` -1) or after (+1) `at` among `steps` (sorted by start); `undefined` at either end. */
export function stepFrom<T extends { from: number }>(steps: readonly T[], at: T | undefined, by: 1 | -1) {
  const i = at ? steps.indexOf(at) : -1;
  if (by < 0 && i < 0) return undefined;
  return steps[i + by];
}

export const categories = ["explore", "edit", "run", "agents", "other"] as const;
export type Category = typeof categories[number];
export const categoryName: Record<Category, string> = { explore: "Explore", edit: "Edit", run: "Run", agents: "Agents", other: "Other" };

/** A span's category, from its tool as Tern sorts them: a job's are all Run. */
export function category(tool: string | undefined, kind: string): Category {
  if (kind === "job") return "run";
  switch (tool) {
    case "read": case "grep": case "glob": return "explore";
    case "edit": case "write": return "edit";
    case "bash": return "run";
    case "task": return "agents";
    default: return "other";
  }
}

/** Intervals merged where they touch or overlap, sorted. */
export function merged(spans: readonly { from: number; to: number }[]) {
  const sorted = [...spans].sort((a, b) => a.from - b.from);
  const out: { from: number; to: number }[] = [];
  for (const s of sorted) {
    const last = out[out.length - 1];
    if (last && s.from <= last.to) last.to = Math.max(last.to, s.to);
    else out.push({ from: s.from, to: s.to });
  }
  return out;
}
