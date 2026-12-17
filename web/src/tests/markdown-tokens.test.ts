import { expect, test } from "vitest";
import { linkKind, splitBlocks } from "../tsp/content/markdown-tokens";

test("the tokenizer distinguishes web links, local paths and unsupported schemes", () => {
  expect(linkKind(" javascript:x")).toBe("none");
  expect(linkKind("mailto:a@b.c")).toBe("web");
  expect(linkKind("src/main.rs")).toBe("path");
  expect(linkKind("//evil.example")).toBe("none");
});
const SAMPLE = [
  "# Plan\n\nThe **header** test is missing; see `report.ts` and [the plan](https://example.com) or [ref][r].\n",
  "- one\n- two\n  continued\n- three\n",
  "```ts\nconst x = 1;\n```\n",
  "| a | b |\n| - | - |\n| 1 | 2 |\n",
  "Setext heading\n===\n",
  "> quoted *text*\n\n---\n",
  "[r]: https://example.com/ref\n",
].join("\n");
const LATE_DEF = "See [plan][r].\n\nOther details.\n\n[r]: https://example.com/\n";

test("text split as it grows gives the same tokens, links included, as the whole text split once", () => {
  for (const text of [SAMPLE, LATE_DEF]) {
    for (const step of [1, 3, 7, 50]) {
      let split = splitBlocks("");
      for (let n = step; n < text.length + step; n += step) split = splitBlocks(text.slice(0, n), split);
      expect(JSON.stringify(split.tokens), `step ${step}`).toEqual(JSON.stringify(splitBlocks(text).tokens));
    }
  }
});
