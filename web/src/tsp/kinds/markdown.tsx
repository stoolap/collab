import { Lexer, type Token, type Tokens } from "marked";
import { createContext, Fragment, memo, useContext, useLayoutEffect, useMemo, useRef, type MouseEvent, type ReactNode } from "react";
import { headingSlug, imagePaths, isImagePath, splitBlocks, type Split } from "../content/markdown-tokens";
import { classes, ownClick, text, type NodeView, type Renderers } from "../common";
import { HighlightedFence } from "../content/highlight";
import { useClipboard } from "./clipboard";
import { FileLink, FileLinks } from "./file-link";
import { OpenPathPreview } from "./image-preview";
import type { renderHtml } from "./markdown-html";
import { fileReferences, looksLikeFile } from "./project-paths";
import { Icon } from "./symbols";
import { ProseLink } from "./text";

export const MarkdownImage = createContext<((href: string, alt: string) => ReactNode) | undefined>(undefined);

export type DocumentMarkdown = Parameters<typeof renderHtml>[2] & { html?: typeof renderHtml };

function ImageAlt({ href, alt }: { href: string; alt: string }) {
  const render = useContext(MarkdownImage);
  return render?.(href, alt) ?? <span className="md-img-alt" title={href}>▧ {alt || href}</span>;
}

function PathLink({ path, children }: { path: string; children?: ReactNode }) {
  const open = useContext(OpenPathPreview);
  const name = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1;
  return <span className="cb-link cb-t-path cb-path-image" role="link" tabIndex={0} title={path} onPointerDown={e => e.stopPropagation()}
    onClick={e => { e.stopPropagation(); open?.(path, e.currentTarget); }} onKeyDown={e => {
      if (e.key !== "Enter") return;
      e.stopPropagation();
      e.preventDefault();
      open?.(path, e.currentTarget);
    }}><Icon name="image" />{children != null ? <span className="cb-prose-link">{children}</span>
      : <><span className="dir">{path.slice(0, name)}</span><strong>{path.slice(name)}</strong></>}</span>;
}

function MarkdownLink({ href, children }: { href: string; children: ReactNode }) {
  const open = useContext(OpenPathPreview);
  if (open) {
    let path = href;
    try { path = decodeURIComponent(href); } catch { /* Keep an unescaped percent sign. */ }
    if (isImagePath(path)) return <PathLink path={path}>{children}</PathLink>;
  }
  return <ProseLink href={href}>{children}</ProseLink>;
}

const PathText = memo(function PathText({ value, code }: { value: string; code?: boolean }) {
  const images = !!useContext(OpenPathPreview);
  const files = useContext(FileLinks);
  return useMemo(() => {
    if (code) {
      if (images && isImagePath(value)) return <PathLink path={value} />;
      return files && looksLikeFile(value, files) ? <FileLink value={value}>{value}</FileLink> : value;
    }
    const pictures = images ? (imagePaths(value) ?? []).map(({ at, path }) => ({ at, value: path, image: true })) : [];
    const paths = files ? fileReferences(value, files).filter(part => !pictures.some(img =>
      part.at < img.at + img.value.length && img.at < part.at + part.value.length)) : [];
    const parts = [...pictures, ...paths].sort((a, b) => a.at - b.at);
    if (!parts.length) return value;
    let from = 0;
    return <>{parts.map(part => {
      const before = value.slice(from, part.at);
      from = part.at + part.value.length;
      return <Fragment key={part.at}>{before}{"image" in part ? <PathLink path={part.value} /> : <FileLink value={part.value}>{part.value}</FileLink>}</Fragment>;
    })}{value.slice(from)}</>;
  }, [value, code, images, files]);
});

// Skip the path renderer for text with no extension, separator or line location.
const pathText = (value: string, code?: boolean) => /[./:\\]/.test(value) ? <PathText value={value} code={code} /> : value;

