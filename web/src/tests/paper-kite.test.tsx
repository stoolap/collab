// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import { Surfaces } from "../engine/surfaces";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";

const recording = () => parseRecording(readFileSync("fixtures/paper-kite.jsonl", "utf8"));

test("Paper Kite replaces the approval and publishes only new Write text", () => {
  const oldApproval = "main.11.plan.approve11";
  const newApproval = "main.13.plan.approve13";
  const output = "main.24.live-code";
  const checked: number[] = [];
  const replay = new Surfaces({
    update(surface, delta) {
      switch (surface.sequence) {
        case 31:
          expect(surface.node(oldApproval)).toBeDefined();
          break;
        case 32:
          expect(surface.node(oldApproval)).toBeUndefined();
          expect(surface.node(newApproval)).toBeDefined();
          expect(surface.node("main.11.t")).toBeDefined();
          break;
        case 42:
          expect(delta?.changes.filter(change => "id" in change && change.id === output)).toEqual([
            { type: "text", id: output, mode: "append", text: "\n2029-03-01" },
          ]);
          expect(surface.node(output)?.props.text).toBe("Date · Amount\n2029-03-01");
          break;
        default: return;
      }
      checked.push(surface.sequence);
    },
    close() {},
    frameError: message => { throw new Error(message); },
    warn: message => { throw new Error(message); },
  });
  for (const record of recording()) {
    if (record.t > 60_180) break;
    replay.accept(record);
  }
  expect(checked).toEqual([31, 32, 42]);
});

test("Paper Kite plays its conversation and decisions through the TSP view", async () => {
  // collab's sheet has a @keyframes rule, and jsdom has no CSSKeyframesRule
  if (typeof CSSKeyframesRule === "undefined") vi.stubGlobal("CSSKeyframesRule", class {});
  const host = document.createElement("main");
  document.body.append(host);
  const send = vi.fn();
  const tsp = mountTsp(host, { send });
  const records = [...recording()];
  let at = 0;
  const play = (to: number) => act(() => {
    while (at < records.length && records[at].t <= to) tsp.accept(webReplayRoles(records[at++]));
  });
  const node = (id: string) => host.firstElementChild?.shadowRoot?.querySelector<HTMLElement>(`[data-id="${id}"]`);
  const workHeads = () => [...host.firstElementChild!.shadowRoot!.querySelectorAll(".cb-work-head")].map(row => row.textContent);
  try {
    play(32_000);
    expect(workHeads().some(head => head?.startsWith("Working") && head.endsWith("+1"))).toBe(true);
    const edit = [...host.firstElementChild!.shadowRoot!.querySelectorAll(".cb-work-line")].find(row => row.textContent?.includes("Edit"));
    expect(edit?.parentElement?.querySelector(".cb-fold-stat")?.textContent).toBe("+1");
    play(64_500);
    expect(workHeads().some(head => head?.includes("+26"))).toBe(true);
    expect(node("main.24")?.querySelector(".cb-tool-meta")?.textContent).toBe("26 lines");
    expect(workHeads().some(head => head?.includes("−0"))).toBe(false);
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
