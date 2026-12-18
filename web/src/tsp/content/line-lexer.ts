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

export type TokenColor = "comment" | "keyword" | "function" | "number" | "constant" | "string" | "type";

// Line-local color keeps a streamed append from recoloring its finished rows.
export function scanLine(line: string, lang: string, emit: (start: number, end: number, color: TokenColor, word: string) => void) {
  const words = grammar.get(lang), lexer = lexers.get(lang);
  if (!words || !lexer) return;
  for (const m of line.matchAll(lexer)) {
    const word = m[0], end = m.index + word.length;
    const color = word.startsWith("//") || word.startsWith("--") || word.startsWith("#") ? "comment"
      : /^['"`]/.test(word) ? "string" : /^\d/.test(word) ? "number" : words.has(word) ? "keyword"
      : /^(?:true|false|null|nil|True|False|None)$/.test(word) ? "constant"
      : line[end] === "(" ? "function" : /^[A-Z]|^[iu](?:8|16|32|64|128|size)$/.test(word) ? "type" : undefined;
    if (color) emit(m.index, end, color, word);
  }
}