function markup(parts: Token[], nodes: ReactNode[], inline: boolean, document?: DocumentMarkdown) {
  if (!document?.html || !parts.some(part => part.type === "html")) return nodes;
  return document.html(parts.map((part, i) => part.type === "html" || part.type === "space" ? { html: part.raw } : { node: nodes[i] }), inline, document) ?? nodes;
}

function inline(tokens?: Token[], paths = false, document?: DocumentMarkdown): ReactNode {
  if (!tokens) return;
  return markup(tokens, tokens.map((part, i) => <Fragment key={i}>{phrase(part, paths, document)}</Fragment>), true, document);
}

/** An existing interactive row owns the block. Draw only its inline Markdown here. */
export function MarkdownInline({ source }: { source: string }) {
  return inline(Lexer.lexInline(source, { gfm: true }));
}

export const MarkdownTitle = memo(function MarkdownTitle({ title }: { title: Tokens.Strong }) {
  return phrase(title);
});

function phrase(part: Token, paths = false, document?: DocumentMarkdown): ReactNode {
  switch (part.type) {
    case "strong": return <strong>{inline((part as Tokens.Strong).tokens, paths, document)}</strong>;
    case "em": return <em>{inline((part as Tokens.Em).tokens, paths, document)}</em>;
    case "del": return <del>{inline((part as Tokens.Del).tokens, paths, document)}</del>;
    case "codespan": {
      const { text } = part as Tokens.Codespan;
      return <code>{paths ? pathText(text, true) : text}</code>;
    }
    case "br": return <span className="br"><br /></span>;
    case "escape": return (part as Tokens.Escape).text;
    case "link": {
      const { href, tokens } = part as Tokens.Link;
      if (document) return document.link(href, inline(tokens, false, document));
      const label = inline(tokens);
      return paths && isImagePath(href) ? <MarkdownLink href={href}>{label}</MarkdownLink> : <ProseLink href={href}>{label}</ProseLink>;
    }
    case "image": {
      const { href, text: alt } = part as Tokens.Image;
      return <ImageAlt href={href} alt={alt} />;
    }
    case "text": {
      const { text, tokens } = part as Tokens.Text;
      return tokens ? inline(tokens, paths, document) : paths ? pathText(text) : text;
    }
    default: return part.raw; // Raw HTML and unsupported inline syntax are inert text.
  }
}

function nested(parts: Token[], showHead: boolean, paths: boolean, document?: DocumentMarkdown): ReactNode {
  return markup(parts, parts.map((part, i) => <Fragment key={i}>{block(part, showHead, paths, undefined, undefined, document)}</Fragment>), false, document);
}

// A streamed fence draws on every chunk; its head draws only when the language changes.
const CodeHead = memo(function CodeHead({ lang }: { lang: string }) {
  // The result stays on the button a moment; CSS keeps the head shown while it does.
  const { copy, label, write } = useClipboard();
  const onClick = (e: MouseEvent<HTMLButtonElement>) => {
    // The block draws its source verbatim, so the code it shows is the code it copies.
    write(e.currentTarget.closest(".code")?.querySelector("pre code")?.textContent ?? "");
  };
  return <div className="code-head"><span>{lang}</span><button className={classes("code-copy", copy)} type="button" aria-live="polite"
    {...ownClick({ onPointerDown: e => e.preventDefault(), onClick })}>{label ?? "Copy"}</button></div>;
});

function Fence({ part, showHead }: { part: Tokens.Code; showHead: boolean }) {
  const lang = part.lang?.split(/\s+/, 1)[0].toLowerCase();
  return <div className={classes("code", showHead && "head-shown")}>
    <CodeHead lang={lang || "text"} />
    <pre><HighlightedFence source={part.text} lang={lang} /></pre>
  </div>;
}

