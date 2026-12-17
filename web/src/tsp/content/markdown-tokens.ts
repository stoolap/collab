import { Lexer, type Links, type MarkedOptions, type Token } from "marked";

const OPTIONS: MarkedOptions = { gfm: true };

export interface Split {
  source: string;
  tokens: Token[];
  links: Links;
  /** The tokens' raw text adds up to the source, so a later split may start at a token. */
  whole: boolean;
}

const rawLength = (ts: Token[]) => ts.reduce((n, t) => n + t.raw.length, 0);

/** Read a bold title paragraph. Reuse the parsed title as the body grows. */
export function thoughtTitle() {
  let previous: string | undefined;
  let title: string | undefined;
  return (source: string, live: boolean): string | undefined => {
    if (!source.startsWith("**")) return;
    const first = /^([^\r\n]*)(?:\r?\n[ \t]*\r?\n|\r?\n?$)/.exec(source)?.[1];
    const line = first?.trimEnd();
    if (line === undefined) return;
    // A streamed Markdown marker is not a paragraph until the first line settles.
    if (line.length < 4 || !line.endsWith("**")) return live && first === source && !line.includes("**", 2) ? "" : undefined;
    if (line !== previous) {
      previous = line;
      const tokens = Lexer.lexInline(line, OPTIONS);
      title = tokens.length === 1 && tokens[0].type === "strong" ? line : undefined;
    }
    return title;
  };
}

export const inlineTokens = (source: string) => Lexer.lexInline(source, OPTIONS);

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
      return { source, tokens: before.tokens.slice(0, last).concat(tail), links: before.links, whole: rawLength(tail) === rest.length };
    }
  }
  const tokens = Lexer.lex(source, OPTIONS);
  return { source, tokens, links: tokens.links, whole: rawLength(tokens) === source.length };
}

/** What a link's address is: a web or mail address the page may open, a path, or neither. */
export function linkKind(href: string): "web" | "path" | "none" {
  // eslint-disable-next-line no-control-regex
  const bare = href.replace(/[\u0000-\u0020\u007f]/g, "");
  if (/^(https?:|mailto:)/i.test(bare)) return "web";
  if (/^[a-z][a-z0-9+.-]*:/i.test(bare) || bare.startsWith("//") || bare === "") return "none";
  return "path";
}
