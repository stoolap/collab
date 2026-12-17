import type { Token, Tokens } from "marked";
import { Fragment, memo, useEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { splitBlocks, type Split } from "../content/markdown-tokens";
import { classes, ownClick, text, type NodeView } from "../common";
import { HighlightedFence } from "../content/highlight";
import { ProseLink } from "./text";

function inline(tokens?: Token[]): ReactNode {
  return tokens?.map((part, i) => <Fragment key={i}>{phrase(part)}</Fragment>);
}

export const MarkdownTitle = memo(function MarkdownTitle({ title }: { title: Tokens.Strong }) {
  return phrase(title);
});

function phrase(part: Token): ReactNode {
  switch (part.type) {
    case "strong": return <strong>{inline((part as Tokens.Strong).tokens)}</strong>;
    case "em": return <em>{inline((part as Tokens.Em).tokens)}</em>;
    case "del": return <del>{inline((part as Tokens.Del).tokens)}</del>;
    case "codespan": return <code>{(part as Tokens.Codespan).text}</code>;
    case "br": return <span className="br"><br /></span>;
    case "escape": return (part as Tokens.Escape).text;
    case "link": {
      const { href, tokens } = part as Tokens.Link;
      return <ProseLink href={href}>{inline(tokens)}</ProseLink>;
    }
    case "image": {
      const { href, text: alt } = part as Tokens.Image;
      return <span className="md-img-alt" title={href}>▧ {alt || href}</span>;
    }
    case "text": {
      const { text, tokens } = part as Tokens.Text;
      return tokens ? inline(tokens) : text;
    }
    default: return part.raw; // Raw HTML and unsupported inline syntax are inert text.
  }
}

function nested(parts: Token[], showHead: boolean): ReactNode {
  return parts.map((part, i) => <Fragment key={i}>{block(part, showHead)}</Fragment>);
}

const COPY_SHOWN_MS = 1500;
const copyLabel = { copied: "Copied", failed: "Copy failed" } as const;

// A streamed fence draws on every chunk; its head draws only when the language changes.
const CodeHead = memo(function CodeHead({ lang }: { lang: string }) {
  // The result stays on the button a moment; CSS keeps the head shown while it does.
  const [copy, setCopy] = useState<keyof typeof copyLabel>();
  useEffect(() => {
    if (!copy) return;
    const timer = setTimeout(() => setCopy(undefined), COPY_SHOWN_MS);
    return () => clearTimeout(timer);
  }, [copy]);
  const write = (e: MouseEvent<HTMLButtonElement>) => {
    // The block draws its source verbatim, so the code it shows is the code it copies.
    const source = e.currentTarget.closest(".code")?.querySelector("pre code")?.textContent ?? "";
    const done = navigator.clipboard?.writeText(source);
    if (!done) return setCopy("failed");
    done.then(() => setCopy("copied"), () => setCopy("failed"));
  };
  return <div className="code-head"><span>{lang}</span><button className={classes("code-copy", copy)} type="button" aria-live="polite"
    {...ownClick({ onPointerDown: e => e.preventDefault(), onClick: write })}>{copy ? copyLabel[copy] : "Copy"}</button></div>;
});

function Fence({ part, showHead }: { part: Tokens.Code; showHead: boolean }) {
  const lang = part.lang?.split(/\s+/, 1)[0].toLowerCase();
  return <div className={classes("code", showHead && "head-shown")}>
    <CodeHead lang={lang || "text"} />
    <pre><HighlightedFence source={part.text} lang={lang} /></pre>
  </div>;
}

const severity = /^(?:high|medium|low)$/i;
function Table({ table }: { table: Tokens.Table }) {
  const cell = (value: Tokens.TableCell) => {
    const label = value.text;
    return severity.test(label) ? <span className={`sev ${label.toLowerCase()}`}><i />{label}</span> : inline(value.tokens);
  };
  return <div className="tbl"><table>
    <thead><tr>{table.header.map((c, i) => <th key={i} style={{ textAlign: c.align ?? undefined }}>{cell(c)}</th>)}</tr></thead>
    <tbody>{table.rows.map((row, j) => <tr key={j}>{row.map((c, i) => <td key={i} style={{ textAlign: c.align ?? undefined }}>{cell(c)}</td>)}</tr>)}</tbody>
  </table></div>;
}

function List({ list, showHead }: { list: Tokens.List; showHead: boolean }) {
  const Tag = list.ordered ? "ol" : "ul";
  return <Tag start={typeof list.start === "number" ? list.start : undefined} className={list.items.some(item => item.task) ? "tasks" : undefined}>
    {list.items.map((item, i) => <li key={i} className={item.task ? classes("task", !!item.checked && "done") : undefined}>
      {item.task && <span className={classes("cb", !!item.checked && "on")} role="checkbox" aria-checked={!!item.checked} aria-readonly="true" />}
      <div className="li-t">{nested(item.tokens.filter(token => token.type !== "checkbox"), showHead)}</div>
    </li>)}
  </Tag>;
}

function block(part: Token, showHead: boolean, headingId?: string, prefix?: string): ReactNode {
  switch (part.type) {
    case "space": case "def": return null;
    case "heading": {
      const { depth, tokens } = part as Tokens.Heading;
      const Heading = `h${Math.min(4, depth)}` as "h1" | "h2" | "h3" | "h4";
      return <Heading id={headingId} className={depth > 4 ? `h${depth}` : undefined} data-rank={depth}>{inline(tokens)}</Heading>;
    }
    case "paragraph": {
      const { tokens } = part as Tokens.Paragraph;
      return <p className={tokens.length === 1 && tokens[0].type === "strong" ? "strong-line" : undefined}>{prefix}{inline(tokens)}</p>;
    }
    case "text": return phrase(part);
    case "code": return <Fence part={part as Tokens.Code} showHead={showHead} />;
    case "blockquote": {
      const quote = part as Tokens.Blockquote;
      const callout = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION|INSIGHT)\][ \t]*([^\n]*)\n?/i.exec(quote.text);
      if (!callout) return <blockquote>{nested(quote.tokens, showHead)}</blockquote>;
      const kind = callout[1].toLowerCase();
      return <div className={`callout ${kind}`}><span className="co-ic" aria-hidden="true">{kind === "warning" || kind === "caution" ? "△" : "•"}</span>
        <div className="co-body"><div className="co-title">{callout[2] || `${kind[0].toUpperCase()}${kind.slice(1)}`}</div>
          {nested(splitBlocks(quote.text.slice(callout[0].length)).tokens, showHead)}</div>
      </div>;
    }
    case "list": return <List list={part as Tokens.List} showHead={showHead} />;
    case "table": return <Table table={part as Tokens.Table} />;
    case "hr": return <hr />;
    case "html": return <div className="md-html">{part.raw}</div>;
    default: return part.raw;
  }
}

