import type { Props } from "../engine";

const composerRoles: Readonly<Record<string, string>> = {
  "omp.editor": "composer", "omp.composer.bar": "bar", "omp.composer.model": "model", "omp.composer.effort": "effort",
  "omp.composer.extras": "extras", "omp.composer.actions": "actions", "omp.composer.exit": "exit", "omp.composer.crumb": "crumb",
  "omp.composer.attachments": "attachments", "omp.composer.fold-row": "fold-row", "omp.composer.usage": "usage", "omp.composer.rate": "rate",
};
const composerParts = new Set(["composer", "bar", "model", "rate", "effort", "usage", "extras", "actions", "exit", "crumb", "attachments", "fold-row"]);
const chatRoles: Readonly<Record<string, string>> = {
  "omp.user": "prompt", "omp.assistant": "reply", "omp.thinking": "thought", "omp.thinking.live": "thought", "omp.tool.spotlight": "note",
  "omp.working": "working", "omp.hud": "hud", "omp.queue": "queue", "omp.welcome": "welcome", "omp.status-block": "notice",
};
const chatParts = new Set(["prompt", "reply", "thought", "note", "working", "hud", "queue", "welcome", "notice"]);
const noParts = {};

export const partProps = ["composerPart", "chatPart", "markdown", "foldUnfocused", "folded", "responsive", "hostChips", "stay", "ask", "live", "interrupted"] as const;

function part(explicit: unknown, known: ReadonlySet<string>, fallback: string | undefined) {
  if (explicit === undefined) return fallback;
  return typeof explicit === "string" && known.has(explicit) ? explicit : undefined;
}

export function chatPart(p: Props) {
  const role = typeof p.role === "string" ? p.role : "";
  return part(p.chatPart, chatParts, role.startsWith("omp.notice.") ? "notice" : Object.hasOwn(chatRoles, role) ? chatRoles[role] : undefined);
}

export const liveThought = (p: Props, chat = chatPart(p)) => chat === "thought" && (p.live === true || p.live === undefined && p.role === "omp.thinking.live");

export function composerPart(p: Props) {
  const role = typeof p.role === "string" ? p.role : "";
  return part(p.composerPart, composerParts, Object.hasOwn(composerRoles, role) ? composerRoles[role] : undefined);
}

export function partsFor(p: Props) {
  const composer = composerPart(p);
  const chat = chatPart(p);
  if (!composer && !chat) return noParts;
  const hostChips = composer === "bar" && Array.isArray(p.hostChips) ? p.hostChips.filter(v => v === "place" || v === "git" || v === "pull").join(" ") : undefined;
  return {
    "data-composer-part": composer,
    "data-composer-folded": composer === "composer" && p.folded === true ? true : undefined,
    "data-composer-ask": composer === "composer" && p.ask === true ? true : undefined,
    "data-composer-stay": composer === "composer" && p.stay === true ? true : undefined,
    "data-composer-host-chips": hostChips,
    "data-chat-part": chat,
    "data-live": chat !== undefined && liveThought(p, chat) ? true : undefined,
    "data-interrupted": chat === "reply" && p.interrupted === true ? true : undefined,
  };
}
