// @vitest-environment jsdom
import { act } from "@testing-library/react";
import { expect, test } from "vitest";
import { mountTsp } from "../tsp";

function surface(content: unknown[]) {
  const host = document.createElement("main");
  const tsp = mountTsp(host, { send() {} });
  act(() => {
    tsp.accept({ dir: "out", verb: "o", body: { id: "s" } });
    tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: content }]] } });
  });
  return { tsp, shadow: host.firstElementChild!.shadowRoot! };
}

test("code and Markdown share token classes without changing the source or replacing finished rows", () => {
  const content = 'let name = "<script>";';
  const { tsp, shadow } = surface([
    { id: "source", k: "code", p: { text: content + "\nlet x = 1;\nlet y = 2;", lang: "rust", nums: [7, 9, 10], marks: [{ line: 7, ranges: [[4, 8]] }], preview: { lines: 2 } } },
    { id: "fence", k: "md", p: { text: `\`\`\`rust\n${content}\n\`\`\`` } },
  ]);
  const first = shadow.querySelector(".cb-lt");
  expect(first?.textContent).toBe(content);
  expect(first?.querySelector(".cb-em")?.textContent).toBe("name");
  expect(shadow.querySelector(".cb-ln.cb-gap")?.textContent).toBe("…");
  expect([...shadow.querySelectorAll(".tk-keyword")].map(x => x.textContent)).toEqual(["let", "let", "let"]);
  expect(shadow.querySelector("script")).toBeNull();
  const toggle = shadow.querySelector<HTMLButtonElement>(".cb-code-more")!;
  expect(toggle.textContent).toBe("1 more line");
  act(() => toggle.click());
  expect(shadow.querySelectorAll(".cb-lt")).toHaveLength(3);
  expect(shadow.querySelector(".cb-lt")).toBe(first);
  act(() => tsp.dispose());
});

test("explicit code line numbers control identity and gaps, not gutter visibility", () => {
  const p = { text: "first\nlast", nums: [1, 10] };
  const { tsp, shadow } = surface([
    { id: "plain", k: "code", p: { ...p, numbers: false, marks: [{ line: 5 }] } },
    { id: "numbered", k: "code", p: { ...p, numbers: true, marks: [{ line: 1 }, { line: 10, tone: "accent" }] } },
  ]);
  const plain = shadow.querySelector('[data-id="plain"]')!;
  const numbered = shadow.querySelector('[data-id="numbered"]')!;
  expect(plain.querySelectorAll(".cb-gut, .mk")).toHaveLength(0);
  expect(plain.classList.contains("matches")).toBe(false);
  expect(plain.querySelector(".cb-gap")?.textContent).toBe("…");
  expect([...numbered.querySelectorAll(".cb-gut")].map(x => x.textContent)).toEqual(["1", "10"]);
  expect(numbered.querySelectorAll('.mk[data-tone="accent"]')).toHaveLength(2);
  expect(numbered.classList.contains("matches")).toBe(true);
  expect(numbered.querySelector(".cb-gap")).toBeNull();
  act(() => tsp.dispose());
});

test("diff keeps hunk order, gutters, context and unpaired sides", () => {
  const { tsp, shadow } = surface([
    { id: "unified", k: "diff", p: { text: "--- a.ts\n+++ b.ts\n@@ -3,2 +4,2 @@\n const x = 0;\n-let y = 7;\n+let y = 8;\n@@ -8 +9 @@ end\n return y;\n\\ No newline at end of file\n" } },
    { id: "split", k: "diff", p: { mode: "split", hunks: [{ lines: ["-old", "+new", "+also"] }] } },
  ]);
  const unified = shadow.querySelector('[data-id="unified"]')!;
  expect([...unified.querySelectorAll(".cb-dt")].map(x => x.textContent)).toEqual(["const x = 0;", "let y = 7;", "let y = 8;", "return y;"]);
  expect([...unified.querySelectorAll(".cb-dg")].map(x => x.textContent)).toEqual(["4", "4", "5", "9"]);
  expect([...unified.querySelectorAll(".cb-em")].map(x => x.textContent)).toEqual(["7", "8"]);
  expect(unified.querySelector(".cb-dsep")?.textContent).toBe("⋯ 3 unchanged linesend");
  expect(shadow.querySelectorAll(".cb-dr")).toHaveLength(2);
  expect(shadow.querySelectorAll(".cb-dr .nil")).toHaveLength(1);
  act(() => tsp.dispose());
});

test("ANSI paints SGR, overwrites with CR and backspace, and keeps OSC links inert", () => {
  const { tsp, shadow } = surface([{ id: "ansi", k: "ansi", p: { cols: 10, follow: true, preview: { lines: 2 },
    text: "earlier\nstart\rgo\bK\u001b[K\n\u001b[38;2;120;80;200mcolor\u001b[0m \u001b]8;;https://example.invalid/a\u0007url\u001b]8;;\u0007" } }]);
  expect([...shadow.querySelectorAll(".tv-row")].map(x => x.textContent)).toEqual(["gK", "color url"]);
  expect(shadow.querySelector(".tv-row span[style]")?.getAttribute("style")).toContain("rgb(120, 80, 200)");
  expect(shadow.querySelector("[data-href]")?.textContent).toBe("url");
  expect(shadow.querySelector("a, img, script")).toBeNull();
  const button = shadow.querySelector<HTMLButtonElement>(".cb-ansi-more.tail")!;
  expect(button.textContent).toBe("1 earlier line");
  act(() => button.click());
  expect(shadow.querySelectorAll(".tv-row")).toHaveLength(3);
  act(() => tsp.dispose());
});
