// @vitest-environment jsdom
import { act, render } from "@testing-library/react";
import { expect, test } from "vitest";
import { mountTsp } from "../tsp";
import { Icon, Keys } from "../tsp/kinds/symbols";

test("keycaps and icons work without a TSP node or a platform mapping", () => {
  const view = render(<><Keys keys={["Control", "alternate", 55, "shift", "f5", "x"]} /><Icon name="status.error" /></>);
  expect(view.getByRole("img", { name: "Control alternate Shift F5 X" }).textContent).toBe("⌃alternate⇧F5X");
  const alias = view.container.querySelector("svg path")?.getAttribute("d");
  expect(alias).toBeTruthy();
  view.rerender(<><Keys keys="cmd+F" /><Icon name="x" /><Icon name="constructor" /></>);
  expect(view.getByRole("img", { name: "Command F" }).textContent).toBe("⌘F");
  expect([...view.container.querySelectorAll("svg path")].map(path => path.getAttribute("d"))).toEqual([alias]);
});

test("the shared control glyphs have distinct decorative paths", () => {
  const names = ["repeat", "file", "chev", "bold", "italic", "link"];
  const { container } = render(<>{names.map(name => <Icon key={name} name={name} />)}</>);
  const paths = [...container.querySelectorAll('svg[aria-hidden="true"] path')].map(path => path.getAttribute("d"));
  expect(paths).toHaveLength(names.length);
  expect(paths.every(Boolean)).toBe(true);
  expect(new Set(paths).size).toBe(names.length);
});

test("the framework registers symbols, preserves common attrs and keeps the avatar seed stable on rename", () => {
  const host = document.createElement("main");
  const sent: unknown[] = [];
  const tsp = mountTsp(host, { send: message => sent.push(message.body) });
  const out = (verb: string, body: unknown) => tsp.accept({ dir: "out", verb, body });
  const frame = (s: number, ops: unknown[]) => out("f", { sf: "s", s, ops });
  act(() => {
    out("q", { q: "hello", v: [1] });
    out("o", { id: "s" });
    frame(1, [["add", "main", "s", null, { id: "main", k: "col", c: [
      { id: "badge", k: "badge", p: { text: "passed", tone: "success" } },
      { id: "kbd", k: "kbd", p: { keys: ["ctrl", "r"], aria: "Replay", title: "Replay" } },
      { id: "icon", k: "icon", p: { name: "unlisted" } },
      { id: "avatar", k: "avatar", p: { text: " ş u le", seed: "same", size: "sm", status: "pending" } },
    ] }]]);
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const node = (id: string) => shadow.querySelector<HTMLElement>(`[data-id="${id}"]`)!;
  expect(sent[0]).toMatchObject({ r: "hello", kinds: expect.arrayContaining(["badge", "kbd", "icon", "avatar"]) });
  expect(node("badge").outerHTML).toBe('<span class="sf sf-badge" data-id="badge" data-tone="success">passed</span>');
  expect(node("kbd").getAttribute("aria-label")).toBe("Replay");
  expect(node("kbd").hasAttribute("role")).toBe(false);
  expect(node("icon").outerHTML).toBe('<span class="sf sf-icon" data-id="icon" aria-hidden="true"></span>');
  const face = () => node("avatar").querySelector<HTMLElement>(".av-face")!;
  const hue = face().style.getPropertyValue("--av-h");
  expect(hue).not.toBe("");
  expect(face().textContent).toBe("ŞU");
  expect(node("avatar").querySelector('.av-dot[data-tone="pending"]')).not.toBeNull();
  act(() => frame(2, [["set", "avatar", { text: "Robin", variant: "square" }]]));
  expect(face().textContent).toBe("Ro");
  expect(face().style.getPropertyValue("--av-h")).toBe(hue);
  expect(node("avatar").getAttribute("aria-label")).toBe("Robin");
  act(() => tsp.dispose());
});
