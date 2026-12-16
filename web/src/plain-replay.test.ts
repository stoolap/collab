// @vitest-environment jsdom
import { expect, test, vi } from "vitest";
import registry from "../registry.json";
import { Replay } from "./engine/replay";
import { PlainReplay } from "./screens/plain-replay";
import { Surface } from "./engine";

test("compatibility warnings are visible and stale actions are disabled", () => {
  const viewport = document.createElement("div");
  const view = new PlainReplay(viewport);
  const surface = new Surface("s1", registry);
  view.update(surface, surface.apply(1, [
    ["add", "main", "s1", null, { id: "main", k: "col", c: [
      { id: "unknown", k: "new-card", c: [{ id: "under", k: "button", p: { actions: { click: "fake" } } }] },
      { id: "row", k: "row", p: { future: true }, c: [{ id: "ok", k: "button", p: { actions: { click: "fake" }, role: "new-role" } }] },
    ] }],
  ]));
  expect(viewport.textContent).toContain("Unknown kind: new-card");
  expect(viewport.textContent).toContain("Unknown property: row.future");
  expect(viewport.textContent).toContain("Unknown role: new-role");
  const button = (id: string) => viewport.querySelector<HTMLButtonElement>(`[data-node="${id}"] button`)!;
  expect(button("under").disabled).toBe(true);
  expect(button("ok").disabled).toBe(false);
  view.update(surface, surface.apply(2, [["move", "ok", "unknown", null]]));
  expect(button("ok").disabled).toBe(true);
  view.update(surface, surface.apply(3, [["move", "ok", "row", null]]));
  expect(button("ok").disabled).toBe(false);
  view.update(surface, surface.apply(5, []));
  expect(viewport.querySelector("output")?.textContent).toContain("Surface out of date");
  expect(button("ok").disabled).toBe(true);
  view.close();
});

test.each([
  ["replace", ["text", "tool", "replace", "New"]],
  ["append", ["text", "tool", "append", "New"]],
  ["splice", ["splice", "tool", 0, 0, "New"]],
])("adding text with %s refreshes compatibility and actions on only that row", (_name, op) => {
  const viewport = document.createElement("div");
  const view = new PlainReplay(viewport);
  const surface = new Surface("s1", registry);
  view.update(surface, surface.apply(1, [
    ["add", "tool", "s1", null, { id: "tool", k: "tool", p: { title: "First", ask: { allow: "Approve" } } }],
    ["add", "other", "s1", null, { id: "other", k: "code", p: { text: "Unchanged" } }],
  ]));
  const tool = viewport.querySelector('[data-node="tool"]')!;
  const button = tool.querySelector("button")!;
  expect(button.disabled).toBe(false);
  const draws = view.draws;
  view.update(surface, surface.apply(2, [op, ["text", "tool", "append", " text"]]));
  expect(tool.querySelector("span")?.textContent).toBe("New text");
  expect(tool.textContent).toContain("Unknown property: tool.text");
  expect(button.disabled).toBe(true);
  expect(view.draws).toBe(draws + 1);
  view.close();
});

test("500 new rows preserve an open card, then report its eviction", () => {
  const viewport = document.createElement("div");
  const view = new PlainReplay(viewport);
  const replay = new Replay(registry, { update: (surface, delta) => view.update(surface, delta), close: () => view.close(), warn: message => { throw new Error(message); } });
  let updateCount = 0;
  const notify = vi.spyOn(view, "update").mockImplementation((surface, delta) => {
    updateCount++;
    PlainReplay.prototype.update.call(view, surface, delta);
  });
  const tile = (id: string) => viewport.querySelector<HTMLElement>(`[data-node="${id}"]`)!;
  let height = 25;
  const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const id = this.dataset.node;
    if (!id || !id.startsWith("row")) return new DOMRect(0, 0, 800, 250);
    const index = Array.from(this.parentElement!.children).indexOf(this);
    return new DOMRect(0, index * height - viewport.scrollTop, 800, height);
  });
  const add = (n: number) => {
    const id = `row${n}`;
    return ["add", id, "main", null, { id, k: "tool", p: { title: `Fixture ${n}`, collapsible: true, collapsed: true },
      c: n === 30 ? [{ id: "stream", k: "code", p: { text: "Türkçe 😀" } }] : [] }];
  };
  let sequence = 0;
  const frame = (ops: unknown[]) => replay.accept({ dir: "out", verb: "f", body: { sf: "s1", s: ++sequence, ops } });
  try {
    replay.accept({ dir: "out", verb: "o", body: { id: "s1" } });
    frame([["add", "main", "s1", null, { id: "main", k: "col" }], ...Array.from({ length: 80 }, (_, n) => add(n))]);
    const anchor = tile("row20");
    const details = anchor.querySelector("details")!;
    details.open = true;
    viewport.scrollTop = height * 20 + 7;
    viewport.dispatchEvent(new Event("scroll"));

    const draws = view.draws;
    frame([["text", "stream", "append", "\nSecond line"], ["text", "stream", "append", " 🧪"]]);
    expect(view.draws).toBe(draws);
    expect(tile("stream").textContent).toContain("Türkçe 😀\nSecond line 🧪");

    replay.visibility(true);
    const updates = updateCount;
    for (let n = 80; n < 280; n += 50) frame(Array.from({ length: 50 }, (_, i) => add(n + i)));
    expect(updateCount).toBe(updates);
    replay.visibility(false);
    expect(updateCount).toBe(updates + 1);
    expect(tile("row20")).toBe(anchor);
    expect(details.open).toBe(true);
    expect(anchor.getBoundingClientRect().top).toBe(-7);

    height = 38;
    view.resize();
    expect(anchor.getBoundingClientRect().top).toBe(-7);
    replay.visibility(true);
    for (let n = 280; n < 580; n += 50) {
      const first = Math.max(0, n - 300);
      const end = n + 50 - 300;
      frame([
        ...Array.from({ length: end - first }, (_, i) => ["del", `row${first + i}`]),
        ...Array.from({ length: 50 }, (_, i) => add(n + i)),
      ]);
    }
    replay.visibility(false);
    expect(viewport.querySelector('[data-node="row20"]')).toBeNull();
    expect(tile("row280").getBoundingClientRect().top).toBe(-7);
    expect(viewport.querySelector("output")?.textContent).toContain("nearest available row");
  } finally {
    view.close();
    notify.mockRestore();
    rect.mockRestore();
  }
});
