// Every colour, size, font, shadow and duration the core components draw with.
// Components read them only as CSS variables (var(--name)); a test fails on a literal value anywhere else in core.
// These are temporary: they come from the 1954 design page and change here, not in the components.
import "@fontsource-variable/geist";
import "@fontsource-variable/geist-mono";

/** What each colour is for. A theme fills every role; the shading steps are made from its text and background. */
export interface Roles {
  /** The ground text is read on: panes, cards. */
  bg: string;
  /** The frame around the panes and quiet fills. */
  surface: string;
  /** Code and diff blocks. */
  inset: string;
  /** Text. */
  text: string;
  /** Secondary text: times, labels. */
  muted: string;
  /** Links and the selected thing. */
  accent: string;
  /** A primary button's fill. */
  accentStrong: string;
  /** A primary button's label. */
  onAccent: string;
  /** A tint behind what is selected. */
  accentSoft: string;
  /** Something waits on the person. */
  wait: string;
  waitSoft: string;
  /** Done, passed, added. */
  ok: string;
  okSoft: string;
  /** Failed, stopped, removed. */
  bad: string;
  badSoft: string;
  /** Diff lines and the changed words in them. */
  add: string;
  addWord: string;
  del: string;
  delWord: string;
  /** The keyboard focus ring. */
  focus: string;
}

export interface Theme {
  name: string;
  dark: boolean;
  /** Where the colours come from, and its licence. */
  source: string;
  roles: Roles;
  /** One colour per member, by position. */
  members: string[];
}

export interface Scale {
  font: { sans: string; mono: string };
  /** Font sizes, by use. */
  size: { cap: string; meta: string; ui: string; read: string; title: string; heading: string };
  lineHeight: { read: string; ui: string; code: string };
  weight: { regular: string; medium: string; title: string };
  /** The longest line of plain text. */
  measure: string;
  space: { 1: string; 2: string; 3: string; 4: string; 5: string; 6: string };
  radius: { chip: string; control: string; card: string; pane: string; pill: string };
  /** Control heights: in a row, by default, and to touch. */
  control: { small: string; normal: string; touch: string };
  /** Line widths: a hairline and the focus ring. */
  line: { hair: string; focus: string; mark: string };
  /** Small marks: a status dot, an avatar, an icon. */
  mark: { dot: string; avatar: string; icon: string };
  /** Shading steps, as parts of the text colour over the background. */
  step: { l1: number; l2: number; l3: number };
  /** Depth: resting, floating, over everything; light and dark differ. */
  shadow: Record<"light" | "dark", { rest: string; float: string; over: string }>;
  /** Widths where the layout changes. @media and @container cannot read a variable, so their numbers must be one of these. */
  breakpoint: { narrow: string; wide: string };
  /** The screen's frame: the top bar's and the foot's height, the task rail's and the desk's width. */
  frame: { bar: string; foot: string; rail: string; desk: string };
  /** Durations: a hover, an entrance, a close, and the slow pulse of something working. */
  motion: { ease: string; fast: string; normal: string; leave: string; breathe: string };
}

export interface Values {
  scale: Scale;
  themes: Record<string, Theme>;
}

/** GitHub's light and dark colours (primer/primitives 11.10.1, MIT). */
const github: Record<string, Theme> = {
  "github-light": {
    name: "GitHub Light", dark: false, source: "primer/primitives 11.10.1 · MIT",
    roles: {
      bg: "#ffffff", surface: "#f6f8fa", inset: "#f6f8fa", text: "#1f2328", muted: "#59636e",
      accent: "#0969da", accentStrong: "#0969da", onAccent: "#ffffff", accentSoft: "#ddf4ff",
      wait: "#9a6700", waitSoft: "#fff8c5", ok: "#1a7f37", okSoft: "#dafbe1", bad: "#d1242f", badSoft: "#ffebe9",
      add: "#dafbe1", addWord: "#aceebb", del: "#ffebe9", delWord: "#ffcecb", focus: "#0969da",
    },
    members: ["#0969da", "#8250df", "#1b7c83", "#bf3989"],
  },
  "github-dark": {
    name: "GitHub Dark", dark: true, source: "primer/primitives 11.10.1 · MIT",
    roles: {
      bg: "#0d1117", surface: "#151b23", inset: "#010409", text: "#f0f6fc", muted: "#9198a1",
      accent: "#4493f8", accentStrong: "#1f6feb", onAccent: "#ffffff", accentSoft: "#388bfd1a",
      wait: "#d29922", waitSoft: "#bb800926", ok: "#3fb950", okSoft: "#2ea04326", bad: "#f85149", badSoft: "#f851491a",
      add: "#2ea04326", addWord: "#2ea04366", del: "#f851491a", delWord: "#f8514966", focus: "#1f6feb",
    },
    members: ["#4493f8", "#ab7df8", "#39c5cf", "#db61a2"],
  },
};