const Block = memo(function Block({ part, streaming, showHead, headingId, prefix }: { part: Token; streaming: boolean; showHead: boolean; headingId?: string; prefix?: string }) {
  const body = block(part, showHead, headingId, prefix);
  return body === null ? null : <div className={classes("md", streaming && "streaming")}>{body}</div>;
});

function headingKey(part: Token) {
  return (part as Tokens.Heading).text.toLowerCase().replace(/[\p{P}\p{S}]/gu, char => char === "-" || char === "_" ? char : "").trim().replace(/\s/g, "-");
}

export function markdownBlocks(parts: Token[], streaming: boolean, showHead: boolean, prefix?: string) {
  let headings: Map<string, number> | undefined;
  let tail = parts.length - 1;
  if (parts[tail]?.type === "space") tail--;
  const blocks: ReactNode[] = [];
  if (prefix && parts[0]?.type !== "paragraph") blocks.push(<span key="author">{prefix.trimEnd()}</span>);
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i];
    let headingId;
    if (part.type === "heading") {
      headings ??= new Map();
      const slug = headingKey(part);
      const repeats = headings.get(slug) ?? 0;
      headings.set(slug, repeats + 1);
      headingId = `h-${slug}${repeats ? `-${repeats}` : ""}`;
    }
    blocks.push(<Block key={i} part={part} streaming={streaming && i === tail} showHead={showHead} headingId={headingId}
      prefix={i === 0 && part.type === "paragraph" ? prefix : undefined} />);
  }
  return blocks;
}

export function MarkdownView({ node: { props: p }, attrs }: NodeView) {
  const source = text(p.text) ?? "";
  const prior = useRef<Split | undefined>(undefined);
  if (prior.current?.source !== source) prior.current = splitBlocks(source, prior.current);
  return <div {...attrs}>{markdownBlocks(prior.current.tokens, p.stream === true, p.head === "always")}</div>;
}
