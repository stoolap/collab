import { Fragment, memo } from "react";

const aliases: Record<string, string> = { rs: "rust", js: "ts", jsx: "ts", tsx: "ts", javascript: "ts", typescript: "ts", py: "python", bash: "sh", zsh: "sh", shell: "sh" };
const keywords: Record<string, string> = {
  rust: "as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while",
  ts: "as async await break case catch class const continue default else enum export extends for from function if import in interface let new of return static switch throw try type typeof var while yield",
  python: "and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield",
  lua: "and break do else elseif end for function goto if in local not or repeat return then until while",
  sh: "case do done elif else esac export fi for function if in then until while",
  json: "",
};
const grammar = new Map(Object.entries(keywords).map(([lang, words]) => [lang, new Set(words.split(" "))]));
const lineComment = new Map([["rust", "//"], ["ts", "//"], ["lua", "--"], ["python", "#"], ["sh", "#"]]);
const lexeme = /"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|\b(?:0x[\da-fA-F]+|\d+(?:\.\d+)?)\b|\b[A-Za-z_$][\w$]*\b/.source;
const lexers = new Map([...grammar.keys()].map(lang => [lang, new RegExp((lineComment.has(lang) ? `${lineComment.get(lang)}.*|` : "") + lexeme, "g")]));

export function language(lang?: string, path?: string) {
  const name = (lang ?? path?.split(".").at(-1) ?? "").toLowerCase();
  return Object.hasOwn(aliases, name) ? aliases[name] : name;
}

export const supportsHighlight = (lang: string) => grammar.has(lang);

// Line-local color keeps a streamed append from recoloring its finished rows.
export function highlight(line: string, lang: string, offset = 0) {
  const words = grammar.get(lang), lexer = lexers.get(lang);
  if (!words || !lexer) return line;
  const matches = line.matchAll(lexer);
  const parts = [];
  let at = 0;
  for (const m of matches) {
    const word = m[0];
    const cls = word.startsWith("//") || word.startsWith("--") || word.startsWith("#") ? "comment"
      : /^['"`]/.test(word) ? "string" : /^\d/.test(word) ? "number" : words.has(word) ? "keyword"
      : /^(?:true|false|null|nil|True|False|None)$/.test(word) ? "constant"
      : line[m.index + word.length] === "(" ? "function" : /^[A-Z]|^[iu](?:8|16|32|64|128|size)$/.test(word) ? "type" : undefined;
    if (!cls) continue;
    parts.push(line.slice(at, m.index), <span key={offset + m.index} className={`tk-${cls}`}>{word}</span>);
    at = m.index + word.length;
  }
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
