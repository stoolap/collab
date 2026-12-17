// @vitest-environment jsdom
import { act } from "@testing-library/react";
import { expect, test } from "vitest";
import { mountTsp, type NodeView } from "../tsp";
import { MarkdownView } from "../tsp/kinds/markdown";
import { TextView } from "../tsp/kinds/text";

test("streaming text and Markdown keep their neighbors and finished blocks", () => {
  const host = document.createElement("main");
  const draws: string[] = [];
  const observe = (View: (value: NodeView) => React.ReactNode) => (value: NodeView) => {
    draws.push(value.node.id);
    return <View {...value} />;
  };
  const tsp = mountTsp(host, { send() {}, renderers: {
    md: { View: observe(MarkdownView), props: ["text", "stream"] }, text: { View: observe(TextView), props: ["text"] },
  } });
  const out = (verb: string, body: unknown) => act(() => tsp.accept({ dir: "out", verb, body }));
  const frame = (s: number, ops: unknown[]) => out("f", { sf: "s", s, ops });
  out("o", { id: "s" });
  frame(1, [["add", "main", "s", null, { id: "main", k: "col", c: [
    { id: "keep", k: "text", p: { text: "Stable" } },
    { id: "text", k: "text", p: { text: "Merhaba" } },
    { id: "md", k: "md", p: { text: "## Before\n\nTail **almost", stream: true } },
  ] }]]);
  const shadow = host.firstElementChild!.shadowRoot!;
  const head = shadow.querySelector("h2");
  expect(head?.id).toBe("h-before");
  expect(shadow.querySelector(".streaming strong")).toBeNull();
  draws.length = 0;
  frame(2, [["text", "text", "append", " dünya 🧪"]]);
  expect(draws).toEqual(["text"]);
  expect(shadow.querySelector('[data-id="text"]')?.textContent).toBe("Merhaba dünya 🧪");
  draws.length = 0;
  frame(3, [["text", "md", "append", " done**\n\n```sh\necho"]]);
  expect(draws).toEqual(["md"]);
  expect(shadow.querySelector("h2")).toBe(head);
  expect(shadow.querySelector("strong")?.textContent).toBe("almost done");
  expect(shadow.querySelector(".streaming pre code")?.textContent).toBe("echo");
  act(() => tsp.dispose());
});

test("prose renders only safe links and never loads an image or inserts supplied HTML", () => {
  const host = document.createElement("main");
  const tsp = mountTsp(host, { send() {} });
  act(() => {
    tsp.accept({ dir: "out", verb: "o", body: { id: "s" } });
    tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "one", k: "text", p: { text: "ignored", wrap: "none", spans: ["Words ", { t: "src/ui.ts", s: "path muted" }, { t: "No", href: "java\tscript:alert(0)" }, { t: "Safe", href: "https://example.invalid/" }] } },
      { id: "end", k: "text", p: { truncate: "end", spans: ["Full ", { t: "span", s: "strong" }, { t: "hidden", s: "hide" }] } },
      { id: "named", k: "text", p: { wrap: "none", title: "Explicit title", spans: ["Other text"] } },
      { id: "two", k: "md", p: { text: "![cover](https://example.invalid/external.png)\n\n<script>alert(1)</script>\n\n- [x] ready\n\n| Name | Risk |\n| --- | ---: |\n| A | high |" } },
    ] }]] } });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  expect(shadow.querySelector(".sf-text.nowrap .sf-t-path .dir")?.textContent).toBe("src/");
  expect(shadow.querySelector(".sf-text")?.textContent).not.toContain("ignored");
  expect(shadow.querySelector('[data-id="one"]')?.getAttribute("title")).toBe("Words src/ui.tsNoSafe");
  expect(shadow.querySelector('[data-id="end"]')?.getAttribute("title")).toBe("Full span");
  expect(shadow.querySelector('[data-id="named"]')?.getAttribute("title")).toBe("Explicit title");
  expect([...shadow.querySelectorAll("a[href]")].map(a => a.getAttribute("href"))).toEqual(["https://example.invalid/"]);
  expect(shadow.querySelector("img, script")).toBeNull();
  expect(shadow.querySelector(".md-html")?.textContent).toContain("<script>");
  expect(shadow.querySelector(".md-img-alt")?.textContent).toContain("cover");
  expect(shadow.querySelector(".task.done .cb")?.getAttribute("aria-checked")).toBe("true");
  expect(shadow.querySelector(".tbl tr td:last-child")?.getAttribute("style")).toContain("text-align: right");
  expect(shadow.querySelector(".sev.high")?.textContent).toBe("high");
  act(() => tsp.dispose());
});
