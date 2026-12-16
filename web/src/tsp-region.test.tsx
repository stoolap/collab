// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import registry from "../registry.json";
import { Surface } from "./engine";
import { Replay } from "./engine/replay";
import { parseRecording } from "./link";
import { bindings, roleBadges, TspRegion } from "./screens/tsp-region";
import { TspStore } from "./screens/tsp-store";

afterEach(cleanup);

const add = (id: string, kind: string, props: object = {}, c?: object[], parent = "s1") => ["add", id, parent, null, { id, k: kind, p: props, c }];
const button = (id = "a", action = "approve-a", label = "Approve A", props: object = {}) => add(id, "button", { text: label, actions: { click: action }, ...props });
function setup(id?: string) {
  const surface = new Surface("s1", registry);
  const send = vi.fn();
  const onDraw = vi.fn();
  const store = new TspStore(registry, send);
  store.update(surface);
  const view = render(<TspRegion store={store} id={id} onDraw={onDraw} />);
  let seq = 0;
  const apply = (ops: unknown[], sequence = ++seq) => act(() => store.update(surface, surface.apply(sequence, ops)));
  return { apply, container: view.container, onDraw, send };
}

test("all claimed kinds and roles have a renderer and emit usable DOM", () => {
  expect(Object.fromEntries(Object.entries(bindings).map(([kind, value]) => [kind, value.props]))).toEqual(registry.kinds);
  expect(Object.keys(roleBadges).sort()).toEqual([...registry.roles].sort());
  const { apply, container } = setup();
  apply([
    add("ansi", "ansi", { text: "\u001b[31mExit code 1\u001b[0m" }),
    add("avatar", "avatar", { text: "Writer" }), button(),
    add("checklist", "checklist", { phases: [{ id: "tasks", items: [{ id: "43", text: "43 · Preview", status: "active", note: "@cedar" }] }] }),
    add("code", "code", { text: "let x = 1", lang: "Rust" }),
    add("col", "col", { role: "collab.for-me" }, [{ id: "col.child", k: "text", p: { text: "Column content" } }]),
    add("diff", "diff", { path: "demo/report.ts", hunks: [{ lines: ["+  added", "-  removed", "   kept"] }] }),
    add("editor", "editor", { text: "Draft" }), add("icon", "icon", { name: "inbox" }), add("kbd", "kbd", { keys: ["alt", "up"] }),
    add("md", "md", { role: "collab.for-me", text: "**Bold**" }),
    add("message", "message", { author: "@Author", time: "12:00", status: "done" }),
    add("questions", "questions", { items: [{ id: "0", prompt: "Keep the header?", choices: [{ value: "0", label: "Keep it" }] }] }),
    add("row", "row", {}, [{ id: "row.child", k: "text", p: { text: "Row content" } }]),
    add("section", "section", { head: "Thinking it over", collapsible: true, collapsed: true }, [{ id: "section.body", k: "md", p: { text: "A thought" } }]),
    add("seg", "seg", { title: "Segment label", text: "Segment" }),
    add("status", "status", {}, [{ id: "status.child", k: "text", p: { text: "Status content" } }]),
    add("text", "text", { text: "Text node", title: "Text label" }),
    add("toast", "toast", { label: "Notice", text: "Toast", sub: "Detail" }),
    add("tool", "tool", { title: "Tool", name: "write", status: "done", collapsible: true, collapsed: true },
      [{ id: "tool.child", k: "text", p: { text: "Folded output" } }]),
  ]);
  expect([...container.querySelectorAll<HTMLElement>(":scope > [data-kind]")].map(item => item.dataset.kind).sort()).toEqual(Object.keys(bindings).sort());
  expect(screen.getByRole("button", { name: "Approve A" }).hasAttribute("disabled")).toBe(false);
  expect(screen.getByRole("region", { name: "Rust" }).textContent).toContain("let x = 1");
  expect(screen.getByRole("region", { name: "Output" }).textContent).toBe("OutputExit code 1");
  expect(screen.getByRole("region", { name: "Changes in demo/report.ts" }).textContent).toContain("added");
  expect(screen.getByRole("region", { name: "Recorded draft (read only)" }).textContent).toContain("Draft");
  expect(screen.getByRole("radiogroup", { name: "Keep the header?" })).toBeTruthy();
  expect(screen.getByText("Bold").closest("strong")).toBeTruthy();
  expect(screen.getByText("Segment").title).toBe("Segment label");
  expect(screen.getByText("Text node").title).toBe("Text label");
  // the role a binding draws itself gets no badge; a column's role does
  expect(screen.getAllByText("For you")).toHaveLength(1);
  for (const label of ["Writer", "12:00", "Author", "done", "Notice", "Detail", "Column content", "Row content", "Status content", "alt+up", "43 · Preview"])
    expect(screen.getByText(label)).toBeTruthy();
  expect(screen.queryByText("Folded output")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Output" }));
  expect(screen.getByText("Folded output")).toBeTruthy();
  expect(screen.queryByText("A thought")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Thinking it over" }));
  expect(screen.getByText("A thought")).toBeTruthy();
});

test("only the chosen region draws and a markdown append redraws only its node", () => {
  const { apply, onDraw, container } = setup("main");
  apply([add("main", "col", {}, [{ id: "md", k: "md", p: { text: "First paragraph.\n\nWorking" } }, { id: "still", k: "tool", p: { title: "Other card" } }]), add("dock", "editor", { text: "Outside" })]);
  const paragraph = screen.getByText("First paragraph.");
  const card = screen.getByText("Other card");
  onDraw.mockClear();
  apply([["text", "md", "append", " 🧪"]]);
  expect(onDraw.mock.calls).toEqual([["md"]]);
  expect(screen.getByText("First paragraph.")).toBe(paragraph);
  expect(screen.getByText("Other card")).toBe(card);
  expect(screen.getByText("Working 🧪")).toBeTruthy();
  expect(container.querySelector('[data-node="dock"]')).toBeNull();
});

test("pending and unknown kinds show children but disable their actions; pending behavioral props block only their node", () => {
  const { apply, send } = setup();
  apply([
    add("pending", "chart", {}, [{ id: "pending.child", k: "button", p: { text: "Pending child", actions: { click: "bad" } } }]),
    add("unknown", "future", {}, [{ id: "unknown.child", k: "button", p: { text: "Unknown child", actions: { click: "bad" } } }]),
    add("tool", "tool", { ask: { allow: "Confirm" }, confirm: "card" }),
    add("scopes", "tool", { status: "ask", ask: { allow: "Scoped", text: "Choose a scope", scope: "always" } }),
    add("preview", "tool", { title: "Previewed command", status: "ask", ask: { allow: "Allow previewed" }, preview: { tail: 8 } }),
    button("disabled", "bad", "Disabled", { disabled: true }),
    button("bad", "bad", "Unknown property", { future: true }),
    button("good", "good", "Appearance only", { tone: "quiet", role: "future-role" }),
  ]);
  for (const label of ["Pending child", "Unknown child", "Confirm", "Scoped", "Allow previewed", "Disabled", "Unknown property"]) {
    const control = screen.getByRole("button", { name: label });
    expect(control.hasAttribute("disabled")).toBe(true);
    fireEvent.click(control);
  }
  expect(send).not.toHaveBeenCalled();
  expect(screen.getByText("Not yet rendered: chart")).toBeTruthy();
  expect(screen.getByText("Unknown kind: future")).toBeTruthy();
  expect(screen.getByText("Choose a scope")).toBeTruthy();
  expect(screen.getByText("Actions disabled: unsupported ask scopes.")).toBeTruthy();
  expect(screen.getByText("Actions disabled: unsupported preview.")).toBeTruthy();
  expect(screen.getByText("Unknown property: button.future")).toBeTruthy();
  expect(screen.getByText("Unknown role: future-role")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Appearance only" }));
  expect(send).toHaveBeenCalledWith({ surface: "s1", node: "good", action: "good" });
});

test("clicking B from focused A sends B on the first press", async () => {
  const user = userEvent.setup();
  const { apply, send } = setup();
  apply([button(), button("b", "approve-b", "Approve B")]);
  await user.tab();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Approve A" }));
  await user.click(screen.getByRole("button", { name: "Approve B" }));
  expect(send).toHaveBeenCalledExactlyOnceWith({ surface: "s1", node: "b", action: "approve-b" });
});

test.each(["pointer", "Enter", " "])("%s does not send a replaced action and sends at most once per frame", input => {
  const { apply, send } = setup();
  const name = (label: string) => screen.getByRole("button", { name: label });
  const press = (target: HTMLElement) => input === "pointer" ? fireEvent.pointerDown(target, { button: 0 }) : fireEvent.keyDown(target, { key: input });
  const release = (target: HTMLElement) => input === "pointer" ? fireEvent.click(target, { detail: 1 }) : fireEvent.keyUp(target, { key: input });
  apply([button()]);
  press(name("Approve A"));
  apply([["set", "a", { text: "Approve B", actions: { click: "approve-b" } }]]);
  release(name("Approve B"));
  expect(send).not.toHaveBeenCalled();

  press(name("Approve B"));
  apply([["del", "a"], button("b", "approve-c", "Approve C")]);
  release(name("Approve C"));
  expect(send).not.toHaveBeenCalled();

  press(name("Approve C"));
  release(name("Approve C"));
  expect(send).toHaveBeenCalledExactlyOnceWith({ surface: "s1", node: "b", action: "approve-c" });
  expect(name("Approve C").hasAttribute("disabled")).toBe(true);
  press(name("Approve C"));
  release(name("Approve C"));
  expect(send).toHaveBeenCalledTimes(1);
  apply([]);
  expect(name("Approve C").hasAttribute("disabled")).toBe(false);
  press(name("Approve C"));
  apply([], 99);
  release(name("Approve C"));
  expect(send).toHaveBeenCalledTimes(1);
  expect(name("Approve C").hasAttribute("disabled")).toBe(true);
});

const short = "fixtures/short.jsonl";
const long = process.env.COLLAB_WEB_LONG_FIXTURE;
function checkFixture(name: string, path: string) {
  const send = vi.fn();
  const store = new TspStore(registry, send);
  const view = render(<TspRegion store={store} id="main" />);
  let lastFrame = 0;
  const replay = new Replay(registry, {
    update(surface, delta) {
      act(() => store.update(surface, delta));
      lastFrame = surface.sequence;
      expect(surface.error).toBeUndefined();
      const visit = (id: string) => {
        const node = surface.node(id)!;
        expect(surface.inspect(node).warnings).toEqual([]);
        node.children.forEach(visit);
      };
      surface.roots.forEach(visit);
    },
    close: () => {}, // Keep the last view in the demo and test.
    warn: message => { throw new Error(message); },
  });
  for (const message of parseRecording(readFileSync(path, "utf8"))) replay.accept(message);
  expect(lastFrame).toBe(name === "short" ? 4 : 15);
  const main = view.container.querySelector<HTMLElement>('[data-node="main"]');
  expect(main).toBeTruthy();
  if (name === "short") {
    const group = within(main!);
    expect(main?.querySelector('[data-node="main.0.plan.approve0"]')).toBeNull();
    expect(group.getAllByRole("button", { name: "Approve" })).toHaveLength(1);
    fireEvent.click(group.getByRole("button", { name: "Review" }));
    expect(send).toHaveBeenCalledExactlyOnceWith({ surface: "s1", node: "main.2.plan.plan.review", action: "click" });
    // a running call's output is open
    expect(group.getByRole("button", { name: "Output" }).getAttribute("aria-expanded")).toBe("true");
    expect(group.getByText("Second line: ölçüm 🧪", { exact: false })).toBeTruthy();
  } else expect(main?.querySelector('[data-node="main.0"]')).toBeNull();
}
test("every node, property and role in the short SDK fixture is accounted for", () => checkFixture("short", short));
test.skipIf(!long)("every node, property and role in the long SDK fixture is accounted for", () => checkFixture("long", long!));
