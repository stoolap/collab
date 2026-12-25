// @vitest-environment jsdom
import { act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { mountTsp } from "../tsp";
import { isPaneReport } from "./tsp-fixture";

const out = (verb: string, body: unknown) => ({ dir: "out" as const, verb, body });

test("a dialog's way out takes the browser's focus when asked, so Enter runs it and not the main action", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Record<string, unknown>[] = [];
  const tsp = mountTsp(host, { send: message => { if (message.verb === "e" && !isPaneReport(message)) sent.push(message.body); } });
  const active = () => host.firstElementChild!.shadowRoot!.activeElement;
  const frame = (s: number, ...ops: unknown[]) => act(() => tsp.accept(out("f", { sf: "s", s, ops })));
  const button = (id: string, role?: string) => ({ id, k: "button", p: { text: id, role, actions: { click: id } } });
  act(() => tsp.accept(out("o", { id: "s" })));
  frame(1, ["add", "ask", "s", null, { id: "ask", k: "overlay", p: { modal: true, actions: { close: "stay" } }, c: [
    button("end"), button("stay", "collab.view.dialog.exit"),
  ] }], ["focus", "stay"]);
  expect(active()?.getAttribute("data-id")).toBe("stay");
  await userEvent.setup().keyboard("{Enter}");
  expect(sent.map(event => event.act)).toEqual(["stay"]);

  // The answer's frame drops the dialog and gives the keys back to the editor.
  frame(2, ["del", "ask"], ["add", "ed", "s", null, { id: "ed", k: "editor", p: { text: "" } }], ["focus", "ed"]);
  expect(active()?.tagName).toBe("TEXTAREA");
  act(() => tsp.dispose());
  host.remove();
});
