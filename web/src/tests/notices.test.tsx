// @vitest-environment jsdom
import { act, fireEvent, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import recording from "../../fixtures/kinds/toast.jsonl?raw";
import { fixture } from "./tsp-fixture";

const start = recording.trimEnd().split("\n").slice(0, -1).join("\n");
const add = (id: string, p: object) => ["add", id, "dock", null, { id, k: "toast", p }];
const captions = (layer: HTMLElement) => Array.from(layer.querySelectorAll(".cb-notice-caption"), el => el.textContent);
const tick = (n: number) => act(() => vi.advanceTimersByTime(n));
afterEach(() => vi.useRealTimers());

test.each([
  ["short task", { text: "Finished", signal: { kind: "task", task: 1, member: "Ann", event: "finished" } }, 4000],
  ["long preview", { text: "OK", sub: "a".repeat(100) }, 7610],
  ["long notice cap", { text: "OK", sub: "a".repeat(200) }, 10000],
  ["error", { text: "Error", tone: "error" }, 6000],
  ["sent-back task", { text: "Sent back", signal: { kind: "task", task: 1, member: "Ann", event: "sent back" } }, 6000],
  ["copy", { text: "Copied", signal: { kind: "copy" } }, 2200],
  ["node override", { text: "Error", tone: "error", ttl: 1000 }, 1000],
] as const)("gives a %s the same visible duration and life line", (_name, props, duration) => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  const { shadow, frame } = fixture(start);
  const layer = shadow.querySelector<HTMLElement>(".cb-toast-layer")!;
  frame(2, [add("a", props)]);
  expect(layer.querySelector<HTMLElement>(".cb-notice-life")?.style.getPropertyValue("--notice-duration")).toBe(`${duration}ms`);
  tick(duration - 1);
  expect(layer.hidden).toBe(false);
  tick(1);
  expect(layer.hidden).toBe(true);
});

test("each notice keeps its time, pauses on stack hover, and returns from the overflow count", () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  const { shadow, frame } = fixture(start);
  const layer = shadow.querySelector<HTMLElement>(".cb-toast-layer")!;
  frame(2, [add("a", { text: "Info" }), add("b", { text: "Error", tone: "error" }),
    add("c", { text: "Long", sub: "a".repeat(200) }), add("d", { text: "Longer", sub: "b".repeat(200) })]);
  expect(captions(layer)).toEqual(["Longer", "Long", "Error"]);
  expect(layer.querySelector(".cb-notice-more")?.textContent).toBe("1 more");
  tick(1000);
  fireEvent.pointerEnter(layer);
  expect(layer.hasAttribute("data-paused")).toBe(true);
  tick(10000);
  expect(captions(layer)).toEqual(["Longer", "Long", "Error"]);
  fireEvent.pointerLeave(layer);
  tick(4999);
  expect(captions(layer)).toContain("Error");
  tick(1);
  expect(captions(layer)).toEqual(["Longer", "Long", "Info"]);
  tick(3999);
  expect(captions(layer)).toContain("Info");
  tick(1);
  expect(layer.hidden).toBe(true);
});

test("dismiss removes only its card, an action keeps its route, and a removed source loses its action", async () => {
  const { shadow, frame, sent } = fixture(start);
  const layer = shadow.querySelector<HTMLElement>(".cb-toast-layer")!;
  frame(2, [add("copy", { text: "Copied", sub: "Mixed Case", signal: { kind: "copy" } }),
    add("first", { text: "First message", action: "open", label: "Open first" }),
    add("second", { text: "Second message", action: "open", label: "Open second" })]);
  expect(captions(layer)).toEqual(["Second message", "First message", "Copied · Mixed Case"]);
  expect(shadow.activeElement?.closest(".cb-notice")).toBeFalsy();
  const cards = () => Array.from(layer.querySelectorAll<HTMLElement>(".cb-notice"));
  const user = userEvent.setup();
  frame(3, [["del", "second"]]);
  expect(within(cards()[0]).queryByRole("button", { name: "Open second" })).toBeNull();
  await user.click(within(cards()[0]).getByRole("button", { name: "Dismiss notice" }));
  expect(captions(layer)).toEqual(["First message", "Copied · Mixed Case"]);
  const button = within(cards()[0]).getByRole("button", { name: "Open first" });
  button.focus();
  await user.keyboard("{Enter}");
  expect(sent.at(-1)).toMatchObject({ verb: "e", body: { ev: "action", id: "first", act: "open" } });
  expect(captions(layer)).toEqual(["Copied · Mixed Case"]);
});

test("restoring the dock does not repeat visible, dismissed or expired notices", () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  const { shadow, frame } = fixture(start);
  const layer = shadow.querySelector<HTMLElement>(".cb-toast-layer")!;
  const restore = ["add", "dock", "s1", null, { id: "dock", k: "col", c: [
    { id: "dock.toast41", k: "toast", p: { text: "Still here", tone: "info", action: "open", label: "Open conversation" } },
    { id: "dock.toast42", k: "toast", p: { text: "Dismissed", tone: "success" } },
  ] }];
  frame(2, [["del", "dock"], restore]);
  fireEvent.click(within(layer.querySelector<HTMLElement>(".cb-notice")!).getByRole("button", { name: "Dismiss notice" }));
  tick(1000);
  frame(3, [["del", "dock"]]);
  expect(within(layer).queryByRole("button", { name: "Open conversation" })).toBeNull();
  frame(4, [restore]);
  expect(captions(layer)).toEqual(["Still here"]);
  expect(within(layer).getByRole("button", { name: "Open conversation" })).toBeTruthy();
  tick(5000);
  frame(5, [["del", "dock"]]);
  frame(6, [restore]);
  expect(captions(layer)).toEqual([]);
});

test("only a copy can show over a covering screen", () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  const { shadow, frame } = fixture(start);
  const layer = shadow.querySelector<HTMLElement>(".cb-toast-layer")!;
  frame(2, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
    { id: "branch", k: "overlay", p: { size: "full", modal: true, head: "Branches" } },
  ] }], add("task", { text: "Task update", tone: "success" }), add("copy", { text: "Copied", sub: "ab12cd34", signal: { kind: "copy" } })]);
  expect(captions(layer)).toEqual(["Copied · ab12cd34"]);
  expect(layer.hasAttribute("data-over-cover")).toBe(true);
  tick(2200);
  expect(layer.hidden).toBe(true);
  frame(3, [["del", "layer"]]);
  expect(captions(layer)).toEqual(["Task update"]);
});
