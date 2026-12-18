import { refractor } from "refractor/core";
import type { RootContent } from "hast";
import { scanLine, type TokenColor } from "./line-lexer";
import { sourceColorLimit, tokenColors, type ColorReply, type ColorRequest } from "./source-colors";

const loads = {
  css: () => import("refractor/css"),
  toml: () => import("refractor/toml"),
  yaml: () => import("refractor/yaml"),
  docker: () => import("refractor/docker"),
  markup: () => import("refractor/markup"),
};

const colors: ReadonlyMap<string, TokenColor> = new Map([
  ["comment", "comment"], ["prolog", "comment"], ["doctype", "comment"],
  ["keyword", "keyword"], ["tag", "keyword"], ["atrule", "keyword"],
  ["function", "function"], ["number", "number"], ["boolean", "constant"],
  ["constant", "constant"], ["datetime", "number"], ["null", "constant"],
  ["string", "string"], ["attr-value", "string"], ["scalar", "string"], ["url", "string"],
  ["selector", "type"], ["property", "type"], ["attr-name", "type"], ["key", "type"],
]);

function ranges(source: string, nodes: RootContent[]) {
  const rows = [0], spans: number[] = [];
  let position = 0, rowStart = 0, reason: "limit" | "error" | undefined;
  const push = (start: number, end: number, color: TokenColor) => {
    // Bound the transferred output even on a document made entirely of tiny tokens.
    if (spans.length >= 3 * 32_768) { reason = "limit"; return; }
    spans.push(start, end, tokenColors.indexOf(color));
  };
  const append = (text: string, color: TokenColor | undefined, script: boolean) => {
    if (!source.startsWith(text, position)) { reason = "error"; return; }
    let start = 0;
    while (start < text.length) {
      const next = text.indexOf("\n", start);
      const end = next < 0 ? text.length : next;
      const offset = position + start - rowStart;
      if (script) scanLine(text.slice(start, end), "ts", (a, b, cls) => push(offset + a, offset + b, cls));
      else if (color && end > start) push(offset, position + end - rowStart, color);
      if (next < 0) break;
      rows.push(spans.length);
      rowStart = position + next + 1;
      start = next + 1;
    }
    position += text.length;
  };
  const visit = (items: RootContent[], inherited?: TokenColor, script = false) => {
    for (const node of items) {
      if (reason) return;
      if (node.type === "text") append(node.value, inherited, script);
      else if (node.type === "element") {
        const classes = node.properties.className;
        const type = Array.isArray(classes) ? String(classes[1]) : "";
        visit(node.children, type === "punctuation" ? undefined : colors.get(type) ?? inherited,
          script || type === "language-js-source");
      }
    }
  };
  visit(nodes);
  if (reason || position !== source.length) return { reason: reason ?? "error" } as const;
  rows.push(spans.length);
  return { rows: Int32Array.from(rows), spans: Int32Array.from(spans) };
}

export async function colorSource({ id, language, source }: ColorRequest): Promise<ColorReply> {
  if (!Object.hasOwn(loads, language)) return { id, reason: "unsupported" };
  if (source.length > sourceColorLimit || new TextEncoder().encode(source).length > sourceColorLimit) {
    return { id, reason: "limit" };
  }
  try {
    if (!refractor.registered(language)) {
      if (language === "markup") {
        const [markup, css] = await Promise.all([loads.markup(), loads.css()]);
        refractor.register(css.default);
        refractor.register(markup.default);
        const { tag } = refractor.languages.markup as { tag: { addInlined(tag: string, language: string): void } };
        tag.addInlined("style", "css");
        // Mark the raw script body; the same line lexer as standalone JavaScript colors it.
        tag.addInlined("script", "js-source");
      } else refractor.register((await loads[language]()).default);
    }
    return { id, ...ranges(source, refractor.highlight(source, language).children) };
  } catch {
    return { id, reason: "error" };
  }
}
