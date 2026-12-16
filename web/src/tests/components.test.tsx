// @vitest-environment jsdom
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { useState } from "react";
import { afterEach, beforeAll, expect, test } from "vitest";
import { applyValues, Button, Choices, Composer, Group, Markdown, Popover, safeHref, values } from "../core";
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
  const hrefs = [...container.querySelectorAll("a")].map((a) => a.getAttribute("href"));
  expect(hrefs).toEqual(["https://example.com", "./docs/a.md"]);
  expect(container.textContent).toContain("<script>");
  expect(within(container).getByText("remote")).toBeTruthy();
  expect(safeHref(" javascript:x")).toBeNull();
  expect(safeHref("mailto:a@b.c")).toBe("mailto:a@b.c");
});
