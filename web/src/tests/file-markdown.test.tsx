// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, expect, test, vi } from "vitest";
import { Surface } from "../engine";
import { FileLinks } from "../tsp/kinds/file-link";
import { FileViewer } from "../tsp/kinds/file-viewer";
import { ViewStore } from "../tsp/store";
import { fixture } from "./tsp-fixture";

afterEach(cleanup);
beforeAll(() => {
  HTMLDialogElement.prototype.showModal ??= function () { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close ??= function () { this.removeAttribute("open"); };
});

const header = `<div align="center">
  <img src="assets/logo.svg" alt="collab logo" width="200">

  <h1>collab</h1>

  <p>
    <a href="#install">Install</a> •
    <a href="https://example.invalid/releases">Releases</a>
  </p>
</div>`;

function preview(source: string, path = "README.md", delay?: (path: string) => Promise<void> | undefined) {
  const read = vi.fn(async (path: string) => {
    await delay?.(path);
    return path.endsWith(".svg") ? '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 72 68"><circle cx="36" cy="34" r="4"/></svg>' : source;
  });
  const image = vi.fn(async () => { throw new Error("No raster fixture"); });
  const open = vi.fn(async () => true);
  const store = new ViewStore(new Surface("s"), {}, () => {}, { features: new Set(), keys: { kitty: false, paste: false }, mac: false, write() {} });
  const view = render(<FileLinks.Provider value={{ root: "/project", open }}>
    <FileViewer path={path} root="/project" store={store} provider={{ read, image, list: async () => ({ entries: [], more: 0 }) }}
      close={() => {}} reveal={() => {}} guard={{ current: undefined }} />
  </FileLinks.Provider>);
  return { ...view, read, image, open };
}

test("the README's HTML banner renders only in the file viewer", async () => {
  const source = `${header}\n\nA member of\nthe group.\n\n## Install`;
  const file = preview(source);
  const dialog = within(file.getByRole("dialog"));
  const heading = await dialog.findByRole("heading", { name: "collab", level: 1 });
  expect(heading.parentElement?.style.textAlign).toBe("center");
  expect(heading.id).toBe("html-h-collab");
  expect(dialog.getByRole("link", { name: "Install" }).getAttribute("href")).toBe("#install");
  expect(dialog.getByRole("link", { name: "Releases" }).getAttribute("rel")).toContain("noopener");
  await waitFor(() => expect(dialog.getByRole("img", { name: "collab logo" })).toBeTruthy());
  expect(file.read).toHaveBeenCalledWith("assets/logo.svg", expect.any(AbortSignal));
  const stream = fixture('{"t":0,"dir":"out","verb":"o","body":{"id":"s1"}}\n');
  stream.frame(1, [["add", "prose", "s1", null, { id: "prose", k: "md", p: { text: source } }]]);
  expect(stream.node("prose").querySelector("h1, img, svg")).toBeNull();
  expect(stream.node("prose").textContent).toContain('<div align="center">');
});

test("HTML produces only allowed output and uses document-relative links", async () => {
  const source = `<div align="justify" style="position:fixed" onclick="alert(0)">
  <script>hidden script</script><style>hidden style</style><iframe src="https://example.invalid/frame">hidden frame</iframe>
  <!-- hidden comment -->
  <a href="java&#9;script:alert(1)">Bad scheme</a><a href="data:text/html,hi">Data link</a>
  <a href="../LICENSE" target="same" rel="opener">Local link</a>
  <img src="https://example.invalid/remote.png" alt="Remote"><img src="/absolute.png" alt="Absolute">
  <img src="../../outside.png" alt="Outside"><img src="%2F%2Fexample.invalid/p.png" alt="Network path">
  <details><summary>More</summary><table><tr><th>Column</th></tr><tr><td>Cell</td></tr></table></details>
</div>

Inline <kbd>**key**</kbd> then \`<sup>literal</sup>\`.

Soft
wrap, two spaces\x20\x20
and a slash\\
both break.`;
  const file = preview(source, "docs/README.md");
  const dialog = within(file.getByRole("dialog"));
  const heading = await dialog.findByRole("columnheader", { name: "Column" });
  const body = file.container.querySelector(".sf-file-markdown")!;
  expect(heading.closest("details")?.querySelector("summary")?.textContent).toBe("More");
  expect(body.querySelector("[align], [style], [onclick], script, style, iframe, img, a[href]")).toBeNull();
  expect(body.textContent).not.toContain("hidden");
  expect(body.textContent).toContain("Bad schemeData link");
  for (const alt of ["Remote", "Absolute", "Outside", "Network path"]) expect(dialog.getByText(alt)).toBeTruthy();
  expect(file.read.mock.calls.map(call => call[0])).toEqual(["docs/README.md"]);
  expect(file.image).not.toHaveBeenCalled();
  fireEvent.click(dialog.getByRole("link", { name: "Local link" }));
  expect(file.open).toHaveBeenCalledWith(expect.objectContaining({ path: "LICENSE" }));
  expect(body.querySelector("kbd > strong")?.textContent).toBe("key");
  expect(body.querySelector("code")?.textContent).toBe("<sup>literal</sup>");
  expect(body.querySelectorAll("p br")).toHaveLength(2);
});

test("HTML that exceeds the depth limit stays inert", async () => {
  const file = preview(`${"<div>".repeat(100)}<img src="assets/logo.svg" alt="logo">${"</div>".repeat(100)}`);
  const { renderHtml } = await import("../tsp/kinds/markdown-html");
  const html = `${"<div>".repeat(100)}text${"</div>".repeat(100)}`;
  expect(renderHtml([{ html }], false, { link: vi.fn(), image: vi.fn() })).toBeUndefined();
  await waitFor(() => expect(file.container.querySelector(".md-html")?.textContent).toContain("<img"));
  expect(file.read.mock.calls.map(call => call[0])).toEqual(["README.md"]);
});

test("preview images share one read slot and closing skips a queued image", async () => {
  let finishFirst = () => {}, finishSecond = () => {};
  const first = new Promise<void>(resolve => { finishFirst = resolve; });
  const second = new Promise<void>(resolve => { finishSecond = resolve; });
  const source = `<div><img src="one.svg" alt="One"><img src="two.svg" alt="Two"><img src="three.svg" alt="Three"></div>`;
  const file = preview(source, "README.md", path => path === "one.svg" ? first : path === "two.svg" ? second : undefined);
  const paths = () => file.read.mock.calls.map(call => call[0]);
  await waitFor(() => expect(paths()).toEqual(["README.md", "one.svg"]));
  await act(async () => finishFirst());
  expect(paths()).toEqual(["README.md", "one.svg", "two.svg"]);
  expect(file.getByRole("img", { name: "One" })).toBeTruthy();
  file.unmount();
  await act(async () => finishSecond());
  expect(paths()).toEqual(["README.md", "one.svg", "two.svg"]);
});
