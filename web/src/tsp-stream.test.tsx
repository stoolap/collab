// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import registry from "../registry.json";
import { Markdown } from "./core";
import { Surface } from "./engine";
import { Replay } from "./engine/replay";
import { parseRecording } from "./link";
import { TspRegion } from "./screens/tsp-region";
import { TspStore } from "./screens/tsp-store";
import { TspStream } from "./screens/tsp-stream";

afterEach(cleanup);

const add = (id: string, kind: string, props: object = {}, c?: object[], parent = "main") => ["add", id, parent, null, { id, k: kind, p: props, c }];
const tool = (id: string, name: string, props: object = {}, c?: object[]) =>
  add(id, "tool", { name, title: `@cedar · ${name}`, status: "done", collapsible: true, collapsed: true, ...props }, c);

function setup() {
  const surface = new Surface("s1", registry);
  const send = vi.fn();
  const onDraw = vi.fn();
  const store = new TspStore(registry, send);
  store.update(surface);
  let seq = 0;
  const apply = (ops: unknown[]) => act(() => store.update(surface, surface.apply(++seq, ops)));
  apply([["add", "main", "s1", null, { id: "main", k: "col" }]]);
  const view = render(<TspStream store={store} id="main" onDraw={onDraw} />);
  return { apply, container: view.container, onDraw, send };
}
const order = (container: HTMLElement) => [...container.querySelectorAll<HTMLElement>(".t-stream > *")].map(item =>
  item.classList.contains("t-fold") ? `fold ${item.textContent}` : `${item.querySelector<HTMLElement>("[data-node]")?.dataset.node}${item.hidden ? " (folded)" : ""}`);

/** Plays the Paper Kite day: the talk in the stream, the dock's decisions through their own regions. */
function day(onDraw = vi.fn()) {
  const send = vi.fn();
  const store = new TspStore(registry, send);
  const view = render(<><TspStream store={store} id="main" onDraw={onDraw} /><TspRegion store={store} id="dock" /></>);
  const frames: { text?: string[]; draws: string[] }[] = [];
  const replay = new Replay(registry, {
    update(surface, delta) {
      onDraw.mockClear();
      act(() => store.update(surface, delta));
      for (const id of surface.roots) (function visit(node: string) {
        const n = surface.node(node)!;
        expect(surface.inspect(n).warnings, node).toEqual([]);
        n.children.forEach(visit);
      })(id);
      frames.push({ text: delta?.changes.every(c => c.type === "text") ? delta.changes.map(c => c.id) : undefined, draws: onDraw.mock.calls.map(([id]) => id) });
    },
    close: () => {}, // keep the last view, as the demo does
    warn: message => { throw new Error(message); },
  });
  const messages = [...parseRecording(readFileSync("fixtures/paper-kite.jsonl", "utf8"))];
  return { view, store, send, frames, play: (until = Infinity) => { for (const m of messages) if (m.t <= until) replay.accept(m); } };
}

test("the Paper Kite day plays whole: no placeholder, no warning, and a streamed reply redraws only its text", () => {
  const { view, frames, play } = day();
  play();
  expect(view.container.textContent!.match(/.{0,60}(Not yet rendered|Unknown kind|Actions disabled).{0,60}/g)).toBeNull();
  // a frame that only grows text (the thought, the Write, the reply) draws at most the nodes it grows;
  // the folded thought is not drawn at all
  const grown = frames.filter(f => f.text);
  expect(grown.length).toBeGreaterThan(50);
  for (const f of grown) for (const id of f.draws) expect(f.text).toContain(id);
  expect(new Set(grown.flatMap(f => f.draws))).toEqual(new Set(["main.24.live-code", "main.25.t"]));
});

test("the reply streamed in small pieces ends as the same page as the whole text drawn at once", () => {
  const { view, store, play } = day();
  play();
  const streamed = view.container.querySelector<HTMLElement>('[data-node="main.25.t"] .c-md')!;
  const whole = render(<Markdown source={String(store.node("main.25.t")!.props.text)} />);
  expect(streamed.innerHTML).toBe(whole.container.querySelector(".c-md")!.innerHTML);
});

test("a message is one line of square, name and time, then what was said in one column", () => {
  const { view, play } = day();
  play();
  const turn = within(view.container).getByRole("article", { name: "finch, 09:13:00 · review" });
  const head = turn.querySelector("header")!;
  expect(head.querySelector(".c-member-av")?.textContent).toBe("f");
  expect(head.textContent).toBe("ffinch09:13:00 · review");
  expect(turn.querySelector(".t-turn-body")?.textContent).toContain("The saved report is byte-for-byte unchanged.");
  // the avatar node is drawn once, in the head, not again in the body
  expect(turn.querySelector('.t-turn-body [data-kind="avatar"]')).toBeNull();
});

