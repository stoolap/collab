// @vitest-environment jsdom
import { act, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import { mountTsp, type NodeView } from "../tsp";
import { MarkdownView } from "../tsp/kinds/markdown";
import { TextView } from "../tsp/kinds/text";
import { isPaneReport } from "./tsp-fixture";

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
      ...["start", "middle"].flatMap(truncate => [
        { id: `${truncate}-named`, k: "text", p: { truncate, title: "Explicit title", text: "Other text" } },
        { id: `${truncate}-path`, k: "text", p: { truncate, title: "src/ui.ts", text: "src/ui.ts" } },
      ]),
      { id: "two", k: "md", p: { text: "![cover](https://example.invalid/external.png)\n\n<script>alert(1)</script>\n\n- [x] ready\n\n| Name | Risk |\n| --- | ---: |\n| A | high |" } },
    ] }]] } });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  expect(shadow.querySelector(".cb-text.nowrap .cb-t-path .dir")?.textContent).toBe("src/");
  expect(shadow.querySelector(".cb-text")?.textContent).not.toContain("ignored");
  expect(shadow.querySelector('[data-id="one"]')?.getAttribute("title")).toBe("Words src/ui.tsNoSafe");
  expect(shadow.querySelector('[data-id="end"]')?.getAttribute("title")).toBe("Full span");
  expect(shadow.querySelector('[data-id="named"]')?.getAttribute("title")).toBe("");
  expect(shadow.querySelector('[data-id="named"]')?.getAttribute("data-tip")).toBe("Explicit title");
  for (const truncate of ["start", "middle"]) {
    const named = shadow.querySelector(`[data-id="${truncate}-named"]`)!;
    const path = shadow.querySelector(`[data-id="${truncate}-path"]`)!;
    expect([named.getAttribute("title"), named.getAttribute("data-tip"), named.getAttribute("aria-description")])
      .toEqual(["", "Explicit title", "Explicit title"]);
    expect([path.getAttribute("title"), path.getAttribute("data-tip")]).toEqual(["src/ui.ts", null]);
  }
  expect([...shadow.querySelectorAll("a[href]")].map(a => a.getAttribute("href"))).toEqual(["https://example.invalid/"]);
  expect(shadow.querySelector("img, script")).toBeNull();
  expect(shadow.querySelector(".md-html")?.textContent).toContain("<script>");
  expect(shadow.querySelector(".md-img-alt")?.textContent).toContain("cover");
  expect(shadow.querySelector(".task.done .cb")?.getAttribute("aria-checked")).toBe("true");
  expect(shadow.querySelector(".tbl tr td:last-child")?.getAttribute("style")).toContain("text-align: right");
  expect(shadow.querySelector(".sev.high")?.textContent).toBe("high");
  act(() => tsp.dispose());
});

test("an attachment mention opens its whole path when the project path has spaces, `<`, `>` and `_`", () => {
  // jsdom has no modal dialogs; the preview opens one.
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) { this.removeAttribute("open"); };
  const host = document.createElement("main");
  document.body.append(host);
  const imagePath = vi.fn(() => new Promise<Uint8Array<ArrayBuffer>>(() => {}));
  const tsp = mountTsp(host, { send() {}, imagePath });
  const path = "/home/u/project <not-html>/my_shots/115a/attachments/c0de/image.png";
  act(() => {
    tsp.accept({ dir: "out", verb: "o", body: { id: "s" } });
    tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "msg", k: "md", p: { text: `See [image: ${path} (open it with Read)] and <b>bold</b>` } },
    ] }]] } });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const links = shadow.querySelectorAll<HTMLElement>(".cb-path-image");
  expect([...links].map(link => link.title)).toEqual([path]);
  expect(shadow.querySelector('[data-id="msg"]')?.textContent).toContain("<b>bold</b>");
  act(() => links[0].click());
  expect(imagePath).toHaveBeenCalledWith(path, expect.any(AbortSignal));
  act(() => tsp.dispose());
  host.remove();
});

test("a code block's Copy puts the raw code on the clipboard, says so, and sends the program nothing", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: unknown[] = [];
  const tsp = mountTsp(host, { send: message => { if (message.verb === "e" && !isPaneReport(message)) sent.push(message.body); } });
  const user = userEvent.setup();
  const source = "  if (!rows.length) {\n\treturn header(report);\n  }";
  act(() => {
    tsp.accept({ dir: "out", verb: "o", body: { id: "s" } });
    tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "reply", k: "md", p: { text: "Fixed:\n\n```TS title=a.ts\n" + source + "\n```\n\n```\nplain\n```" } },
    ] }]] } });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const [first, plain] = [...shadow.querySelectorAll<HTMLElement>(".code")];
  expect([...shadow.querySelectorAll(".code-head > span")].map(label => label.textContent)).toEqual(["ts", "text"]);
  const copy = first.querySelector<HTMLButtonElement>(".code-copy")!;
  expect(fireEvent.pointerDown(copy)).toBe(false);
  await user.click(copy);
  expect(await navigator.clipboard.readText()).toBe(source);
  expect(copy.textContent).toBe("Copied");
  expect(copy.classList.contains("copied")).toBe(true);
  expect(sent).toEqual([]);

  await act(() => new Promise(resolve => setTimeout(resolve, 1600)));
  expect(copy.textContent).toBe("Copy");
  expect(copy.classList.contains("copied")).toBe(false);

  const refuse = vi.spyOn(navigator.clipboard, "writeText").mockRejectedValue(new Error("denied"));
  const other = plain.querySelector<HTMLButtonElement>(".code-copy")!;
  other.focus();
  await user.keyboard("{Enter}");
  expect(refuse).toHaveBeenCalledWith("plain");
  expect(other.textContent).toBe("Copy failed");
  expect(other.classList.contains("failed")).toBe(true);
  expect(sent).toEqual([]);
  refuse.mockRestore();
  act(() => tsp.dispose());
  host.remove();
});

test("a streamed code block keeps its head and button while code arrives", () => {
  const host = document.createElement("main");
  const tsp = mountTsp(host, { send() {} });
  act(() => {
    tsp.accept({ dir: "out", verb: "o", body: { id: "s" } });
    tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "md", k: "md", p: { text: "```ts\nconst a", stream: true } },
    ] }]] } });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const button = shadow.querySelector(".code-copy");
  act(() => tsp.accept({ dir: "out", verb: "f", body: { sf: "s", s: 2, ops: [["text", "md", "append", " = 1;\nconst b = 2;"]] } }));
  expect(shadow.querySelector(".code-copy")).toBe(button);
  expect(shadow.querySelector(".code-head > span")?.textContent).toBe("ts");
  expect(shadow.querySelector("pre code")?.textContent).toBe("const a = 1;\nconst b = 2;");
  act(() => tsp.dispose());
});
