// @vitest-environment jsdom
import { act, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, test } from "vitest";
import checklist from "../../fixtures/kinds/checklist.jsonl?raw";
import { memberBar } from "../tsp/kinds/member-bar";
import { coverMemberBar } from "../tsp/kinds/tab-row";
import { fixture } from "./tsp-fixture";

const names = ["member-bar", "show-tabs", "window-drag", "window-zoom"];
const root = document.documentElement;
let told: unknown[] = [];
const hear = (event: Event) => told.push(event.type === "member-bar" ? (event as CustomEvent).detail : event.type);
beforeEach(() => {
  told = [];
  for (const name of names) window.addEventListener(name, hear);
});
afterEach(() => {
  for (const name of names) window.removeEventListener(name, hear);
  // The page waits for the pointer after a press on the button.
  window.dispatchEvent(new MouseEvent("pointerdown"));
  root.removeAttribute("data-tabs-hidden");
  root.style.removeProperty("--cb-window-controls");
  root.style.removeProperty("--cb-window-controls-right");
});

const id = "layer.member-bar";
function page() {
  const view = fixture(checklist, undefined, { roles: { "collab.member-bar": memberBar } });
  view.frame(3, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
    { id, k: "col", p: { role: "collab.member-bar" }, c: [
      { id: `${id}.cedar`, k: "col", p: { role: "collab.view.tray.card", ref: "cedar", item: "agent", status: "running" } },
    ] },
  ] }]]);
  const bar = view.shadow.querySelector<HTMLElement>(".cb-member-bar")!;
  bar.getBoundingClientRect = () => new DOMRect(0, 0, 900, 44);
  return { ...view, bar, button: () => bar.querySelector<HTMLButtonElement>(".cb-show-tabs") };
}
const hide = (hidden: boolean) => act(async () => { root.toggleAttribute("data-tabs-hidden", hidden); });

test("the page says when a member bar works on the screen, once for each change", () => {
  const first = page();
  expect(told).toEqual([true]);
  const second = page();
  first.frame(4, [["del", id]]);
  expect(told, "the new view of a page that connects again has one too").toEqual([true]);
  coverMemberBar(true);
  coverMemberBar(true);
  expect(told).toEqual([true, false]);
  coverMemberBar(false);
  second.frame(4, [["del", id]]);
  expect(told).toEqual([true, false, true, false]);
});

test("the button shows only while the tab row is hidden", async () => {
  const { bar, button } = page();
  expect(button()).toBeNull();
  await hide(true);
  expect(bar.firstElementChild).toBe(button());
  expect([button()!.dataset.tip, button()!.getAttribute("aria-label")]).toEqual(["Show tabs", "Show tabs"]);
  expect(fireEvent.mouseDown(button()!), "a press leaves the focus where it is").toBe(false);
  told = [];
  await userEvent.setup().click(button()!);
  expect(told).toEqual(["show-tabs"]);
  await hide(false);
  expect(button()).toBeNull();
});

test("the row that comes back leaves nothing of the page under the pointer until it moves", async () => {
  const { button } = page();
  const at = { screenX: 24, screenY: 22, detail: 1 };
  // jsdom has no PointerEvent.
  const pointer = (name: string, init: MouseEventInit) => window.dispatchEvent(new MouseEvent(name, init));
  await hide(true);
  fireEvent.click(button()!, { ...at, detail: 0 });
  expect(root.style.pointerEvents, "a press from the keyboard").toBe("");
  fireEvent.click(button()!, at);
  pointer("pointermove", at);
  expect(root.style.pointerEvents, "the page moved, not the pointer").toBe("none");
  pointer("pointermove", { ...at, screenY: 23 });
  expect(root.style.pointerEvents).toBe("");
  fireEvent.click(button()!, at);
  pointer("pointerdown", at);
  expect(root.style.pointerEvents, "a press ends it too").toBe("");
});

test("an empty part of the bar moves the window only where its buttons are in the page", async () => {
  const { bar, shadow } = page();
  const press = (el: Element, init: MouseEventInit = {}) => {
    told = [];
    const at = { clientX: 700, clientY: 20, detail: 1, composed: true, ...init };
    const taken = !fireEvent.mouseDown(el, at);
    fireEvent.mouseUp(el, at);
    return [taken, ...told];
  };
  const gap = bar.querySelector(".cb-member-strip")!, name = bar.querySelector(".cb-member-name")!;
  root.style.setProperty("--cb-window-controls", "88px");
  expect(press(bar)).toEqual([false]);
  await hide(true);
  expect(press(bar)).toEqual([true, "window-drag"]);
  expect(press(gap), "the space after the last member").toEqual([true, "window-drag"]);
  expect(press(document.body), "the shade of a dialog").toEqual([true, "window-drag"]);
  expect(press(bar, { detail: 2 })).toEqual([true, "window-zoom"]);
  expect(press(bar, { detail: 3 })).toEqual([true]);
  expect(press(bar, { button: 2 })).toEqual([false]);
  expect(press(name)).toEqual([false]);
  expect(press(shadow.querySelector(".cb-reader") ?? document.body, { clientY: 44 }), "below the bar").toEqual([false]);

  told = [];
  fireEvent.mouseDown(bar, { clientX: 700, clientY: 20, detail: 2 });
  fireEvent.mouseUp(bar, { clientX: 720, clientY: 20, detail: 2 });
  expect(told, "the pointer moved between").toEqual([]);

  await act(async () => { root.style.setProperty("--cb-window-controls", "0px"); });
  expect(press(bar), "in fullscreen, and on Linux").toEqual([false]);
  await act(async () => { root.style.setProperty("--cb-window-controls-right", "138px"); });
  expect(press(bar), "on Windows the page's drag regions move the window").toEqual([false]);
});