test("task events are lines, not cards; a merge reads as done", () => {
  const { view, play } = day();
  play();
  const merged = view.container.querySelector<HTMLElement>('[data-node="main.18"]')!;
  expect(merged.querySelector(".c-card")).toBeNull();
  expect(merged.querySelector(".t-event .c-status")?.getAttribute("data-tone")).toBe("ok");
  expect(merged.textContent).toContain("merged collab/cedar into main");
  const claimed = view.container.querySelector<HTMLElement>('[data-node="main.2"]')!;
  expect(claimed.querySelector(".c-card")).toBeNull();
});

test("settled calls fold under one line that names every changed file; a running or failed call splits the run in its place", () => {
  const { apply, container } = setup();
  apply([
    tool("a", "read", { target: "demo/report.ts", targetKind: "path" }),
    tool("b", "edit", { target: "demo/report.ts", targetKind: "path" }, [{ id: "b.diff", k: "diff", p: { path: "demo/report.ts", hunks: [{ lines: ["+one", "+two", "-old"] }] } }]),
    tool("c", "bash", { status: "error", exit: 1, target: "fixture-check", targetKind: "command" }),
    tool("d", "write", { target: "demo/preview.txt", targetKind: "path", meta: ["5 lines"] }),
    tool("e", "read", { target: "demo/preview.txt", targetKind: "path" }),
  ]);
  expect(order(container)).toEqual([
    "fold 2 tool callsdemo/report.ts +2 −1", "a (folded)", "b (folded)", "c", "fold 2 tool callsdemo/preview.txt +5 −0", "d (folded)", "e (folded)",
  ]);
  // the failed call stays open in its place
  expect(within(container.querySelector<HTMLElement>('[data-node="c"]')!).getByText("failed · exit 1")).toBeTruthy();
  fireEvent.click(screen.getAllByRole("button", { name: /2 tool calls/ })[0]);
  expect(order(container).slice(0, 3)).toEqual(["fold 2 tool callsdemo/report.ts +2 −1", "a", "b"]);
});

test("a running call that settles joins the fold without being mounted again: the output the person opened stays open and in view", async () => {
  const user = userEvent.setup();
  const { apply, container } = setup();
  apply([
    tool("a", "read"),
    tool("w", "write", { status: "running", target: "demo/preview.txt", targetKind: "path", meta: ["1 line"] }, [{ id: "w.code", k: "code", p: { text: "Date · Amount" } }]),
    tool("e", "read"),
  ]);
  expect(order(container)).toEqual(["a", "w", "e"]);
  const card = container.querySelector('[data-node="w"]')!;
  const output = within(card as HTMLElement).getByRole("button", { name: "Output" });
  expect(output.getAttribute("aria-expanded")).toBe("true");
  await user.click(output);
  await user.click(output);
  expect(document.activeElement).toBe(output);
  apply([["set", "w", { status: "done", meta: ["2 lines"] }], ["text", "w.code", "append", "\n2029-03-09 · 12.00"]]);
  expect(order(container)).toEqual(["fold 3 tool callsdemo/preview.txt +2 −0", "a (folded)", "w", "e (folded)"]);
  expect(container.querySelector('[data-node="w"]')).toBe(card);
  expect(document.activeElement).toBe(output);
  expect(output.getAttribute("aria-expanded")).toBe("true");
});

test("a plan's approval is open: Approve and Send back each send once, and a replaced plan's buttons send nothing", async () => {
  const user = userEvent.setup();
  const { apply, send } = setup();
  const plan = (id: string, n: number) => add(id, "tool", { name: "plan", title: `@moss's plan #${n}`, status: "ask", confirm: "card", ask: { allow: "Approve", deny: "Send back", always: false } });
  apply([plan("p9", 9)]);
  expect(screen.queryByRole("button", { name: "Always" })).toBeNull();
  const approve = screen.getByRole("button", { name: "Approve" });
  // A focused, B clicked: B goes on the first press
  approve.focus();
  await user.click(screen.getByRole("button", { name: "Send back" }));
  expect(send).toHaveBeenCalledExactlyOnceWith({ surface: "s1", node: "p9", action: "deny" });
  await user.dblClick(screen.getByRole("button", { name: "Approve" }));
  expect(send).toHaveBeenCalledTimes(1);
  apply([["del", "p9"], plan("p11", 11)]);
  await user.click(screen.getByRole("button", { name: "Approve" }));
  expect(send).toHaveBeenLastCalledWith({ surface: "s1", node: "p11", action: "allow" });
  expect(send).toHaveBeenCalledTimes(2);
});

test("a permission shows its command as code, its warning as words, and an Always that names its own scope", async () => {
  const user = userEvent.setup();
  const { apply, send } = setup();
  apply([add("ask", "tool", {
    name: "run a command", title: "Run a command", status: "ask", targetKind: "command", target: "", meta: ["@cedar"], command: "fixture-check demo/fixtures/queue.json",
    ask: { text: "fixture-check demo/fixtures/queue.json\n\nThis command runs for every member.", allow: "Allow once", always: "Always allow, every member", deny: "Deny" },
    note: "Ctrl+Y allow once · Ctrl+A always · Ctrl+N deny",
  })]);
  expect(screen.getByRole("region", { name: "Command" }).textContent).toContain("fixture-check demo/fixtures/queue.json");
  expect(screen.getByText("This command runs for every member.").tagName).toBe("P");
  expect(screen.queryByText(/Ctrl\+Y/)).toBeNull();
  expect(screen.getAllByRole("button").map(b => b.textContent)).toEqual(["Allow once", "Always allow, every member", "Deny"]);
  await user.click(screen.getByRole("button", { name: "Always allow, every member" }));
  expect(send).toHaveBeenCalledExactlyOnceWith({ surface: "s1", node: "ask", action: "always" });
});

