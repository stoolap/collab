import type { CSSProperties, ReactNode } from "react";
import { useBlob } from "../content/blobs";
import { classes, pick, text, type NodeAttrs, type NodeView, type Renderers } from "../common";

// Web drawings, not Tern assets. Use a 16 × 16 grid and the surrounding ink.
const paths: Record<string, string> = {
  bell: "M3 11h10l-1-2V6a4 4 0 0 0-8 0v3z M7 14h2",
  bold: "M5 13V3h3.7a2.5 2.5 0 0 1 0 5H5m3.7 0a2.5 2.5 0 0 1 0 5H5",
  brain: "M8 2v12 M8 3c-4-3-6 1-5 3-3 2-1 6 1 6 0 3 4 3 4 1 M8 3c4-3 6 1 5 3 3 2 1 6-1 6 0 3-4 3-4 1 M3 6l3 1 M13 6l-3 1",
  branch: "M4 6v4 M5.5 8h3a3 3 0 0 0 3-3 M4 3a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3 M4 10a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3 M11.5 2a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3",
  check: "m2.5 8 3.5 3.5L13.5 4",
  chev: "m4 6 4 4 4-4",
  clock: "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0 M8 4.5V8l2.5 1.5",
  copy: "M6 6h7v8H6z M10 4V2H2v8h2",
  cpu: "M4 4h8v8H4z M6 6h4v4H6z M6 2v2 M10 2v2 M6 12v2 M10 12v2 M2 6h2 M2 10h2 M12 6h2 M12 10h2",
  "corner-down-right": "M3 3v4a3 3 0 0 0 3 3h7 M10 7l3 3-3 3",
  eye: "M1 8s2.8-4.5 7-4.5S15 8 15 8s-2.8 4.5-7 4.5S1 8 1 8z M10 8a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
  file: "M3.5 2h5.6l3.4 3.5V14h-9z M9 2.5V6h3.5",
  folder: "M1.5 4h5l2 2h6v7h-13z",
  gauge: "M2 11a6 6 0 1 1 12 0 M8 10l3-4 M7 13h2",
  history: "M2 4v4h4 M2 8a6 6 0 1 1 1.5 4 M8 4.5V8l2 1.5",
  inbox: "M1.5 9 4 3h8l2.5 6v4h-13z M1.5 9H5l1 2h4l1-2h3.5",
  info: "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0 M8 8v3 M8 5h.01",
  italic: "M7.5 3h5 M3.5 13h5 M10 3 6 13",
  keyboard: "M1 4h14v8H1z M3 6.5h.01 M5.5 6.5h.01 M8 6.5h.01 M10.5 6.5h.01 M13 6.5h.01 M3 9.5h.01 M6 9.5h4 M13 9.5h.01",
  link: "m6 10 4-4 M4.9 7.5 2.8 9.6a2.5 2.5 0 0 0 3.6 3.6l2.1-2.1m2.6-2.6 2.1-2.1a2.5 2.5 0 0 0-3.6-3.6L7.5 4.9",
  list: "M2 4h.01 M2 8h.01 M2 12h.01 M5 4h9 M5 8h9 M5 12h9",
  "list-checks": "m1.5 4 1 1L5 2.5 M1.5 9l1 1L5 7.5 M7 4h7 M7 9h7 M7 13h7",
  message: "M2 3h12v8H7l-4 3v-3H2z",
  open: "M4.5 11.5 11.5 4.5 M6 4.5h5.5V10",
  repeat: "M3 7V6a2 2 0 0 1 2-2h8m-2.5-2.5L13 4l-2.5 2.5 M13 9v1a2 2 0 0 1-2 2H3m2.5-2.5L3 12l2.5 2.5",
  search: "M11 6.5a4.5 4.5 0 1 1-9 0 4.5 4.5 0 1 1 9 0 M10 10l4 4",
  send: "m2 7 12-5-4 12-3-5-5-2z M7 9l7-7",
  server: "M2 2h12v5H2z M2 9h12v5H2z M4 4.5h.01 M4 11.5h.01",
  sliders: "M2 4h12 M6 2v4 M2 8h12 M10 6v4 M2 12h12 M5 10v4",
  sparkle: "M7 2q0 5 5 5-5 0-5 5 0-5-5-5 5 0 5-5 M13 10v4 M11 12h4",
  square: "M3.5 3.5h9v9h-9z",
  terminal: "M1.5 3h13v10h-13z M4 6l2 2-2 2 M8 10h3.5",
  user: "M10.5 5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0 M3 13v-1a5 3 0 0 1 10 0v1z",
  users: "M9 5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0 M2 13v-1a4.5 3 0 0 1 9 0v1z M11 3a2 2 0 0 1 0 4 M12 9q3 1 3 3v1",
  warn: "M8 2 15 13H1z M8 6v3 M8 11h.01",
  x: "m4 4 8 8 M12 4l-8 8",
  "x-circle": "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0 M6 6l4 4 M10 6l-4 4",
};
const aliases: Record<string, string> = {
  success: "check", done: "check", error: "x", failed: "x", warning: "warn", pending: "clock", time: "clock",
  "git-branch": "branch", git: "branch", host: "server", agent: "user", agents: "user", session: "history",
  bash: "terminal", shell: "terminal", settings: "sliders", interaction: "keyboard", memory: "brain", sparkles: "sparkle",
  thinking: "sparkle", model: "sparkle", advisor: "sparkle", tasks: "list", plan: "list", path: "folder", providers: "server",
};
function iconPath(value: unknown) {
  const name = text(value)?.split(".").pop();
  if (!name) return;
  const id = Object.hasOwn(aliases, name) ? aliases[name] : name;
  return Object.hasOwn(paths, id) ? paths[id] : undefined;
}
function Glyph({ path }: { path: string }) {
  return <svg className="ico" aria-hidden="true" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.35" strokeLinecap="round" strokeLinejoin="round"><path d={path} /></svg>;
}

/** An inline decorative icon, without a TSP node wrapper. */
export function Icon({ name }: { name: unknown }) {
  const path = iconPath(name);
  return path ? <Glyph path={path} /> : null;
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

function Avatar({ node: { props: p }, attrs }: NodeView) {
  const name = text(p.text) ?? "";
  const label = attrs.title ?? name;
  const initials = [...name].filter(c => !/\s/u.test(c)).slice(0, 2).join("");
  const square = p.variant === "square";
  const logo = iconPath(p.icon);
  const blank = !initials && !logo;
  const fallback = logo || blank ? <Glyph path={logo ?? paths.user!} /> : square ? initials : initials.toUpperCase();
  let hash = 0;
  for (const char of text(p.seed) ?? name) hash = Math.imul(hash, 31) + char.codePointAt(0)! | 0;
  const status = pick(p.status, ["neutral", "accent", "info", "success", "warning", "error", "pending", "muted", "user"]);
  return <div {...attrs} className={classes(attrs.className, square ? "square" : "circle", `s-${pick(p.size, ["xs", "sm", "md", "lg"]) ?? "md"}`, !!logo && "logo", blank && "blank")}
    role="img" aria-label={attrs["aria-label"] ?? (label || "Avatar")} title={label || undefined}>
    <span className="av-face" aria-hidden="true" style={{ "--av-h": (hash >>> 0) % 360 } as CSSProperties}>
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