const severity = /^(?:high|medium|low)$/i;
function Table({ table, paths, document }: { table: Tokens.Table; paths: boolean; document?: DocumentMarkdown }) {
  const cell = (value: Tokens.TableCell) => {
    const label = value.text;
    return severity.test(label) ? <span className={`sev ${label.toLowerCase()}`}><i />{label}</span> : inline(value.tokens, paths, document);
  };
  return <div className="tbl"><table>
    <thead><tr>{table.header.map((c, i) => <th key={i} style={{ textAlign: c.align ?? undefined }}>{cell(c)}</th>)}</tr></thead>
    <tbody>{table.rows.map((row, j) => <tr key={j}>{row.map((c, i) => <td key={i} style={{ textAlign: c.align ?? undefined }}>{cell(c)}</td>)}</tr>)}</tbody>
  </table></div>;
}

function List({ list, showHead, paths, document }: { list: Tokens.List; showHead: boolean; paths: boolean; document?: DocumentMarkdown }) {
  const Tag = list.ordered ? "ol" : "ul";
  return <Tag start={typeof list.start === "number" ? list.start : undefined} className={list.items.some(item => item.task) ? "tasks" : undefined}>
    {list.items.map((item, i) => <li key={i} className={item.task ? classes("task", !!item.checked && "done") : undefined}>
      {item.task && <span className={classes("cb", !!item.checked && "on")} role="checkbox" aria-checked={!!item.checked} aria-readonly="true" />}
      <div className="li-t">{nested(item.tokens.filter(token => token.type !== "checkbox"), showHead, paths, document)}</div>
    </li>)}
  </Tag>;
}

function block(part: Token, showHead: boolean, paths: boolean, headingId?: string, prefix?: string, document?: DocumentMarkdown): ReactNode {
  switch (part.type) {
    case "space": case "def": return null;
    case "heading": {
      const { depth, tokens } = part as Tokens.Heading;
      const Heading = `h${Math.min(4, depth)}` as "h1" | "h2" | "h3" | "h4";
      return <Heading id={headingId} className={depth > 4 ? `h${depth}` : undefined} data-rank={depth}>{inline(tokens, paths, document)}</Heading>;
    }
    case "paragraph": {
      const { tokens } = part as Tokens.Paragraph;
      return <p className={tokens.length === 1 && tokens[0].type === "strong" ? "strong-line" : undefined}>{prefix}{inline(tokens, paths, document)}</p>;
    }
    case "text": return phrase(part, paths, document);
    case "code": return <Fence part={part as Tokens.Code} showHead={showHead} />;
    case "blockquote": {
      const quote = part as Tokens.Blockquote;
      const callout = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION|INSIGHT)\][ \t]*([^\n]*)\n?/i.exec(quote.text);
      if (!callout) return <blockquote>{nested(quote.tokens, showHead, paths, document)}</blockquote>;
      const kind = callout[1].toLowerCase();
      return <div className={`callout ${kind}`}><span className="co-ic" aria-hidden="true">{kind === "warning" || kind === "caution" ? "△" : "•"}</span>
        <div className="co-body"><div className="co-title">{callout[2] || `${kind[0].toUpperCase()}${kind.slice(1)}`}</div>
          {nested(splitBlocks(quote.text.slice(callout[0].length)).tokens, showHead, paths, document)}</div>
      </div>;
    }
    case "list": return <List list={part as Tokens.List} showHead={showHead} paths={paths} document={document} />;
    case "table": return <Table table={part as Tokens.Table} paths={paths} document={document} />;
    case "hr": return <hr />;
    case "html": return <div className="md-html">{part.raw}</div>;
    default: return part.raw;
  }
}

const Block = memo(function Block({ part, streaming, showHead, headingId, prefix, document }: { part: Token; streaming: boolean; showHead: boolean; headingId?: string; prefix?: string; document?: DocumentMarkdown }) {
  const images = useContext(OpenPathPreview);
  const files = useContext(FileLinks);
  const body = block(part, showHead, !document && (images !== undefined || files !== undefined), headingId, prefix, document);
  return body === null ? null : <div className={classes("md", streaming && "streaming")}>{body}</div>;
});

