import { createElement, type CSSProperties, type ReactNode } from "react";
import {
  Activity03Icon, AiMagicIcon, Alert02Icon, ArrowDown01Icon, ArrowLeft01Icon, ArrowLeft02Icon, ArrowMoveDownRightIcon, ArrowRight01Icon, ArrowTurnBackwardIcon,
  ArrowUp01Icon, ArrowUpRight01Icon, BracesIcon, Brain02Icon, BubbleChatIcon, Cancel01Icon, CancelCircleIcon, CheckListIcon, CheckmarkCircle03Icon,
  ChipIcon, CircleDotIcon, Clock01Icon, CornerUpRightIcon, ComputerTerminal01Icon, Copy01Icon, DarkModeIcon, DashboardSpeed01Icon, DashboardSpeed02Icon, Download01Icon,
  File01Icon, File02Icon, FileAudioIcon, FileImageIcon, FileLockedIcon, FileManagementIcon, FilePlusIcon, FileScriptIcon,
  FileTerminalIcon, FileVideoIcon, FileZipIcon, FilterIcon, FilterRemoveIcon, Folder01Icon, FolderOpenIcon, GitBranchIcon, GitCommitIcon, GitCompareIcon,
  GitMergeIcon, GitPullRequestIcon, Globe02Icon, HelpCircleIcon, HistoryIcon, Image01Icon, InboxIcon, InformationCircleIcon, KeyboardIcon, LayoutTwoColumnIcon,
  LeftToRightListBulletIcon, Link04Icon, MessagesSquareIcon, MinusSignIcon, Moon02Icon, MoreHorizontalIcon, Note01Icon, Notification03Icon, NotificationOff03Icon, PanelLeftCloseIcon, PanelLeftOpenIcon, PauseIcon, PencilEdit01Icon, PencilEdit02Icon, Plug01Icon,
  PlusSignIcon, PythonIcon, RepeatIcon, Search01Icon, SentIcon, ServerIcon, Settings01Icon, SidebarRightIcon, SlidersHorizontalIcon, SourceCodeIcon,
  SparklesIcon, SquareLock02Icon, StarIcon, StopIcon, Sun03Icon, TapeMeasureIcon, TerminalIcon, TextAlignJustifyCenterIcon, TextBoldIcon, TextItalicIcon, Tick02Icon,
  UserGroupIcon, UserIcon, ViewIcon, Wifi01Icon, WifiOff01Icon, ZapIcon,
} from "@hugeicons/core-free-icons";
import { useBlob } from "../content/blobs";
import { classes, pick, text, type NodeAttrs, type NodeView, type Renderers } from "../common";

