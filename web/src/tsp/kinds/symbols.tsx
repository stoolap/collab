import { createElement, type CSSProperties, type ReactNode } from "react";
import {
  Activity, ArrowUpRight, Bell, Bold, Braces, Brain, Check, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, CircleDot, CircleX, Clock, Code, Copy,
  CornerDownRight, Cpu, Download, Eye, File, FilePlus, FileText, Folder, FunnelX, Gauge, GitBranch, GitCommitHorizontal, GitPullRequest, Globe,
  History, Image, Inbox, Info, Italic, Keyboard, Link, List, ListChecks, Lock, MessageSquare, Minus, Pause, Pen, Plug, Plus, Repeat, Reply, Search,
  Send, Server, Settings, SlidersHorizontal, Sparkles, Square, SquareTerminal, StickyNote, Terminal, TriangleAlert, User, Users, X, Zap, type IconNode,
} from "lucide";
import { useBlob } from "../content/blobs";
import { classes, pick, text, type NodeAttrs, type NodeView, type Renderers } from "../common";

// Tern uses the two-snake Python mark. Lucide has no Python glyph.
const pythonHalf = "M6 7V5a3 3 0 0 1 3-3h4a3 3 0 0 1 3 3v4a3 3 0 0 1-3 3h-3a3 3 0 0 0-3 3v3H5a3 3 0 0 1-3-3v-4a4 4 0 0 1 4-4h5";
const python: IconNode = [
  ["path", { d: pythonHalf }],
  ["path", { d: pythonHalf, transform: "rotate(180 12 12)" }],
  ["path", { d: "M10 5h.01m4 14h.01" }],
];

// Keep the accepted names and aliases explicit so the bundle only carries these icons.
const icons: Record<string, IconNode> = {
  activity: Activity, braces: Braces, "file-plus": FilePlus, "file-text": FileText, globe: Globe,
  plug: Plug, python, "square-terminal": SquareTerminal, zap: Zap,
  bell: Bell, bold: Bold, brain: Brain, branch: GitBranch, check: Check, chev: ChevronDown, "chevron-down": ChevronDown,
  "chevron-left": ChevronLeft, "chevron-right": ChevronRight, "chevron-up": ChevronUp,
  "circle-dot": CircleDot, clock: Clock, code: Code, commit: GitCommitHorizontal, copy: Copy, cpu: Cpu,
  "corner-down-right": CornerDownRight, download: Download, eye: Eye, file: File, folder: Folder, "funnel-x": FunnelX,
  gauge: Gauge, "git-branch": GitBranch, "git-commit": GitCommitHorizontal, "git-pull-request": GitPullRequest,
  history: History, image: Image, inbox: Inbox, info: Info, italic: Italic, keyboard: Keyboard, link: Link,
  list: List, "list-checks": ListChecks, lock: Lock, message: MessageSquare, minus: Minus, note: StickyNote, open: ArrowUpRight,
  pause: Pause, pen: Pen, plus: Plus, repeat: Repeat, reply: Reply, search: Search, send: Send, server: Server, settings: Settings,
  sliders: SlidersHorizontal, sparkle: Sparkles, sparkles: Sparkles, square: Square, terminal: Terminal, user: User,
  users: Users, warn: TriangleAlert, x: X, "x-circle": CircleX,
  success: Check, done: Check, error: X, failed: X, warning: TriangleAlert, pending: Clock, time: Clock,
  git: GitBranch, host: Server, agent: User, agents: User, session: History, bash: Terminal, shell: Terminal,
  interaction: Keyboard, memory: Brain, thinking: Sparkles, model: Sparkles, advisor: Sparkles,
  tasks: List, plan: List, path: Folder, providers: Server,
};
// React elements are immutable. Aliases and separate surfaces can share the same drawing.
const glyphs = new Map([...new Set(Object.values(icons))].map(nodes => [nodes,
  <svg className="ico" aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    {nodes.map(([tag, attrs], key) => createElement(tag, { ...attrs, key }))}
  </svg>,
]));

/** An inline decorative icon, without a TSP node wrapper. */
export function Icon({ name: value }: { name: unknown }) {
  const key = text(value);
  const name = key?.slice(key.lastIndexOf(".") + 1);
  return name && Object.hasOwn(icons, name) ? glyphs.get(icons[name]) ?? null : null;
}

