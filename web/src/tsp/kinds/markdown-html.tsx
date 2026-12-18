import { parseFragment, type DefaultTreeAdapterTypes as Tree } from "parse5";
import { createElement, Fragment, type ReactNode } from "react";
import { headingSlug } from "../content/markdown-tokens";

export type HtmlPart = { html: string } | { node: ReactNode };
export type HtmlOptions = {
  link(href: string, children: ReactNode): ReactNode;
  image(src: string, alt: string, width?: number, height?: number): ReactNode;
};

const tags = new Set("div p h1 h2 h3 h4 h5 h6 br hr b strong i em code kbd sub sup details summary table caption colgroup col thead tbody tfoot tr th td".split(" "));
const hidden = new Set("script style iframe template object embed noscript textarea title xmp plaintext".split(" "));
const htmlNamespace = "http://www.w3.org/1999/xhtml";
const size = (value: string) => /^\d{1,4}$/.test(value) && Number(value) > 0 ? Number(value) : undefined;

function headingText(nodes: Tree.ChildNode[]): string {
  return nodes.map(node => node.nodeName === "#text" ? (node as Tree.TextNode).value
    : "tagName" in node && node.namespaceURI === htmlNamespace && !hidden.has(node.tagName) ? headingText(node.childNodes) : "").join("");
}

/** Parse without a browser document and create only allowed React elements. */
export function renderHtml(parts: HtmlPart[], inline: boolean, options: HtmlOptions): ReactNode[] | undefined {
  const slots = new Map<number, ReactNode>();
  const placeholder = inline ? "<wbr>" : "<div></div>";
  let source = "";
  for (const part of parts) {
    if ("html" in part) source += part.html;
    else {
      // HTML in the file cannot name a slot. Only our exact source offsets can.
      slots.set(source.length, part.node);
      source += placeholder;
    }
    if (source.length > 128 * 1024) return;
  }
  const tree = parseFragment(source, { sourceCodeLocationInfo: true });
  const headings = new Map<string, number>();
  let visited = 0, exceeded = false;
  const children = (nodes: Tree.ChildNode[], depth: number): ReactNode[] => {
    if (depth > 64) { exceeded = true; return []; }
    const output: ReactNode[] = [];
    for (const node of nodes) {
      if (exceeded || ++visited > 10_000) { exceeded = true; break; }
      if (node.nodeName === "#text") { output.push((node as Tree.TextNode).value); continue; }
      if (!("tagName" in node) || node.namespaceURI !== htmlNamespace || hidden.has(node.tagName)) continue;
      const tag = node.tagName;
      const position = node.sourceCodeLocation?.startOffset;
      const key = visited;
      if (position !== undefined && slots.has(position) && tag === (inline ? "wbr" : "div")) {
        output.push(<Fragment key={key}>{slots.get(position)}</Fragment>);
        continue;
      }
      const attr = (name: string) => node.attrs.find(attr => attr.name === name && !attr.namespace)?.value ?? "";
      if (tag === "img") {
        output.push(<Fragment key={key}>{options.image(attr("src"), attr("alt"), size(attr("width")), size(attr("height")))}</Fragment>);
        continue;
      }
      const body = children(node.childNodes, depth + 1);
      if (tag === "a") output.push(<Fragment key={key}>{options.link(attr("href"), body)}</Fragment>);
      else if (!tags.has(tag)) output.push(...body);
      else {
        const align = tag === "div" || tag === "p" ? attr("align").toLowerCase() : "";
        let id: string | undefined;
        if (!exceeded && /^h[1-6]$/.test(tag)) {
          const slug = headingSlug(headingText(node.childNodes));
          const repeats = headings.get(slug) ?? 0;
          headings.set(slug, repeats + 1);
          id = `html-h-${slug}${repeats ? `-${repeats}` : ""}`;
        }
        const props = { key, id, style: align === "left" || align === "center" || align === "right" ? { textAlign: align } : undefined };
        const element = createElement(tag, props, tag === "br" || tag === "hr" || tag === "col" ? undefined : body);
        output.push(tag === "table" ? <div key={key} className="tbl">{element}</div> : element);
      }
    }
    return output;
  };
  const output = children(tree.childNodes, 0);
  return exceeded ? undefined : output;
}
