import { Fragment, memo, type ReactNode } from "react";
import { language, scanLine, supportsHighlight } from "./line-lexer";

export { language, supportsHighlight } from "./line-lexer";

export function highlight(line: string, lang: string, offset = 0) {
  if (!supportsHighlight(lang)) return line;
  const parts: ReactNode[] = [];
  let at = 0;
  scanLine(line, lang, (start, end, color, word) => {
    parts.push(line.slice(at, start), <span key={offset + start} className={`tk-${color}`}>{word}</span>);
    at = end;
  });
  if (!parts.length) return line;
  parts.push(line.slice(at));
  return parts;
}

const FenceLine = memo(function FenceLine({ line, lang }: { line: string; lang: string }) {
  return <span>{highlight(line, lang)}</span>;
});

export function HighlightedFence({ source, lang }: { source: string; lang?: string }) {
  const grammar = language(lang);
  return <code>{source.split("\n").map((line, index) => <Fragment key={index}>{index > 0 && "\n"}<FenceLine line={line} lang={grammar} /></Fragment>)}</code>;
}
