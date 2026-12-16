// @vitest-environment jsdom
import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { afterEach, beforeAll, beforeEach, expect, test } from "vitest";
import { applyValues, values } from "../core";
import { FrameDemo } from "../screens/frame/FrameDemo";
import { NOT_IN_TSP, sample } from "../screens/frame/sample";

// jsdom lays nothing out: matchMedia answers from a width the test sets
let width = 1440;
const lists = new Set<() => void>();
const setWidth = (w: number) => act(() => { width = w; lists.forEach((f) => f()); });
beforeAll(() => {
  window.matchMedia = ((q: string) => {
    const max = Number(/max-width:\s*(\d+)px/.exec(q)?.[1] ?? Infinity);
    return {
      get matches() { return width <= max; },
      media: q,
      addEventListener: (_: string, f: () => void) => lists.add(f),
      removeEventListener: (_: string, f: () => void) => lists.delete(f),
    };
  }) as unknown as typeof window.matchMedia;
  globalThis.ResizeObserver ??= class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
});
beforeEach(() => { width = 1440; });
afterEach(cleanup);

const page = (desk: number | null = null, sent: string[] = []) => render(<FrameDemo theme="github-light" onTheme={() => {}} desk={desk} onSend={(x) => sent.push(x)} />);
const desk = () => screen.getByRole("complementary", { name: "Decision desk" });
const title = () => within(desk()).getByRole("heading", { level: 2 }).textContent;