const toolIcons: Readonly<Record<string, string>> = {
  bash: "square-terminal", shell: "square-terminal", read: "file-text", write: "file-plus", edit: "pen",
  grep: "search", glob: "search", search: "search", find: "sparkle", ls: "folder", web: "globe", fetch: "globe", browser: "globe",
  todo: "list-checks", task: "users", eval: "code", python: "python", lsp: "braces", proc: "activity", image: "image", memory: "brain", skill: "zap",
};

export function toolIcon(name: unknown) {
  const key = text(name);
  return key && Object.hasOwn(toolIcons, key) ? toolIcons[key] : "plug";
}

const keyNames = new Map<string, [string, string?]>([
  ...["ctrl", "control"].map((name): [string, [string, string]] => [name, ["⌃", "Control"]]),
  ...["alt", "option", "opt"].map((name): [string, [string, string]] => [name, ["⌥", "Option"]]),
  ...["cmd", "command", "meta", "super", "win"].map((name): [string, [string, string]] => [name, ["⌘", "Command"]]),
  ["shift", ["⇧", "Shift"]], ["enter", ["⏎", "Return"]], ["return", ["⏎", "Return"]],
  ["esc", ["esc", "Escape"]], ["escape", ["esc", "Escape"]], ["tab", ["⇥"]], ["backspace", ["⌫"]],
  ["delete", ["⌦"]], ["del", ["⌦"]], ["space", ["space"]], ["up", ["↑"]], ["down", ["↓"]],
  ["left", ["←"]], ["right", ["→"]], ["pageup", ["⇞"]], ["pagedown", ["⇟"]], ["home", ["↖"]], ["end", ["↘"]],
]);
function caps(keys: unknown) {
  return (Array.isArray(keys) ? keys : typeof keys === "string" ? keys.split("+") : []).filter((key): key is string => typeof key === "string").map(key =>
    keyNames.get(key.toLowerCase()) ?? ([...key].length === 1 || /^f\d+$/i.test(key) ? [key.toUpperCase()] : [key]));
}

export function KeyChord({ keys }: { keys: string }) {
  return <span className="kbd" title={keys}>{caps(keys).map(([cap]) => cap).join("")}</span>;
}

/** Inline keycaps for a node or a control. They do not bind any shortcut. */
export function Keys({ keys, attrs }: { keys: unknown; attrs?: Partial<NodeAttrs> }) {
  const parsed = caps(keys);
  const aria = attrs?.["aria-label"] ?? parsed.map(([cap, name]) => name ?? cap).join(" ");
  return <span {...attrs} className={classes(attrs?.className, "kbds")} role={!attrs?.["aria-label"] && aria ? "img" : undefined} aria-label={aria || undefined}>
    {parsed.map(([cap], i) => <span className="kbd" key={i}>{cap}</span>)}
  </span>;
}

function AvatarPicture({ id, fallback }: { id: string; fallback: ReactNode }) {
  const blob = useBlob(id);
  return blob ? <img src={blob.src} alt="" draggable={false} /> : fallback;
}

/** The hue a seed's avatar takes, as Tern picks it: FNV-1a over the seed's UTF-8 bytes, modulo 360. The bytes are
 * made from the code points in place: TextEncoder's array made each avatar 16 times slower. */
export function seedHue(seed: string) {
  let hash = 0x811c9dc5;
  for (let i = 0; i < seed.length; i++) {
    const c = seed.codePointAt(i)!;
    if (c < 0x80) hash = fnv(hash, c);
    else if (c < 0x800) hash = fnv(fnv(hash, 0xc0 | c >> 6), 0x80 | c & 63);
    else if (c < 0x10000) hash = fnv(fnv(fnv(hash, 0xe0 | c >> 12), 0x80 | c >> 6 & 63), 0x80 | c & 63);
    else hash = fnv(fnv(fnv(fnv(hash, 0xf0 | c >> 18), 0x80 | c >> 12 & 63), 0x80 | c >> 6 & 63), 0x80 | c & 63), i++;
  }
  return (hash >>> 0) % 360;
}
const fnv = (hash: number, byte: number) => Math.imul(hash ^ byte, 0x01000193);

