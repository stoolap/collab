import type { Props } from "../engine";

const composerRoles: Readonly<Record<string, string>> = {
  "collab.view.editor": "composer", "collab.view.composer.bar": "bar", "collab.view.composer.model": "model", "collab.view.composer.effort": "effort",
  "collab.view.composer.extras": "extras", "collab.view.composer.actions": "actions", "collab.view.composer.exit": "exit", "collab.view.composer.crumb": "crumb",
  "collab.view.composer.attachments": "attachments", "collab.view.composer.fold-row": "fold-row", "collab.view.composer.usage": "usage", "collab.view.composer.rate": "rate",
  "collab.view.composer.suggestions": "suggestions",
};
const composerParts = new Set(["composer", "bar", "model", "rate", "effort", "usage", "extras", "actions", "exit", "crumb", "attachments", "fold-row", "suggestions"]);
const chatRoles: Readonly<Record<string, string>> = {
  "collab.view.user": "prompt", "collab.view.assistant": "reply", "collab.view.thinking": "thought", "collab.view.thinking.live": "thought", "collab.view.tool.spotlight": "note",
  "collab.view.working": "working", "collab.view.hud": "hud", "collab.view.queue": "queue", "collab.view.welcome": "welcome", "collab.view.status-block": "notice",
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
  return part(p.chatPart, chatParts, role.startsWith("collab.view.notice.") ? "notice" : Object.hasOwn(chatRoles, role) ? chatRoles[role] : undefined);
}

export const liveThought = (p: Props, chat = chatPart(p)) => chat === "thought" && (p.live === true || p.live === undefined && p.role === "collab.view.thinking.live");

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
