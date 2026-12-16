import { Lexer, type Token, type Tokens } from "marked";
import type { ReactNode } from "react";
import { Code } from "./Code";

/*
 * A member's text as markdown. marked only splits it into tokens; this file turns them into React
 * elements, so no member text becomes HTML: raw HTML shows as text, an image as its words, and a
 * link only keeps an http(s), mailto or relative address.
 */

/** The address a link may keep, or null. Control characters and spaces are dropped first ("java\tscript:"). */
export function safeHref(href: string): string | null {
  // eslint-disable-next-line no-control-regex
  const bare = href.replace(/[\u0000-\u0020\u007f]/g, "");
  if (/^(https?:|mailto:)/i.test(bare)) return href;
  if (/^[a-z][a-z0-9+.-]*:/i.test(bare)) return null;
  if (bare.startsWith("//")) return null;
  return href;
}

function inline(tokens: Token[] | undefined, key = ""): ReactNode[] {
  return (tokens ?? []).map((t, i) => {
    const k = key + i;
    switch (t.type) {
      case "strong": return <strong key={k}>{inline((t as Tokens.Strong).tokens, k)}</strong>;
      case "em": return <em key={k}>{inline((t as Tokens.Em).tokens, k)}</em>;
      case "del": return <del key={k}>{inline((t as Tokens.Del).tokens, k)}</del>;
      case "codespan": return <code key={k}>{(t as Tokens.Codespan).text}</code>;
      case "br": return <br key={k} />;
      case "link": {
        const l = t as Tokens.Link;
        const href = safeHref(l.href);
        const kids = inline(l.tokens, k);
        return href ? <a key={k} href={href} target="_blank" rel="noopener noreferrer">{kids}</a> : <span key={k}>{kids}</span>;
      }
      case "image": return <span key={k} className="c-md-image">{(t as Tokens.Image).text || "image"}</span>;
      case "text": {
        const x = t as Tokens.Text;
        return x.tokens ? <span key={k}>{inline(x.tokens, k)}</span> : <span key={k}>{x.text}</span>;
      }
      default: return <span key={k}>{t.raw}</span>; // html, escape and anything new: as written
    }
  });
}

function block(tokens: Token[], key = ""): ReactNode[] {
  return tokens.map((t, i) => {
    const k = key + i;
    switch (t.type) {
      case "space": return null;
      case "paragraph": return <p key={k}>{inline((t as Tokens.Paragraph).tokens, k)}</p>;
      case "heading": {
        const h = t as Tokens.Heading;
        const H = `h${Math.min(6, h.depth + 2)}` as "h3"; // a message's heading sits under the page's own
        return <H key={k}>{inline(h.tokens, k)}</H>;
      }
      case "code": {
        const c = t as Tokens.Code;
        return <Code key={k} code={c.text} label={c.lang || undefined} />;
      }
      case "blockquote": return <blockquote key={k}>{block((t as Tokens.Blockquote).tokens, k)}</blockquote>;
      case "list": {
        const l = t as Tokens.List;
        const items = l.items.map((it, j) => <li key={j}>{block(it.tokens, k + "." + j)}</li>);
        return l.ordered ? <ol key={k} start={typeof l.start === "number" ? l.start : undefined}>{items}</ol> : <ul key={k}>{items}</ul>;
      }
      case "table": {
        const tb = t as Tokens.Table;
        return (
          <table key={k}>
            <thead><tr>{tb.header.map((c, j) => <th key={j}>{inline(c.tokens, k + "h" + j)}</th>)}</tr></thead>
            <tbody>{tb.rows.map((r, j) => <tr key={j}>{r.map((c, n) => <td key={n}>{inline(c.tokens, `${k}r${j}.${n}`)}</td>)}</tr>)}</tbody>
          </table>
        );
      }
      case "hr": return <hr key={k} />;
      case "text": {
        const x = t as Tokens.Text;
        return <span key={k}>{x.tokens ? inline(x.tokens, k) : x.text}</span>;
      }
      default: return <p key={k}>{t.raw}</p>; // html blocks: as written
    }
  });
}

export function Markdown({ source }: { source: string }) {
  return <div className="c-md">{block(Lexer.lex(source, { gfm: true }))}</div>;
}
