import { expect, test } from "vitest";
import { imagePaths, isImagePath, linkKind, splitBlocks, thoughtBlocks, type ThoughtSplit } from "../tsp/content/markdown-tokens";

test("the tokenizer distinguishes web links, local paths and unsupported schemes", () => {
  expect(linkKind(" javascript:x")).toBe("none");
  expect(linkKind("mailto:a@b.c")).toBe("web");
  expect(linkKind("src/main.rs")).toBe("path");
  expect(linkKind("//evil.example")).toBe("none");
});

test("local image candidates preserve attachment spaces, spelling and punctuation", () => {
  const paths = ["/cache/Screenshot at 01.15.08.png", "~/shots/graph.webp", "C:\\shots\\picture.JPEG"];
  const line = `See [image: ${paths[0]} (open it with Read)] or (${paths[1]}), then ${paths[2]}.`;
  expect(imagePaths(line)).toEqual(paths.map(path => ({ at: line.indexOf(path), path })));
  for (const plain of ["files/a.png", "//host/a.png", "/a.svg", "/a.png.txt", "https://host/a.png"]) {
    expect(imagePaths(plain)).toBeUndefined();
    expect(isImagePath(plain)).toBe(false);
  }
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

// Each step as its title, or "-", then its blocks' types.
const steps = ({ steps }: ThoughtSplit) => steps.map(s => [s.title?.text ?? "-", ...s.parts.filter(p => p.type !== "space").map(p => p.type)].join(" "));
const THOUGHTS: [string, string[]][] = [
  ["first plain paragraph\n\nsecond plain paragraph", ["- paragraph", "- paragraph"]],
  ["**One title**\n\nfirst under the title\n\nsecond under the title", ["One title paragraph paragraph"]],
  // As Tern: a list stays with the paragraph before it and the one after it; a code block with the one before it only.
  ["before a list\n\n- item one\n- item two\n\nafter the list\n\n```\ncode\n```\n\nafter code", ["- paragraph list paragraph code", "- paragraph"]],
  ["plain before\n\n**Then a title**\n\nunder it\n\nstill under it", ["- paragraph", "Then a title paragraph paragraph"]],
];

test("before the first title each paragraph is a step, as Tern draws it; streamed text gives the same steps", () => {
  for (const [text, want] of THOUGHTS) {
    expect(steps(thoughtBlocks(text, false)), text).toEqual(want);
    for (const step of [1, 4, 13]) {
      let split: ThoughtSplit | undefined;
      for (let n = step; n < text.length + step; n += step) split = thoughtBlocks(text.slice(0, n), true, split);
      expect(steps(thoughtBlocks(text, false, split)), `${text} by ${step}`).toEqual(want);
    }
  }
});