// Keep the accepted names and aliases explicit so the bundle only carries these icons.
const icons: Record<string, typeof Activity03Icon> = {
  activity: Activity03Icon, "arrow-left": ArrowLeft02Icon, braces: BracesIcon, "file-plus": FilePlusIcon, "file-text": File02Icon, globe: Globe02Icon,
  "file-archive": FileZipIcon, "file-code": FileScriptIcon, "file-cog": FileManagementIcon, "file-image": FileImageIcon, "file-lock": FileLockedIcon,
  "file-music": FileAudioIcon, "file-play": FileVideoIcon, "file-terminal": FileTerminalIcon,
  plug: Plug01Icon, python: PythonIcon, "square-terminal": ComputerTerminal01Icon, zap: ZapIcon,
  bell: Notification03Icon, "bell-off": NotificationOff03Icon, bold: TextBoldIcon, brain: Brain02Icon, branch: GitBranchIcon, check: Tick02Icon,
  "check-circle": CheckmarkCircle03Icon,
  "dark-mode": DarkModeIcon, "sun-03": Sun03Icon, "moon-02": Moon02Icon,
  chev: ArrowDown01Icon, "chevron-down": ArrowDown01Icon, "chevron-left": ArrowLeft01Icon, "chevron-right": ArrowRight01Icon, "chevron-up": ArrowUp01Icon,
  "circle-dot": CircleDotIcon, clock: Clock01Icon, code: SourceCodeIcon, columns: LayoutTwoColumnIcon, commit: GitCommitIcon, copy: Copy01Icon, cpu: ChipIcon,
  "corner-down-right": ArrowMoveDownRightIcon, diff: GitCompareIcon, download: Download01Icon, eye: ViewIcon, file: File01Icon, folder: Folder01Icon,
  "folder-open": FolderOpenIcon, funnel: FilterIcon, "funnel-x": FilterRemoveIcon,
  gauge: DashboardSpeed01Icon, "git-branch": GitBranchIcon, "git-commit": GitCommitIcon, "git-merge": GitMergeIcon, "git-pull-request": GitPullRequestIcon,
  help: HelpCircleIcon, history: HistoryIcon, image: Image01Icon, inbox: InboxIcon, info: InformationCircleIcon, italic: TextItalicIcon,
  lines: TextAlignJustifyCenterIcon, link: Link04Icon, list: LeftToRightListBulletIcon, "list-checks": CheckListIcon,
  lock: SquareLock02Icon, message: BubbleChatIcon, minus: MinusSignIcon, "more-horizontal": MoreHorizontalIcon, note: Note01Icon, open: ArrowUpRight01Icon,
  // Hugeicons names these for the panel state, not for the arrow direction.
  "rail-expand": PanelLeftCloseIcon, "rail-collapse": PanelLeftOpenIcon, "panel-right": SidebarRightIcon,
  "rail-messages": MessagesSquareIcon, "rail-tape": TapeMeasureIcon, "rail-usage": DashboardSpeed02Icon,
  pause: PauseIcon, pen: PencilEdit01Icon, "pencil-edit": PencilEdit02Icon, plus: PlusSignIcon, repeat: RepeatIcon, reply: ArrowTurnBackwardIcon, search: Search01Icon, undo: ArrowTurnBackwardIcon,
  send: SentIcon, server: ServerIcon, settings: Settings01Icon, sliders: SlidersHorizontalIcon, sparkle: SparklesIcon, sparkles: SparklesIcon, star: StarIcon,
  square: StopIcon, steer: CornerUpRightIcon, steering: CornerUpRightIcon, terminal: TerminalIcon, user: UserIcon, users: UserGroupIcon, warn: Alert02Icon,
  wifi: Wifi01Icon, "wifi-off": WifiOff01Icon, x: Cancel01Icon, "x-circle": CancelCircleIcon,
  success: Tick02Icon, done: Tick02Icon, error: Cancel01Icon, failed: Cancel01Icon, warning: Alert02Icon, pending: Clock01Icon, time: Clock01Icon,
  git: GitBranchIcon, host: ServerIcon, agent: UserIcon, agents: UserIcon, session: HistoryIcon, bash: TerminalIcon, shell: TerminalIcon,
  interaction: KeyboardIcon, memory: Brain02Icon, thinking: SparklesIcon, model: SparklesIcon, advisor: SparklesIcon,
  tasks: LeftToRightListBulletIcon, plan: LeftToRightListBulletIcon, path: Folder01Icon, providers: ServerIcon,
};
// React elements are immutable. Aliases and separate surfaces can share the same drawing.
const drawGlyph = (nodes: typeof Activity03Icon) =>
  <svg className="ico" aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth="1.75">
    {nodes.map(([tag, { stroke, strokeWidth, ...attrs }], key) => createElement(tag, { ...attrs, key }))}
  </svg>;
const glyphs = new Map([...new Set(Object.values(icons))].map(nodes => [nodes, drawGlyph(nodes)]));
export const suggestionMagic = drawGlyph(AiMagicIcon);

