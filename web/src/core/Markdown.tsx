import { Lexer, type Links, type MarkedOptions, type Token, type Tokens } from "marked";
import { Fragment, memo, useRef, type ReactNode } from "react";
import { Code } from "./Code";

/*
 * A member's text as markdown. marked only splits it into tokens; this file turns them into React
 * elements, so no member text becomes HTML:
 * - raw HTML shows as text;
 * - an image is not loaded: its words and its address show as text;
 * - only an http(s) or mailto link is a link, in a new tab. Anything else (a path such as
 *   src/main.rs, //host, javascript:) is plain text, or with onOpen a button that hands the path on.
 * Text that grows (a reply while it streams) is split again only from its last block on; the
 * blocks before it keep their tokens and are not drawn again.
 */

const OPTIONS: MarkedOptions = { gfm: true };

/** What a link's address is: a web or mail address the page may open, a path, or neither. */
export function linkKind(href: string): "web" | "path" | "none" {
  // eslint-disable-next-line no-control-regex
  const bare = href.replace(/[\u0000-\u0020\u007f]/g, "");
  if (/^(https?:|mailto:)/i.test(bare)) return "web";
  if (/^[a-z][a-z0-9+.-]*:/i.test(bare) || bare.startsWith("//") || bare === "") return "none";
  return "path";
}

type Open = ((path: string) => void) | undefined;

function inline(tokens: Token[] | undefined, open: Open, key = ""): ReactNode[] {
  return (tokens ?? []).map((t, i) => {
    const k = key + i;
    switch (t.type) {
      case "strong": return <strong key={k}>{inline((t as Tokens.Strong).tokens, open, k)}</strong>;
      case "em": return <em key={k}>{inline((t as Tokens.Em).tokens, open, k)}</em>;
      case "del": return <del key={k}>{inline((t as Tokens.Del).tokens, open, k)}</del>;
      case "codespan": return <code key={k}>{(t as Tokens.Codespan).text}</code>;
      case "br": return <br key={k} />;
      case "link": {
        const l = t as Tokens.Link;
        const kids = inline(l.tokens, open, k);
        const kind = linkKind(l.href);
        if (kind === "web") return <a key={k} href={l.href} target="_blank" rel="noopener noreferrer">{kids}</a>;
        if (kind === "path" && open) return <button key={k} type="button" className="c-md-path" onClick={() => open(l.href)}>{kids}</button>;
        return <span key={k}>{kids}</span>;
      }
      case "image": {
        const im = t as Tokens.Image;
        return <span key={k} className="c-md-image">{im.text ? `${im.text} (${im.href})` : im.href}</span>;
      }
      case "text": {
        const x = t as Tokens.Text;
        return x.tokens ? <span key={k}>{inline(x.tokens, open, k)}</span> : <span key={k}>{x.text}</span>;
      }
      default: return <span key={k}>{t.raw}</span>; // html, escape and anything new: as written
    }
  });
}

function blockNode(t: Token, open: Open, k: string): ReactNode {
  switch (t.type) {
    case "space": return null;
    case "paragraph": return <p>{inline((t as Tokens.Paragraph).tokens, open, k)}</p>;
    case "heading": {
      const h = t as Tokens.Heading;
      const H = `h${Math.min(6, h.depth + 2)}` as "h3"; // a message's heading sits under the page's own
      return <H>{inline(h.tokens, open, k)}</H>;
    }
    case "code": {
      const c = t as Tokens.Code;
      return <Code code={c.text} label={c.lang || undefined} />;
    }
    case "blockquote": return <blockquote>{(t as Tokens.Blockquote).tokens.map((x, j) => <Fragment key={j}>{blockNode(x, open, k + "." + j)}</Fragment>)}</blockquote>;
    case "list": {
      const l = t as Tokens.List;
      const items = l.items.map((it, j) => <li key={j}>{it.tokens.map((x, n) => <Fragment key={n}>{blockNode(x, open, `${k}.${j}.${n}`)}</Fragment>)}</li>);
      return l.ordered ? <ol start={typeof l.start === "number" ? l.start : undefined}>{items}</ol> : <ul>{items}</ul>;
    }
    case "table": {
      const tb = t as Tokens.Table;
      return (
        <table>
          <thead><tr>{tb.header.map((c, j) => <th key={j}>{inline(c.tokens, open, k + "h" + j)}</th>)}</tr></thead>
          <tbody>{tb.rows.map((r, j) => <tr key={j}>{r.map((c, n) => <td key={n}>{inline(c.tokens, open, `${k}r${j}.${n}`)}</td>)}</tr>)}</tbody>
        </table>
      );
    }
    case "hr": return <hr />;
    case "text": {
      const x = t as Tokens.Text;
      return <span>{x.tokens ? inline(x.tokens, open, k) : x.text}</span>;
    }
    default: return <p>{t.raw}</p>; // html blocks: as written
  }
}

/*
 * Blocks are drawn in pages of PAGE. A page whose tokens are all the same objects as last time is
 * not drawn again, so a growing reply redraws its last page only, however long it is.
 */
const PAGE = 32;
const Page = memo(
  function Page({ tokens, open, base }: { tokens: Token[]; open: Open; base: number }) {
    return <>{tokens.map((t, i) => <Fragment key={base + i}>{blockNode(t, open, String(base + i))}</Fragment>)}</>;
  },
  (a, b) => a.open === b.open && a.base === b.base && a.tokens.length === b.tokens.length && a.tokens.every((t, i) => t === b.tokens[i]),
);

interface Split {
  source: string;
  tokens: Token[];
  links: Links;
  /** The tokens' raw text adds up to the source, so a later split may start at a token. */
  whole: boolean;
}

const rawLength = (ts: Token[]) => ts.reduce((n, t) => n + t.raw.length, 0);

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

/** Markdown text. `onOpen` makes a path link (src/main.rs) a button that hands the path on; without it a path is text. */
export function Markdown({ source, onOpen }: { source: string; onOpen?: (path: string) => void }) {
  const split = useRef<Split | undefined>(undefined);
  if (split.current?.source !== source) split.current = splitBlocks(source, split.current);
  const tokens = split.current.tokens;
  const pages = [];
  for (let base = 0; base < tokens.length; base += PAGE) pages.push(<Page key={base} base={base} open={onOpen} tokens={tokens.slice(base, base + PAGE)} />);
  return <div className="c-md">{pages}</div>;
}
