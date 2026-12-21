import { Lexer, walkTokens, type Links, type MarkedOptions, type Token, type Tokens } from "marked";

// An attachment mention is one text token: a path with `<…>` or `_` in it must not split into HTML or emphasis.
const mention = String.raw`\[image: ([^\r\n]+?) \(open it with [^\r\n)]+\)\]`;
const mentionAtStart = new RegExp(`^${mention}`, "i");
function imageMention(src: string): Tokens.Text | undefined {
  const found = mentionAtStart.exec(src);
  if (found && isImagePath(found[1])) return { type: "text", raw: found[0], text: found[0] };
}

const OPTIONS: MarkedOptions = {
  gfm: true,
  extensions: { renderers: {}, childTokens: {}, inline: [imageMention], startInline: [src => src.search(/\[image: /i)] },
};

export interface Split {
  source: string;
  tokens: Token[];
  links: Links;
  /** Number of leading tokens kept from the previous split. */
  kept: number;
  /** The tokens' raw text adds up to the source, so a later split may start at a token. */
  whole: boolean;
}

const rawLength = (ts: Token[]) => ts.reduce((n, t) => n + t.raw.length, 0);

export function hasHtmlTokens(tokens: Token[]) {
  let html = false;
  walkTokens(tokens, token => { if (token.type === "html") html = true; });
  return html;
}

export function headingSlug(text: string) {
  return text.toLowerCase().replace(/[\p{P}\p{S}]/gu, char => char === "-" || char === "_" ? char : "").trim().replace(/\s/g, "-");
}

/**
 * Splits text into blocks; when the text only grew, it splits again from the last block on and keeps
 * the rest. A link definition ([r]: url) changes how blocks before it read, so text from the last
 * block on with one in it (any "]:") is split again whole.
 */
export function splitBlocks(source: string, before?: Split): Split {
  if (before?.whole && before.tokens.length > 1 && source.startsWith(before.source)) {
    let last = before.tokens.length - 1;
    if (before.tokens[last].type === "space") last--;
    const start = before.source.length - rawLength(before.tokens.slice(last));
    const rest = source.slice(start);
    if (last > 0 && !rest.includes("]:")) {
      const lexer = new Lexer(OPTIONS);
      Object.assign(lexer.tokens.links, before.links);
      const tail = lexer.lex(rest);
      return { source, tokens: before.tokens.slice(0, last).concat(tail), links: before.links, kept: last, whole: rawLength(tail) === rest.length };
    }
  }
  const tokens = Lexer.lex(source, OPTIONS);
  return { source, tokens, links: tokens.links, kept: 0, whole: rawLength(tokens) === source.length };
}

type ThoughtRange = { start: number; end: number; title?: Tokens.Strong; pending?: boolean };
export type ThoughtBlock = ThoughtRange & { parts: Token[] };
export type ThoughtSplit = { split: Split; steps: ThoughtBlock[] };

/** The block before `parts[i]`, past blank lines and link definitions. */
function blockBefore(parts: Token[], i: number) {
  while (--i >= 0) if (parts[i].type !== "space" && parts[i].type !== "def") return parts[i];
}

/**
 * Split at a top-level paragraph that consists of one strong token (a title), and, as Tern does, at each
 * paragraph before the first title, unless it follows a list: a list and the paragraph after it are one step.
 */
export function thoughtBlocks(source: string, live: boolean, previous?: ThoughtSplit): ThoughtSplit {
  const split = previous?.split.source === source ? previous.split : splitBlocks(source, previous?.split);
  const parts = split.tokens;
  const steps: ThoughtBlock[] = [];
  let step: ThoughtRange | undefined;
  const finish = () => { if (step) steps.push({ ...step, parts: parts.slice(step.start, step.end) }); };
  // Revisit the last block if only the live flag changed; an unfinished heading may now be prose.
  const kept = split === previous?.split ? Math.max(0, parts.length - 1) : split.kept;
  if (previous && kept) {
    for (const old of previous.steps) {
      if ((old.title || old.pending ? old.start - 1 : old.start) >= kept) break;
      if (old.start === old.end && !old.title && !old.pending) continue;
      steps.push(old);
    }
    const last = steps.pop();
    if (last) step = { start: last.start, end: Math.min(last.end, kept), title: last.title, pending: last.pending };
  }
  for (let i = kept; i < parts.length; i++) {
    const part = parts[i];
    if (part.type === "space" || part.type === "def") continue;
    const tokens = part.type === "paragraph" ? (part as Tokens.Paragraph).tokens : undefined;
    const title = tokens?.length === 1 && tokens[0].type === "strong" ? tokens[0] as Tokens.Strong : undefined;
    // Do not draw a partially streamed title as literal Markdown punctuation.
    const pending = !title && live && i === parts.length - 1 && tokens?.length === 1 && tokens[0].type === "text" &&
      /^\*{1,2}(?:[^\s*][^\r\n]*)?$/.test(part.raw) && !part.raw.includes("**", 2);
    const plain = !!step && !step.title && !step.pending && part.type === "paragraph" && blockBefore(parts, i)?.type !== "list";
    if (!step || title || pending || plain) {
      finish();
      step = { start: title || pending ? i + 1 : i, end: i + 1, title, pending };
    } else step.end = i + 1;
  }
  finish();
  if (!steps.length) steps.push({ start: 0, end: 0, parts: [] });
  return { split, steps };
}

/** What a link's address is: a web or mail address the page may open, a path, or neither. */
export function linkKind(href: string): "web" | "path" | "none" {
  // eslint-disable-next-line no-control-regex
  const bare = href.replace(/[\u0000-\u0020\u007f]/g, "");
  if (/^(https?:|mailto:)/i.test(bare)) return "web";
  if (/^[a-z][a-z0-9+.-]*:/i.test(bare) || bare.startsWith("//") || bare === "") return "none";
  return "path";
}

const imageStart = /^(?:\/(?!\/)|~\/|[a-z]:[/\\])/i;
const imageEnd = /\.(?:png|jpe?g|gif|webp)$/i;
const nearbyImage = /\.(?:png|jpe?g|gif|webp)/i;
const pathInText = new RegExp(String.raw`${mention}|(^|[\s([{"'])(\/(?!\/)[^\s<>"'()[\]]+?|~\/[^\s<>"'()[\]]+?|[a-z]:[/\\][^\s<>"'()[\]]+?)\.(png|jpe?g|gif|webp)(?=$|[\s),!?;:\]}"']|\.(?!\w))`, "gi");

export const isImagePath = (value: string) => imageStart.test(value) && imageEnd.test(value) && !/[\r\n\t]/.test(value);

/** Keep the exact spelling and range, including spaces in an attachment's path. */
export function imagePaths(value: string): { at: number; path: string }[] | undefined {
  if (!nearbyImage.test(value)) return;
  let paths: { at: number; path: string }[] | undefined;
  for (const match of value.matchAll(pathInText)) {
    const path = match[1] ?? `${match[3]}.${match[4]}`;
    if (!isImagePath(path)) continue;
    (paths ??= []).push({ at: match.index + (match[1] === undefined ? match[2].length : "[image: ".length), path });
  }
  return paths;
}