// Model providers' marks, filled in their brands' colors (OpenAI's in the text color).
// Claude and OpenAI: Simple Icons 16.41.0 (CC0); Google: the "G" of Google's sign-in branding.
const brand = (paths: [fill: string, d: string][]) =>
  <svg className="ico brand" aria-hidden="true" width="16" height="16" viewBox="0 0 24 24">
    {paths.map(([fill, d]) => <path key={d} fill={fill} d={d} />)}
  </svg>;
const providers: Record<string, ReactNode> = {
  anthropic: brand([["#D97757", "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z"]]),
  openai: brand([["currentColor", "M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z"]]),
  google: brand([
    ["#EA4335", "M12 4.75c1.77 0 3.355.61 4.605 1.8l3.425-3.425C17.95 1.19 15.235 0 12 0 7.31 0 3.255 2.69 1.28 6.61l3.99 3.095C6.215 6.86 8.87 4.75 12 4.75z"],
    ["#4285F4", "M23.49 12.275c0-.785-.075-1.545-.19-2.275H12v4.51h6.47c-.29 1.48-1.13 2.74-2.39 3.59l3.865 3c2.255-2.09 3.545-5.18 3.545-8.825z"],
    ["#FBBC05", "M5.265 14.295c-.24-.725-.38-1.495-.38-2.295s.135-1.57.38-2.295L1.275 6.61C.46 8.23 0 10.06 0 12s.46 3.77 1.28 5.39l3.985-3.095z"],
    ["#34A853", "M12 24c3.24 0 5.965-1.065 7.945-2.905l-3.865-3c-1.075.725-2.46 1.15-4.08 1.15-3.13 0-5.785-2.11-6.735-4.955L1.275 17.385C3.255 21.31 7.31 24 12 24z"],
  ]),
};

/** An inline decorative icon, without a TSP node wrapper. */
export function Icon({ name: value }: { name: unknown }) {
  const key = text(value);
  // `provider:<id>` names a model provider by its id as is, as Tern does: other characters than letters and digits become `-`.
  if (key?.startsWith("provider") && (key[8] === ":" || key[8] === "-")) {
    let id = key.slice(9);
    if (!Object.hasOwn(providers, id)) id = id.toLowerCase().replace(/[^a-z0-9]/g, "-");
    return Object.hasOwn(providers, id) ? providers[id] : null;
  }
  const name = key?.slice(key.lastIndexOf(".") + 1);
  return name && Object.hasOwn(icons, name) ? glyphs.get(icons[name]) ?? null : null;
}

