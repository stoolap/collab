import { expect, test } from "vitest";
import { diskText, editorText, indentUnit, lineEnds } from "../tsp/kinds/file-editor";

test("a file saved without an edit gives back the bytes it was read with", () => {
  for (const text of ["", "one", "one\n", "one\ntwo", "one\r\n", "one\r\ntwo", "\uFEFFbom\r\nfile\r\n", "\uFEFFbom", "\n\n", "\r\n"]) {
    const ends = lineEnds(text);
    expect(ends, JSON.stringify(text)).not.toBe("mixed");
    // A text area keeps only \n: the editor's text has no \r, and the save puts each one back.
    const shown = editorText(text, ends);
    expect(shown).not.toContain("\r");
    expect(diskText(shown, ends)).toBe(text);
  }
  expect(diskText("a\nb\n", "crlf")).toBe("a\r\nb\r\n");
});

test("a file with both line ends, or a lone CR, is not edited", () => {
  for (const text of ["a\r\nb\n", "a\nb\r\n", "a\rb", "a\r", "a\r\nb\rc\r\n"]) expect(lineEnds(text), JSON.stringify(text)).toBe("mixed");
  expect([lineEnds("a\nb"), lineEnds("a\r\nb"), lineEnds("plain")]).toEqual(["lf", "crlf", "lf"]);
});

test("Tab inserts the file's own indent", () => {
  expect(indentUnit("fn a() {\n\tb();\n}")).toBe("\t");
  expect(indentUnit("a:\n    b:\n  c: 1\n")).toBe("  ");
  expect(indentUnit("a:\n    b\n        c\n")).toBe("    ");
  expect(indentUnit("flat\n text\n")).toBe("    ");
});
