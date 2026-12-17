// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import { parseRecording } from "../link";
import { mountTsp } from "../tsp";

test("Paper Kite plays its conversation and decisions through the TSP view", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const send = vi.fn();
  const tsp = mountTsp(host, { send });
  const records = [...parseRecording(readFileSync("fixtures/paper-kite.jsonl", "utf8"))];
  let at = 0;
  const play = (to: number) => act(() => {
    while (at < records.length && records[at].t <= to) tsp.accept(records[at++]);
  });
  const node = (id: string) => host.firstElementChild?.shadowRoot?.querySelector<HTMLElement>(`[data-id="${id}"]`);
  try {
    play(74_000);
    const report = node("main.27.t");
    expect(report?.textContent).toContain("The saved report is byte-for-byte unchanged.");
    const ask = node("dock.ask28");
    expect(ask?.textContent).toContain("fixture-check demo/fixtures/queue.json");
    const controls = within(ask!);
    expect(controls.getByRole("button", { name: /^Allow/ })).toBeTruthy();
    await userEvent.setup().click(controls.getByRole("button", { name: "Deny" }));
    expect(send).toHaveBeenCalledWith({ verb: "e", body: { ev: "action", sf: "s1", id: "dock.ask28", act: "deny" } });
    play(86_000);
    expect(node("main.27.t")).toBe(report);
    expect(node("dock.ask28")).toBeNull();
    expect(node("main.29")?.textContent).toContain("@pebble's process ended");
    play(Infinity);
    expect(host.firstElementChild).toBeNull();
  } finally {
    act(() => tsp.dispose());
    host.remove();
  }
});