export function AwardStar({ className, label }: { className?: string; label?: string }) {
  return <span className={className ? `cb-award-star ${className}` : "cb-award-star"}
    role={label ? "img" : undefined} aria-label={label} aria-hidden={label ? undefined : true}><Icon name="star" /></span>;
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

export function KeyChord({ keys, tip = keys }: { keys: string; tip?: string }) {
  return <span className="kbd" title="" data-tip={tip} aria-description={tip}>{caps(keys).map(([cap]) => cap).join("")}</span>;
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
  return seedHash(seed) % 360;
}
function seedHash(seed: string) {
  let hash = 0x811c9dc5;
  for (let i = 0; i < seed.length; i++) {
    const c = seed.codePointAt(i)!;
    if (c < 0x80) hash = fnv(hash, c);
    else if (c < 0x800) hash = fnv(fnv(hash, 0xc0 | c >> 6), 0x80 | c & 63);
    else if (c < 0x10000) hash = fnv(fnv(fnv(hash, 0xe0 | c >> 12), 0x80 | c >> 6 & 63), 0x80 | c & 63);
    else hash = fnv(fnv(fnv(fnv(hash, 0xf0 | c >> 18), 0x80 | c >> 12 & 63), 0x80 | c >> 6 & 63), 0x80 | c & 63), i++;
  }
  return hash >>> 0;
}
const fnv = (hash: number, byte: number) => Math.imul(hash ^ byte, 0x01000193);

type PixelFace = { palette: number; grid: ReactNode };
const pixelFaces = new Map<string, PixelFace>();
function pixelFace(seed: string): PixelFace {
  const cached = pixelFaces.get(seed);
  if (cached) return cached;
  const hash = seedHash(seed);
  let bits = hash;
  // Three bits per row: two mirrored pairs and the center cell.
  for (;;) {
    let filled = 0;
    for (let y = 0; y < 15; y += 3) {
      filled += 2 * ((bits >> y & 1) + (bits >> (y + 1) & 1)) + (bits >> (y + 2) & 1);
    }
    if (filled >= 9 && filled <= 16) break;
    bits = Math.imul(bits, 1664525) + 1013904223;
  }
  let path = "";
  for (let y = 0; y < 5; y++) {
    for (let x = 0; x < 5; x++) {
      if (bits >> (3 * y + Math.min(x, 4 - x)) & 1) path += `M${x} ${y}h1v1h-1z`;
    }
  }
  const face = {
    palette: hash % 10,
    grid: <svg className="av-pixel-grid" viewBox="0 0 5 5" shapeRendering="crispEdges"><path d={path} fill="currentColor" /></svg>,
  };
  pixelFaces.set(seed, face);
  return face;
}

const paletteIndex = (index: unknown, fallback: number) =>
  typeof index === "number" && Number.isInteger(index) && index >= 0 && index < 10 ? index : fallback;

/** A member mark beside its visible name in a list or picker. */
export function pixelMark(mark: Record<string, unknown>, className?: string) {
  const seed = text(mark.seed);
  if (mark.variant !== "pixel" || !seed || mark.icon || mark.blob) return null;
  const face = pixelFace(seed);
  return <span className={classes(className, "av-pixel av-pixel-mark")} aria-hidden="true"
    data-avatar-palette={paletteIndex(mark.palette, face.palette)}>{face.grid}</span>;
}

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
  const seed = text(p.seed);
  const pixel = p.variant === "pixel" && seed && name.trim() && !p.icon && typeof p.blob !== "string" ? pixelFace(seed) : undefined;
  const initials = pixel ? "" : initialsOf(name);
  const square = p.variant === "square";
  const logo = Icon({ name: p.icon });
  const blank = !pixel && !initials && !logo;
  const fallback = logo ?? (blank ? glyphs.get(UserIcon) : square ? initials : initials.toUpperCase());
  const status = pick(p.status, ["neutral", "accent", "info", "success", "warning", "error", "pending", "muted", "user"]);
  return <div {...attrs} className={classes(attrs.className, square ? "square" : "circle", `s-${pick(p.size, ["xs", "sm", "md", "lg"]) ?? "md"}`, !!logo && "logo", blank && "blank")}
    role="img" aria-label={attrs["aria-label"] ?? (label || "Avatar")} title={label || undefined}>
    {pixel ? <span className="av-face av-pixel" aria-hidden="true" data-avatar-palette={paletteIndex(p.palette, pixel.palette)}>{pixel.grid}</span>
    : <span className="av-face" aria-hidden="true" style={faceStyle(seed ?? name)}>
      {typeof p.blob === "string" ? <AvatarPicture id={p.blob} fallback={fallback} /> : fallback}
    </span>}
    {status && <span className="av-dot" data-tone={status} aria-hidden="true" />}
  </div>;
}

export const symbols = {
  badge: { props: ["text"], View: ({ node, attrs }: NodeView) => <span {...attrs}>{text(node.props.text)}</span> },
  kbd: { props: ["keys"], View: ({ node, attrs }: NodeView) => <Keys keys={Array.isArray(node.props.keys) ? node.props.keys : []} attrs={attrs} /> },
  icon: { props: ["name"], View: ({ node, attrs }: NodeView) => <span {...attrs} aria-hidden={attrs["aria-label"] ? undefined : true}><Icon name={node.props.name} /></span> },
  avatar: { props: ["text", "seed", "size", "variant", "icon", "status", "blob", "palette"], View: Avatar },
} satisfies Renderers;