/** A seed's face colors. Tern draws white initials on its gradient (theme.css --theme-avatar-fill), but on many hues
 * one stop is too light for white and the other too dark for dark ink. Each hue takes the ink, white or dark, that
 * keeps 4.5:1 against both stops with the smallest lightness shift, in whole percents as CSS gets it; the hue stays.
 * A stop counts both as computed and rounded to 8 bits, as the browser may paint it. Made once per hue. */
export function faceStyle(seed: string) {
  const hue = seedHue(seed);
  return faces[hue] ??= faceOf(hue);
}
const faces: CSSProperties[] = [];
const darkInk = 26;
function faceOf(hue: number): CSSProperties {
  const stops = (shift: number) => [rgbOf(hue, 70, 62 + shift), rgbOf(hue + 28, 68, 48 + shift)]
    .flatMap(stop => [stop, stop.map(v => Math.round(v * 255) / 255)]);
  const reads = (ink: number, shift: number) => stops(shift).every(stop => contrast([ink / 255, ink / 255, ink / 255], stop) >= 4.5);
  let shift = 0;
  while (!reads(255, -shift) && !reads(darkInk, shift)) shift++;
  const white = reads(255, -shift);
  return { "--av-h": hue, "--av-l": `${white ? -shift : shift}%`, ...!white && { "--av-ink": `rgb(${darkInk} ${darkInk} ${darkInk})` } } as CSSProperties;
}
/** HSL, saturation and lightness in percents, as 0–1 sRGB channels. */
function rgbOf(hue: number, saturation: number, lightness: number) {
  const [s, l] = [saturation / 100, lightness / 100];
  const a = s * Math.min(l, 1 - l);
  const f = (n: number) => { const k = (n + hue / 30) % 12; return l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1)); };
  return [f(0), f(8), f(4)];
}
const luminance = (rgb: number[]) => rgb.map(v => v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)
  .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
function contrast(a: number[], b: number[]) {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

/** Two letters for a mark: the first letter and the last digit of a name that ends in one (web1 → w1), else the first two. */
export function initialsOf(name: string) {
  const chars = [...name].filter(c => !/\s/u.test(c));
  const last = chars.at(-1) ?? "";
  return chars.length > 2 && /\d/u.test(last) && !/\d/u.test(chars[0]) ? chars[0] + last : chars.slice(0, 2).join("");
}

function Avatar({ node: { props: p }, attrs }: NodeView) {
  const name = text(p.text) ?? "";
  const label = attrs.title ?? name;
  const initials = initialsOf(name);
  const square = p.variant === "square";
  const logo = Icon({ name: p.icon });
  const blank = !initials && !logo;
  const fallback = logo ?? (blank ? glyphs.get(User) : square ? initials : initials.toUpperCase());
  const status = pick(p.status, ["neutral", "accent", "info", "success", "warning", "error", "pending", "muted", "user"]);
  return <div {...attrs} className={classes(attrs.className, square ? "square" : "circle", `s-${pick(p.size, ["xs", "sm", "md", "lg"]) ?? "md"}`, !!logo && "logo", blank && "blank")}
    role="img" aria-label={attrs["aria-label"] ?? (label || "Avatar")} title={label || undefined}>
    <span className="av-face" aria-hidden="true" style={faceStyle(text(p.seed) ?? name)}>
      {typeof p.blob === "string" ? <AvatarPicture id={p.blob} fallback={fallback} /> : fallback}
    </span>
    {status && <span className="av-dot" data-tone={status} aria-hidden="true" />}
  </div>;
}

export const symbols = {
  badge: { props: ["text"], View: ({ node, attrs }: NodeView) => <span {...attrs}>{text(node.props.text)}</span> },
  kbd: { props: ["keys"], View: ({ node, attrs }: NodeView) => <Keys keys={Array.isArray(node.props.keys) ? node.props.keys : []} attrs={attrs} /> },
  icon: { props: ["name"], View: ({ node, attrs }: NodeView) => <span {...attrs} aria-hidden={attrs["aria-label"] ? undefined : true}><Icon name={node.props.name} /></span> },
  avatar: { props: ["text", "seed", "size", "variant", "icon", "status", "blob"], View: Avatar },
} satisfies Renderers;
