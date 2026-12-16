// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { useState } from "react";
import { afterEach, beforeAll, expect, test } from "vitest";
import { applyValues, Button, Choices, Composer, Group, linkKind, Markdown, Popover, splitBlocks, values } from "../core";
import { Catalog } from "../screens/catalog/Catalog";

beforeAll(() => {
  // jsdom has no matchMedia or ResizeObserver; Radix and the catalog ask for them
  window.matchMedia ??= ((q: string) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia;
  globalThis.ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
});
afterEach(cleanup);

for (const theme of ["github-light", "github-dark"]) {
  test(`the catalog has no axe violations in ${theme}`, async () => {
    applyValues(values, theme);
    const { container } = render(<Catalog theme={theme} onTheme={() => {}} alt={false} />);
    // colour contrast is not computed by jsdom; values.test checks every text role against its grounds
    const res = await axe.run(container, { rules: { "color-contrast": { enabled: false } } });
    expect(res.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`)).toEqual([]);
  });
}

test("a button works from the keyboard, and a busy one ignores presses", async () => {
  const user = userEvent.setup();
  let n = 0;
  render(<><Button onClick={() => n++}>Approve</Button><Button busy onClick={() => n += 10}>Sending</Button></>);
  await user.tab();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Approve" }));
  await user.keyboard("{Enter}");
  await user.keyboard(" ");
  await user.tab();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Sending" }));
  await user.keyboard("{Enter}");
  expect(n).toBe(2);
});

test("a folded group opens and closes with the keyboard", async () => {
  const user = userEvent.setup();
  render(<Group summary="3 tool calls"><span>Read report.ts</span></Group>);
  await user.tab();
  const btn = screen.getByRole("button", { name: /3 tool calls/ });
  expect(btn.getAttribute("aria-expanded")).toBe("false");
  await user.keyboard("{Enter}");
  expect(btn.getAttribute("aria-expanded")).toBe("true");
  expect(screen.getByText("Read report.ts")).toBeTruthy();
  await user.keyboard(" ");
  expect(btn.getAttribute("aria-expanded")).toBe("false");
});

test("a popover opens from the keyboard, Esc closes it and focus comes back", async () => {
  const user = userEvent.setup();
  render(<Popover label="Appearance" trigger={<Button>Appearance</Button>}><Button>Dark</Button></Popover>);
  await user.tab();
  await user.keyboard("{Enter}");
  const dialog = await screen.findByRole("dialog", { name: "Appearance" });
  expect(dialog.contains(document.activeElement)).toBe(true);
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Appearance" }));
});

test("a choice list moves with the arrow keys", async () => {
  const user = userEvent.setup();
  function Demo() {
    const [v, setV] = useState("a");
    return <Choices label="Pick one" value={v} onValueChange={setV} choices={[{ value: "a", label: "First" }, { value: "b", label: "Second" }, { value: "c", label: "Third", disabled: true }]} />;
  }
  render(<Demo />);
  await user.tab();
  expect(screen.getByRole("radio", { name: "First" }).getAttribute("aria-checked")).toBe("true");
  // Radix moves the focus a tick after keydown and checks the radio it lands on while the key is still down
  const arrow = async () => { await user.keyboard("{ArrowDown>}"); await new Promise((r) => setTimeout(r, 10)); await user.keyboard("{/ArrowDown}"); };
  await arrow();
  await waitFor(() => expect(screen.getByRole("radio", { name: "Second" }).getAttribute("aria-checked")).toBe("true"));
  await arrow(); // the disabled one is skipped
  await waitFor(() => expect(screen.getByRole("radio", { name: "First" }).getAttribute("aria-checked")).toBe("true"));
});

test("the composer sends with Enter, not with Shift+Enter, and keeps the text while busy", async () => {
  const user = userEvent.setup();
  const sent: string[] = [];
  function Demo({ busy }: { busy?: boolean }) {
    const [v, setV] = useState("");
    return <Composer value={v} onChange={setV} onSend={(x) => { sent.push(x); setV(""); }} busy={busy} />;
  }
  const { rerender } = render(<Demo />);
  await user.tab();
  await user.keyboard("çok güzel{Shift>}{Enter}{/Shift}ikinci satır");
  expect(sent).toEqual([]);
  await user.keyboard("{Enter}");
  expect(sent).toEqual(["çok güzel\nikinci satır"]);
  rerender(<Demo busy />);
  await user.keyboard("bekle{Enter}");
  expect(sent.length).toBe(1);
  expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("bekle");
});

test("member text cannot run code or load anything", () => {
  const { container } = render(
    <Markdown source={"<script>window.hit = 1</script>\n\n<img src=x onerror=\"window.hit=1\">\n\n[a](javascript:alert(1)) [b](JAVA\tSCRIPT:alert(1)) [c](data:text/html,x) [d](//evil.example) [e](https://example.com) [f](./docs/a.md)\n\n![remote](https://example.com/x.png)\n\n<iframe src=\"https://example.com\"></iframe>"} />,
  );
  for (const tag of ["script", "img", "iframe", "object", "embed", "link", "style"]) expect(container.querySelector(tag), tag).toBeNull();
  for (const el of container.querySelectorAll("*")) for (const a of el.attributes) expect(a.name, el.outerHTML).not.toMatch(/^on/);
  const links = [...container.querySelectorAll("a")].map((a) => [a.getAttribute("href"), a.getAttribute("target"), a.getAttribute("rel")]);
  expect(links).toEqual([["https://example.com", "_blank", "noopener noreferrer"]]);
  expect(container.querySelector("button")).toBeNull(); // no onOpen: a path is text
  expect(container.textContent).toContain("<script>");
  expect(within(container).getByText("remote (https://example.com/x.png)")).toBeTruthy();
  expect(linkKind(" javascript:x")).toBe("none");
  expect(linkKind("mailto:a@b.c")).toBe("web");
  expect(linkKind("src/main.rs")).toBe("path");
  expect(linkKind("//evil.example")).toBe("none");
});

test("a path link opens through onOpen only", async () => {
  const user = userEvent.setup();
  const opened: string[] = [];
  render(<Markdown source="See [main](src/main.rs) and [x](//evil.example)." onOpen={(p) => opened.push(p)} />);
  expect(document.querySelector("a")).toBeNull();
  await user.tab();
  await user.keyboard("{Enter}");
  expect(opened).toEqual(["src/main.rs"]);
  expect(screen.getAllByRole("button")).toHaveLength(1);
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
  const { container, rerender } = render(<Markdown source={"See [plan][r].\n\nOther details.\n\n"} />);
  expect(container.querySelector("a")).toBeNull();
  rerender(<Markdown source={LATE_DEF} />);
  expect(container.querySelector("a")?.getAttribute("href")).toBe("https://example.com/");
});

test("while a reply streams, its finished blocks are not drawn again and each part costs about the same", () => {
  const para = (i: number) => `Paragraph ${i} keeps the order of every batch across reconnects, with \`code\` and **weight**.\n\n`;
  let full = "";
  for (let i = 0; full.length < 50_000; i++) full += para(i);
  const { container, rerender } = render(<Markdown source={full.slice(0, 200)} />);
  const firstBlock = container.querySelector(".c-md > p")!;
  const changes: MutationRecord[] = [];
  const watch = new MutationObserver((r) => changes.push(...r));
  watch.observe(firstBlock, { subtree: true, childList: true, characterData: true, attributes: true });
  const times: number[] = [];
  for (let n = 240; n <= full.length; n += 40) {
    const t0 = performance.now();
    rerender(<Markdown source={full.slice(0, n)} />);
    times.push(performance.now() - t0);
  }
  watch.disconnect();
  expect(changes.length).toBe(0);
  expect(container.querySelector(".c-md > p")).toBe(firstBlock);
  const tenth = Math.floor(times.length / 10);
  const median = (xs: number[]) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
  const early = median(times.slice(tenth, 2 * tenth)), late = median(times.slice(-tenth));
  console.log(`markdown stream: ${times.length} parts of 40 chars to ${full.length} chars; median per part ${early.toFixed(3)} ms early, ${late.toFixed(3)} ms late`);
  expect(late).toBeLessThan(early * 2 + 0.5); // before pages: 0.47 ms early, 1.85 ms late
});

test("the @ list keeps the focus in the text: arrows choose, Enter takes, Esc closes", async () => {
  const user = userEvent.setup();
  const sent: string[] = [];
  const members = ["cedar", "finch", "moss"];
  function Demo() {
    const [v, setV] = useState("");
    return <Composer value={v} onChange={setV} onSend={(x) => sent.push(x)} suggest={(trigger, q) => trigger === "@" ? members.filter((m) => m.startsWith(q)).map((m) => ({ id: m, label: m, insert: "@" + m })) : []} />;
  }
  render(<Demo />);
  const box = screen.getByRole("textbox") as HTMLTextAreaElement;
  await user.click(box);
  await user.keyboard("hi @");
  expect(screen.getAllByRole("option")).toHaveLength(3);
  expect(document.activeElement).toBe(box);
  await user.keyboard("{ArrowDown}");
  const active = box.getAttribute("aria-activedescendant")!;
  expect(document.getElementById(active)?.textContent).toBe("finch");
  await user.keyboard("{Enter}");
  expect(box.value).toBe("hi @finch ");
  expect(screen.queryByRole("listbox")).toBeNull();
  expect(sent).toEqual([]); // Enter took the choice, it did not send
  await user.keyboard("@m");
  expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual(["moss"]);
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("listbox")).toBeNull();
  expect(box.value).toBe("hi @finch @m");
});

test("the @ list closes when the caret leaves its word, by key or by mouse", async () => {
  const user = userEvent.setup();
  const sent: string[] = [];
  function Demo() {
    const [v, setV] = useState("");
    return <Composer value={v} onChange={setV} onSend={(x) => sent.push(x)} suggest={(trigger) => trigger === "@" ? [{ id: "finch", label: "finch", insert: "@finch" }] : []} />;
  }
  render(<Demo />);
  const box = screen.getByRole("textbox") as HTMLTextAreaElement;
  await user.click(box);
  await user.keyboard("merhaba @");
  expect(screen.getAllByRole("option")).toHaveLength(1);
  await user.keyboard("{Home}");
  expect(screen.queryByRole("listbox")).toBeNull();
  await user.keyboard("{Enter}");
  expect(box.value).toBe("merhaba @"); // Enter sent; it did not put @finch in
  expect(sent).toEqual(["merhaba @"]);
  await user.keyboard("{End}");
  await user.keyboard("x{Backspace}"); // typing at the word's end opens the list again
  expect(screen.getAllByRole("option")).toHaveLength(1);
  await user.pointer({ target: box, offset: 2, keys: "[MouseLeft]" });
  expect(screen.queryByRole("listbox")).toBeNull();
  await user.keyboard("{Tab}");
  expect(box.value).toBe("merhaba @");
});

test("Enter while a letter is still being composed does not send", () => {
  const sent: string[] = [];
  render(<Composer value="yaz" onChange={() => {}} onSend={(x) => sent.push(x)} />);
  const box = screen.getByRole("textbox");
  fireEvent.keyDown(box, { key: "Enter", isComposing: true });
  fireEvent.keyDown(box, { key: "Enter", keyCode: 229 });
  expect(sent).toEqual([]);
  fireEvent.keyDown(box, { key: "Enter" });
  expect(sent).toEqual(["yaz"]);
});