export const values: Values = {
  scale: {
    font: {
      sans: '"Geist Variable", system-ui, sans-serif',
      mono: '"Geist Mono Variable", ui-monospace, monospace',
    },
    size: { cap: "11px", meta: "12px", ui: "13px", read: "14px", title: "15px", heading: "18px" },
    lineHeight: { read: "1.5", ui: "1.4", code: "1.5" },
    weight: { regular: "400", medium: "500", title: "600" },
    measure: "38rem",
    space: { 1: "4px", 2: "8px", 3: "12px", 4: "16px", 5: "24px", 6: "32px" },
    radius: { chip: "6px", control: "8px", card: "12px", pane: "16px", pill: "999px" },
    control: { small: "24px", normal: "28px", touch: "32px" },
    line: { hair: "1px", focus: "2px", mark: "2px" },
    mark: { dot: "6px", avatar: "20px", icon: "16px" },
    step: { l1: 0.04, l2: 0.065, l3: 0.09 },
    shadow: {
      light: {
        rest: "0 0 0 1px rgb(0 0 0 / .06), 0 1px 2px rgb(0 0 0 / .06)",
        float: "0 0 0 .5px rgb(0 0 0 / .14), 0 1px 2px rgb(0 0 0 / .02), 0 3px 8px rgb(0 0 0 / .03), 0 8px 20px -6px rgb(0 0 0 / .1)",
        over: "0 0 0 .5px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .02), 0 4px 12px rgb(0 0 0 / .04), 0 12px 28px -8px rgb(0 0 0 / .14)",
      },
      dark: {
        rest: "0 0 0 1px rgb(255 255 255 / .07), 0 1px 2px rgb(0 0 0 / .5)",
        float: "0 0 0 .5px rgb(0 0 0 / .6), inset 0 1px 0 rgb(255 255 255 / .06), 0 1px 2px rgb(0 0 0 / .35), 0 3px 8px rgb(0 0 0 / .3), 0 8px 20px -6px rgb(0 0 0 / .55)",
        over: "0 0 0 .5px rgb(0 0 0 / .6), inset 0 1px 0 rgb(255 255 255 / .07), 0 1px 3px rgb(0 0 0 / .4), 0 4px 12px rgb(0 0 0 / .35), 0 12px 28px -8px rgb(0 0 0 / .6)",
      },
    },
    breakpoint: { narrow: "759px", wide: "1199px" },
    frame: { bar: "52px", foot: "30px", rail: "288px", desk: "560px" },
    motion: { ease: "cubic-bezier(.23, 1, .32, 1)", fast: "140ms", normal: "220ms", leave: "120ms", breathe: "1600ms" },
  },
  themes: github,
};

/* ---- colour arithmetic, for the shading steps and the contrast check ---- */

type RGB = [number, number, number];
const parse = (c: string): [number, number, number, number] => {
  const h = c.replace("#", "");
  const a = h.length === 8 ? parseInt(h.slice(6), 16) / 255 : 1;
  return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16), a];
};
const toHex = (c: RGB) => "#" + c.map((v) => Math.round(v).toString(16).padStart(2, "0")).join("");
/** A colour drawn over an opaque one. */
export const over = (fg: string, bg: string): string => {
  const [r, g, b, a] = parse(fg);
  const [R, G, B] = parse(bg);
  return toHex([r * a + R * (1 - a), g * a + G * (1 - a), b * a + B * (1 - a)]);
};
/** Part t of b mixed into a. */
export const mix = (a: string, b: string, t: number): string => {
  const x = parse(a), y = parse(b);
  return toHex([0, 1, 2].map((i) => x[i] * (1 - t) + y[i] * t) as RGB);
};
const luminance = (c: string) => {
  const f = (v: number) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
  const [r, g, b] = parse(c);
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
};
/** WCAG contrast of two opaque colours. */
export const contrast = (a: string, b: string): number => {
  const x = luminance(a), y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
};

/** The theme's roles plus the three shading steps, every one opaque over the background. */
export function colours(theme: Theme, scale: Scale): Record<string, string> {
  const r = theme.roles;
  const solid: Record<string, string> = {};
  for (const [k, v] of Object.entries(r)) solid[k] = over(v, r.bg);
  solid.l1 = mix(r.bg, r.text, scale.step.l1);
  solid.l2 = mix(r.bg, r.text, scale.step.l2);
  solid.l3 = mix(r.bg, r.text, scale.step.l3);
  return solid;
}

/** Which text role is read on which ground; every pair must reach WCAG AA (4.5:1). */
export const TEXT_ON: Record<string, string[]> = {
  text: ["bg", "surface", "inset", "l1", "l2", "l3", "accentSoft", "add", "del"],
  muted: ["bg", "surface", "inset", "l1", "l2"],
  accent: ["bg", "surface", "l1", "accentSoft"],
  onAccent: ["accentStrong"],
  wait: ["bg", "waitSoft"],
  ok: ["bg", "okSoft"],
  bad: ["bg", "badSoft", "l1"],
};

const kebab = (s: string) => s.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());

/** The CSS variables for a theme: names are the roles and the scale's paths, e.g. --text, --size-read. */
export function cssVars(v: Values, themeId: string): Record<string, string> {
  const theme = v.themes[themeId];
  const out: Record<string, string> = {};
  for (const [k, c] of Object.entries(colours(theme, v.scale))) out["--" + kebab(k)] = c;
  theme.members.forEach((c, i) => { out["--member-" + i] = c; });
  const s = v.scale;
  const groups = { font: s.font, size: s.size, lh: s.lineHeight, weight: s.weight, space: s.space, radius: s.radius, control: s.control, line: s.line, mark: s.mark, frame: s.frame, motion: s.motion };
  for (const [g, entries] of Object.entries(groups)) for (const [k, val] of Object.entries(entries)) out[`--${g}-${kebab(k)}`] = String(val);
  out["--measure"] = s.measure;
  for (const [k, val] of Object.entries(s.shadow[theme.dark ? "dark" : "light"])) out["--shadow-" + k] = val;
  return out;
}

/** Sets the variables on the page's root and marks it light or dark. */
export function applyValues(v: Values, themeId: string, root: HTMLElement = document.documentElement): void {
  for (const [k, val] of Object.entries(cssVars(v, themeId))) root.style.setProperty(k, val);
  root.dataset.mode = v.themes[themeId].dark ? "dark" : "light";
  root.style.colorScheme = v.themes[themeId].dark ? "dark" : "light";
}