for (const theme of ["github-light", "github-dark"]) {
  for (const id of [43, 127, 131]) {
    test(`the frame with decision ${id} on the desk has no axe violations in ${theme}`, async () => {
      applyValues(values, theme);
      const { container } = page(id);
      // colour contrast is not computed by jsdom; values.test checks every text role against its grounds
      const res = await axe.run(container, { rules: { "color-contrast": { enabled: false } } });
      expect(res.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`)).toEqual([]);
    });
  }
}

test("the desk shows a delivery, a plan and a permission whole", async () => {
  const user = userEvent.setup();
  page(43);
  const d = within(desk());
  expect(title()).toBe("Preview the saved report");
  expect(d.getByText("2 of 3 checked by finch")).toBeTruthy();
  expect(d.getByText("No review checks this. Check it yourself before you approve.")).toBeTruthy();
  expect(d.getByText("finch checked: The saved report is byte-for-byte unchanged.")).toBeTruthy();
  expect(d.getByText(/The new title is unrelated/)).toBeTruthy();
  expect(d.getByRole("region", { name: "Changes in demo/report.ts" })).toBeTruthy();
  await user.click(d.getByRole("button", { name: /demo\/fixtures\/legacy\.txt/ }));
  expect(d.getByRole("region", { name: "Changes in demo/fixtures/legacy.txt" })).toBeTruthy();
  expect(d.getByText("1 of 3 waiting")).toBeTruthy();

  await user.click(d.getByRole("button", { name: "Next waiting" }));
  expect(title()).toBe("Verify the offline queue without changing it");
  expect(within(desk()).getByRole("table")).toBeTruthy();
  await user.click(within(desk()).getByRole("button", { name: "Next waiting" }));
  expect(title()).toBe("Run the fixture comparison");
  expect(within(desk()).getByText("fixture-check demo/fixtures/queue.json")).toBeTruthy();
  expect(within(desk()).getByRole("button", { name: "Allow once" })).toBeTruthy();
});

test("new work that arrives does not change the card open on the desk", async () => {
  const user = userEvent.setup();
  page(127);
  expect(screen.getAllByRole("button", { name: /^(Review|Plan|Permission) / })).toHaveLength(3);
  await user.click(screen.getByRole("button", { name: "Add a sample ask" }));
  expect(title()).toBe("Verify the offline queue without changing it");
  expect(within(desk()).getByText("2 of 4 waiting")).toBeTruthy();
  const waits = screen.getByRole("group", { name: "What waits for you" });
  expect(within(waits).getAllByRole("button")).toHaveLength(4);
  expect(within(waits).getByRole("button", { current: true }).textContent).toContain("Verify the offline queue");
});

test("send back needs a reason; an answer goes to the next one and the focus stays on the desk", async () => {
  const user = userEvent.setup();
  const sent: string[] = [];
  page(43, sent);
  await user.click(within(desk()).getByRole("button", { name: "Send back" }));
  expect(sent).toEqual([]);
  const why = within(desk()).getByRole("textbox", { name: /Why it goes back/ });
  expect(why.getAttribute("aria-invalid")).toBe("true");
  expect(document.activeElement).toBe(why);
  await user.type(why, "Check the empty report");
  await user.click(within(desk()).getByRole("button", { name: "Send back" }));
  expect(sent).toEqual(["Send back review 43: Check the empty report"]);
  expect(title()).toBe("Verify the offline queue without changing it");
  expect(desk().contains(document.activeElement)).toBe(true);
});

test("the keyboard opens the desk from what waits, Esc closes it and the focus comes back", async () => {
  const user = userEvent.setup();
  page();
  const pill = within(screen.getByRole("group", { name: "What waits for you" })).getByRole("button", { name: /Permission/ });
  pill.focus();
  await user.keyboard("{Enter}");
  expect(title()).toBe("Run the fixture comparison");
  expect(document.activeElement?.textContent).toBe("Run the fixture comparison");
  await user.tab();
  expect(desk().contains(document.activeElement)).toBe(true);
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("complementary", { name: "Decision desk" })).toBeNull();
  expect(document.activeElement).toBe(pill);
});

test("narrow: the desk covers the talk; closing it leaves the talk and the draft as they were", async () => {
  const user = userEvent.setup();
  setWidth(360);
  page();
  const stream = screen.getByLabelText("The group's talk");
  const box = screen.getByRole("textbox", { name: "Message to the group" }) as HTMLTextAreaElement;
  await user.clear(box);
  await user.type(box, "yarım kalan taslak");
  stream.scrollTop = 420;
  const read = stream.scrollTop;
  await user.click(within(screen.getByRole("group", { name: "What waits for you" })).getByRole("button", { name: /Review/ }));
  expect(title()).toBe("Preview the saved report");
  // what waits is on the desk; the talk is under it, kept and out of reach
  expect(within(desk()).getByRole("group", { name: "What waits for you" })).toBeTruthy();
  expect(stream.closest("main")?.hasAttribute("inert")).toBe(true);
  await user.click(within(desk()).getByRole("button", { name: "Talk" }));
  expect(screen.getByLabelText("The group's talk")).toBe(stream);
  expect(stream.scrollTop).toBe(read);
  expect(screen.getByRole("textbox", { name: "Message to the group" })).toBe(box);
  expect(box.value).toBe("yarım kalan taslak");
  expect(stream.closest("main")?.hasAttribute("inert")).toBe(false);
});

test("narrow: what waits moves onto the desk and back; Esc gives the focus to the same item in the dock", async () => {
  const user = userEvent.setup();
  setWidth(360);
  page();
  const dock = () => within(screen.getByRole("group", { name: "What waits for you" }));
  dock().getByRole("button", { name: /Review/ }).focus();
  await user.keyboard("{Enter}");
  expect(title()).toBe("Preview the saved report");
  expect(desk().contains(document.activeElement)).toBe(true);
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("complementary", { name: "Decision desk" })).toBeNull();
  expect(document.activeElement).toBe(dock().getByRole("button", { name: /Review/ }));
});

test("narrow: a task picked in the drawer closes the drawer, opens the desk, and Esc goes back to the Tasks button", async () => {
  const user = userEvent.setup();
  setWidth(360);
  page();
  const rail = screen.getByRole("complementary", { name: /tasks/ });
  const btn = screen.getByRole("button", { name: "Tasks" });
  await user.click(btn);
  // while the drawer is open, what it covers is out of reach
  expect(screen.getByLabelText("The group's talk").closest("main")?.hasAttribute("inert")).toBe(true);
  await user.click(within(rail).getByRole("button", { name: /Preview the saved report/ }));
  expect(rail.hasAttribute("inert")).toBe(true);
  expect(document.activeElement?.textContent).toBe("Preview the saved report");
  expect(desk().hasAttribute("inert")).toBe(false);
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("complementary", { name: "Decision desk" })).toBeNull();
  expect(document.activeElement).toBe(btn);
});

test("mid: with the desk open, another decision picked in the drawer closes it and takes the focus; what the drawer covers is out of reach", async () => {
  const user = userEvent.setup();
  setWidth(1000);
  page();
  await user.click(within(screen.getByRole("group", { name: "What waits for you" })).getByRole("button", { name: /Review/ }));
  expect(title()).toBe("Preview the saved report");
  const rail = screen.getByRole("complementary", { name: /tasks/ });
  const btn = screen.getByRole("button", { name: "Tasks" });
  await user.click(btn);
  for (const covered of [desk(), screen.getByLabelText("The group's talk").closest("main"), screen.getByRole("contentinfo", { name: "Status" })]) expect(covered?.hasAttribute("inert")).toBe(true);
  await user.click(within(rail).getByRole("button", { name: /Verify the offline queue without changing it/ }));
  expect(rail.hasAttribute("inert")).toBe(true);
  expect(desk().hasAttribute("inert")).toBe(false);
  expect(screen.getByRole("contentinfo", { name: "Status" }).hasAttribute("inert")).toBe(false);
  expect(title()).toBe("Verify the offline queue without changing it");
  expect(document.activeElement?.textContent).toBe("Verify the offline queue without changing it");
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("complementary", { name: "Decision desk" })).toBeNull();
  expect(document.activeElement).toBe(btn);
});

test("below the wide layout the rail is a drawer: out of reach until opened, Esc closes it", async () => {
  const user = userEvent.setup();
  setWidth(1000);
  page();
  const rail = screen.getByRole("complementary", { name: /tasks/ });
  expect(rail.hasAttribute("inert")).toBe(true);
  const btn = screen.getByRole("button", { name: "Tasks" });
  await user.click(btn);
  expect(rail.hasAttribute("inert")).toBe(false);
  expect(rail.contains(document.activeElement)).toBe(true);
  await user.keyboard("{Escape}");
  expect(rail.hasAttribute("inert")).toBe(true);
  expect(document.activeElement).toBe(btn);
});

test("the frame takes no browser shortcut", () => {
  page(43);
  for (const key of ["p", "f", "t", "l", "w"]) for (const target of [document.body, screen.getByRole("textbox", { name: "Message to the group" }), desk()]) {
    const ev = new KeyboardEvent("keydown", { key, ctrlKey: true, bubbles: true, cancelable: true });
    target.dispatchEvent(ev);
    expect(ev.defaultPrevented, `ctrl+${key}`).toBe(false);
    const meta = new KeyboardEvent("keydown", { key, metaKey: true, bubbles: true, cancelable: true });
    target.dispatchEvent(meta);
    expect(meta.defaultPrevented, `meta+${key}`).toBe(false);
  }
});

test("every sample field TSP lacks today is named, with what TSP has instead", () => {
  expect(Object.keys(NOT_IN_TSP).length).toBeGreaterThan(5);
  for (const [field, why] of Object.entries(NOT_IN_TSP)) expect(why.length, field).toBeGreaterThan(10);
  expect(sample.decisions.map((d) => d.type).sort()).toEqual(["delivery", "permission", "plan"]);
});