export function markdownBlocks(parts: Token[], streaming: boolean, showHead: boolean, prefix?: string, document?: DocumentMarkdown) {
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
      const slug = headingSlug((part as Tokens.Heading).text);
      const repeats = headings.get(slug) ?? 0;
      headings.set(slug, repeats + 1);
      headingId = `h-${slug}${repeats ? `-${repeats}` : ""}`;
    }
    blocks.push(<Block key={i} part={part} streaming={streaming && i === tail} showHead={showHead} headingId={headingId}
      prefix={i === 0 && part.type === "paragraph" ? prefix : undefined} document={document} />);
  }
  return document ? markup(parts, blocks, false, document) : blocks;
}

const inboxMark = "message-search";
// Match the server's Turkish case pairs. Use the text that Markdown displays,
// not its source offsets, so ranges can span formatting and links intact.
const inboxFold = (value: string) => Array.from(value, char => char === "I" ? "ı" : char === "İ" ? "i" : char.toLowerCase()).join("");

function inboxRanges(element: HTMLElement, query: string) {
  const ranges: Range[] = [];
  const digits = /^(#?)(\d+)$/.exec(query);
  const needle = digits ? digits[2].replace(/^0+(?=\d)/, "") : inboxFold(query);
  for (const block of element.querySelectorAll(":scope > .md")) {
    const walker = document.createTreeWalker(block, NodeFilter.SHOW_TEXT);
    const leaves: { node: Node; start: number }[] = [];
    let source = "";
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!node.textContent || node.parentElement?.closest(".code-head")) continue;
      leaves.push({ node, start: source.length });
      source += inboxFold(node.textContent);
    }
    let first = 0, last = 0;
    for (let at = source.indexOf(needle); at >= 0; at = source.indexOf(needle, at + needle.length)) {
      const end = at + needle.length;
      if (digits && (/\d/.test(source[at - 1] ?? "") || /\d/.test(source[end] ?? ""))) continue;
      const hash = digits && source[at - 1] === "#";
      if (digits?.[1] && !hash) continue;
      const start = hash ? at - 1 : at;
      while (leaves[first + 1]?.start <= start) first++;
      while (leaves[last + 1]?.start < end) last++;
      const range = document.createRange();
      range.setStart(leaves[first].node, start - leaves[first].start);
      range.setEnd(leaves[last].node, end - leaves[last].start);
      ranges.push(range);
    }
  }
  return ranges;
}

function InboxMarkdown({ attrs, query, children }: { attrs: NodeView["attrs"]; query: string; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element || !CSS.highlights) return;
    let group = CSS.highlights.get(inboxMark);
    if (!group) CSS.highlights.set(inboxMark, group = new Highlight());
    const shared = group;
    let ranges: Range[] = [];
    const refresh = () => {
      for (const range of ranges) shared.delete(range);
      ranges = inboxRanges(element, query);
      for (const range of ranges) shared.add(range);
      element.toggleAttribute("data-search-marked", ranges.length > 0);
    };
    refresh();
    const observer = new MutationObserver(refresh);
    observer.observe(element, { childList: true, subtree: true, characterData: true });
    return () => {
      observer.disconnect();
      for (const range of ranges) shared.delete(range);
    };
  }, [query]);
  return <div {...attrs} ref={ref}>{children}</div>;
}

export function MarkdownView({ node: { props: p }, attrs }: NodeView) {
  const source = text(p.text) ?? "";
  const prior = useRef<Split | undefined>(undefined);
  if (prior.current?.source !== source) prior.current = splitBlocks(source, prior.current);
  const blocks = markdownBlocks(prior.current.tokens, p.stream === true, p.head === "always");
  const match = text(p.inboxMatch);
  return match ? <InboxMarkdown attrs={attrs} query={match}>{blocks}</InboxMarkdown> : <div {...attrs}>{blocks}</div>;
}

export const markdown = {
  md: { View: MarkdownView, props: ["text", "stream", "head", "inboxMatch"] },
} satisfies Renderers;