const approval = {
  plan: (id: string, n: number) => add(id, "tool", { name: "plan", title: `@moss's plan #${n}`, status: "ask", confirm: "card", ask: { allow: "Approve", deny: "Send back", always: false } }),
  permission: (id: string, n: number) => add(id, "tool", {
    name: "run a command", title: "Run a command", status: "ask", targetKind: "command", target: "", command: `fixture-check ${n}`,
    ask: { text: `fixture-check ${n}`, allow: "Allow", always: "Always allow, every member", deny: "Deny" },
  }),
};
test.each([
  ["plan", "pointer", "Approve"], ["plan", "Enter", "Approve"], ["plan", " ", "Send back"],
  ["permission", "pointer", "Always allow, every member"], ["permission", "Enter", "Allow"], ["permission", " ", "Deny"],
] as const)("a %s card replaced between %j press and release sends nothing; then a double activation sends once (%s)", (card, input, label) => {
  const { apply, send } = setup();
  const button = () => screen.getByRole("button", { name: label });
  const press = (target: HTMLElement) => input === "pointer" ? fireEvent.pointerDown(target, { button: 0 }) : fireEvent.keyDown(target, { key: input });
  const release = (target: HTMLElement, detail = 1) => input === "pointer" ? fireEvent.click(target, { detail }) : fireEvent.keyUp(target, { key: input });
  apply([approval[card]("a9", 9)]);
  press(button());
  // card B comes while A's button is held: the release lands on B and sends nothing
  apply([["del", "a9"], approval[card]("a11", 11)]);
  release(button());
  expect(send).not.toHaveBeenCalled();
  // the first enabled double activation sends once
  press(button());
  release(button());
  press(button());
  release(button(), 2);
  expect(send).toHaveBeenCalledOnce();
  expect(send.mock.calls[0][0]).toMatchObject({ surface: "s1", node: "a11" });
});

test("a file permission names its file above the choices", () => {
  const { apply } = setup();
  apply([add("ask", "tool", { name: "write a file", title: "Write a file", status: "ask", targetKind: "path", target: "demo/report.ts", meta: ["@cedar"], ask: { allow: "Allow", always: "Always allow, every member", deny: "Deny" } })]);
  const card = screen.getByText("demo/report.ts");
  expect(card.className).toContain("c-mono");
  expect(screen.getAllByRole("button").map(b => b.textContent)).toEqual(["Allow", "Always allow, every member", "Deny"]);
});

test("text the person selects in a running call keeps the call in view when it settles into a fold", () => {
  const { apply, container } = setup();
  apply([
    tool("a", "read"),
    tool("w", "write", { status: "running", target: "demo/preview.txt", targetKind: "path", meta: ["1 line"] }, [{ id: "w.code", k: "code", p: { text: "Selected text" } }]),
  ]);
  const words = within(container.querySelector<HTMLElement>('[data-node="w.code"]')!).getByText("Selected text");
  act(() => {
    const range = document.createRange();
    range.selectNodeContents(words);
    document.getSelection()!.removeAllRanges();
    document.getSelection()!.addRange(range);
    document.dispatchEvent(new Event("selectionchange"));
  });
  apply([["set", "w", { status: "done" }]]);
  expect(order(container)).toEqual(["fold 2 tool callsdemo/preview.txt +1 −0", "a (folded)", "w"]);
  expect(document.getSelection()!.toString()).toBe("Selected text");
});

test("in the day, the plan and the permission are open while they wait", () => {
  const { view, play } = day();
  play(80_000);
  const permission = view.container.querySelector<HTMLElement>('[data-node="dock.ask28"]')!;
  expect(within(permission).getAllByRole("button").map(b => [b.textContent, b.hasAttribute("disabled")]))
    .toEqual([["Allow", false], ["Always allow, every member", false], ["Deny", false]]);
  expect(within(permission).getByRole("region", { name: "Command" }).textContent).toContain("fixture-check demo/fixtures/queue.json");
  expect(permission.textContent).not.toContain("Ctrl+");
  const plan = view.container.querySelector<HTMLElement>('[data-node="main.13.plan.approve13"]')!;
  expect(within(plan).getAllByRole("button").map(b => [b.textContent, b.hasAttribute("disabled")])).toEqual([["Approve", false], ["Send back", false]]);
  // the replaced plan keeps no buttons
  expect(view.container.querySelector('[data-node="main.11.plan.approve11"]')).toBeNull();
});
