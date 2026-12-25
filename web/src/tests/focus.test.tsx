// @vitest-environment jsdom
import { readdirSync, readFileSync } from "node:fs";
import { act, fireEvent } from "@testing-library/react";
import { expect, test } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";

const kinds = readdirSync("fixtures/kinds").filter(name => name.endsWith(".jsonl"));
const focusable = "button, input, textarea, select, a[href], [tabindex], [contenteditable]";

const composer = ["add", "dock", "s", null, { id: "dock", k: "col", c: [{ id: "ed", k: "editor", p: { text: "", sendable: true } }] }];
const setup = ["add", "main", "s", null, { id: "main", k: "text", p: { text: "Starting" } }];

test.each([
  { screen: "the message box takes the keys", ops: composer, takes: true },
  { screen: "a screen without a message box takes none", ops: setup, takes: false },
  { screen: "a field of the page keeps them", ops: composer, takes: false, other: true },
])("before the program's focus, $screen", async ({ ops, takes, other }) => {
  const host = document.createElement("main"), search = document.createElement("input");
  document.body.append(host, search);
  if (other) search.focus();
  const keys: string[] = [];
  const tsp = mountTsp(host, { reader: true, send: message => { if (message.verb === "k") keys.push(message.body.data); } });
  const out = (verb: string, body: unknown) => tsp.accept({ dir: "out", verb, body });
  await act(async () => {
    out("q", { q: "hello", v: [1], features: ["edit", "send"] });
    out("o", { id: "s" });
    out("f", { sf: "s", s: 1, ops: [ops] });
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  expect(shadow.activeElement?.matches("textarea.cb-ime") ?? false).toBe(takes);
  if (takes) {
    const box = shadow.querySelector<HTMLTextAreaElement>("textarea.cb-ime")!;
    act(() => { box.value = "q"; fireEvent.input(box); });
    expect(keys).toEqual(["q"]);
  }
  if (other) expect(document.activeElement).toBe(search);
  act(() => tsp.dispose());
  host.remove();
  search.remove();
});

test("provider setup sends arrows from the viewport and Enter from a provider row", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const keys: string[] = [];
  const tsp = mountTsp(host, { send: message => { if (message.verb === "k") keys.push(message.body.data); } });
  try {
    await act(async () => {
      for (const [verb, body] of [
        ["q", { q: "hello", v: [1], features: ["edit", "send"] }], ["o", { id: "s", mode: "screen" }],
        ["f", { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", c: [
          { id: "rows", k: "col", p: { role: "collab.view.dialog.choices" }, c: [
            { id: "provider", k: "el", p: { tag: "button", text: "OpenAI", actions: { click: "click" } } },
          ] }, { id: "exit", k: "button", p: { role: "collab.view.dialog.exit", keys: ["esc"], text: "Exit" } },
        ] }]] }],
      ] as const) tsp.accept({ dir: "out", verb, body });
    });
    const shadow = host.firstElementChild!.shadowRoot!;
    const viewport = shadow.querySelector<HTMLElement>(".cb-main-viewport")!;
    const provider = shadow.querySelector<HTMLButtonElement>("[data-id=provider]")!;
    fireEvent.keyDown(viewport, { key: "ArrowDown" });
    provider.focus();
    fireEvent.keyDown(provider, { key: "Enter" });
    fireEvent.keyDown(provider, { key: "Escape" });
    expect(keys).toEqual(["\x1b[B", "\r", "\x1b[27u"]);
    expect(shadow.querySelector("[data-id=exit] .cb-kbd")?.textContent?.toLowerCase()).toBe("esc");
  } finally {
    act(() => tsp.dispose());
    host.remove();
  }
});

// A screen reader cannot follow the focus into a part hidden from it (WAI-ARIA aria-hidden): Chromium then refuses the attribute.
test.each(kinds)("%s: no element that takes the focus is hidden from a screen reader", name => {
  const host = document.createElement("main");
  document.body.append(host);
  const tsp = mountTsp(host, { send: () => undefined });
  act(() => { for (const message of parseRecording(readFileSync(`fixtures/kinds/${name}`, "utf8"))) if (message.dir === "out") tsp.accept(webReplayRoles(message)); });
  const shadow = host.firstElementChild!.shadowRoot!;
  const hidden = [...shadow.querySelectorAll<HTMLElement>(focusable)].filter(el => el.closest('[aria-hidden="true"]')).map(el => el.outerHTML.slice(0, 120));
  expect(hidden).toEqual([]);
  expect(shadow.querySelector(".cb-ime")).not.toBeNull();
  act(() => tsp.dispose());
  host.remove();
});
