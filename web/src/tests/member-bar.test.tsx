// @vitest-environment jsdom
import { waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import checklist from "../../fixtures/kinds/checklist.jsonl?raw";
import { memberBar } from "../tsp/kinds/member-bar";
import { fixture } from "./tsp-fixture";

test("member details open before history arrives and preserve the member action targets", async () => {
  const { frame, shadow, sent } = fixture(checklist, undefined, { roles: { "collab.member-bar": memberBar } });
  const bar = "layer.member-bar", member = `${bar}.cedar`;
  frame(3, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
    { id: bar, k: "col", p: { role: "collab.member-bar" }, c: [
      { id: member, k: "col", p: { role: "omp.tray.card", ref: "cedar", item: "agent", status: "running", waiting: true }, c: [
        { id: `${member}.avatar`, k: "avatar", p: { variant: "pixel", text: "cedar", seed: "cedar", palette: 2 } },
        { id: `${member}.meta`, k: "row", c: [{ id: `${member}.meta.stats`, k: "meter", p: { value: .71 } }] },
      ] },
    ] },
  ] }]]);
  const activity = within(shadow.querySelector<HTMLElement>(".sf-member-bar")!);
  const user = userEvent.setup();
  const capsule = activity.getByRole("button", { name: "@cedar, waiting for you, context 71%" });
  expect(capsule.textContent).toBe("cedar");
  expect(capsule.querySelector(".sf-member-meter")?.getAttribute("data-warn")).toBe("true");
  expect(capsule.querySelector(".av-pixel")?.getAttribute("data-avatar-palette")).toBe("2");
  await user.click(capsule);
  expect(activity.getByRole("group", { name: "@cedar details" })).toBeTruthy();
  expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "tray.peek", value: "cedar" } });
  await user.click(activity.getByRole("button", { name: "Steer" }));
  expect(sent.slice(-2)).toEqual([
    { verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "agent.steer", value: "cedar" } },
    { verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "tray.peek", value: "" } },
  ]);
  expect(activity.queryByRole("group", { name: "@cedar details" })).toBeNull();
  const count = sent.length;
  frame(4, [["set", bar, { peek: "cedar" }]]);
  expect(activity.getByRole("group", { name: "@cedar details" })).toBeTruthy();
  expect(sent).toHaveLength(count);
});

function activityFixture() {
  const view = fixture(checklist, undefined, { roles: { "collab.member-bar": memberBar } });
  const bar = "layer.member-bar";
  view.frame(3, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
    { id: bar, k: "col", p: { role: "collab.member-bar" }, c: ["cedar", "maple"].map(ref => ({
      id: `${bar}.${ref}`, k: "col", p: { role: "omp.tray.card", ref, item: "agent", status: "running" },
    })) },
  ] }], ["move", "dock.hud", bar, null], ["set", "dock.hud", { mode: "topbar" }]]);
  const section = view.shadow.querySelector<HTMLElement>(".sf-member-bar")!;
  const activity = within(section);
  const cedar = activity.getByRole("button", { name: "@cedar, working" });
  const maple = activity.getByRole("button", { name: "@maple, working" });
  const peek = (value: string) => ({ verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "tray.peek", value } });
  return { ...view, section, activity, cedar, maple, peek, bar };
}

test("hover details stay open over their card but close over the task count or the empty bar", async () => {
  const { section, activity, cedar, peek, sent } = activityFixture();
  const user = userEvent.setup();
  const tasks = activity.getByRole("button", { name: /^Tasks,/ });
  const details = () => activity.queryByRole("group", { name: "@cedar details" });
  await user.hover(cedar);
  await user.hover(details()!);
  await waitFor(() => expect(sent.at(-1)).toEqual(peek("cedar")));
  expect(details()).not.toBeNull();
  await user.hover(tasks);
  expect(tasks.getAttribute("aria-expanded")).toBe("true");
  expect(details()).toBeNull();
  expect(sent.at(-1)).toEqual(peek(""));

  await user.hover(cedar);
  expect(details()).not.toBeNull();
  await user.hover(section);
  await waitFor(() => expect(details()).toBeNull());

  await user.click(cedar);
  await user.hover(tasks);
  expect(details()).not.toBeNull();
  expect(sent.at(-1)).toEqual(peek("cedar"));
});

test("when a pinned member leaves, another member can open on hover", async () => {
  const { frame, activity, cedar, maple, peek, sent, bar } = activityFixture();
  const user = userEvent.setup();
  await user.click(cedar);
  frame(4, [["del", `${bar}.cedar`]]);
  expect(activity.queryByRole("group", { name: "@cedar details" })).toBeNull();
  expect(sent.at(-1)).toEqual(peek(""));
  await user.hover(maple);
  expect(activity.getByRole("group", { name: "@maple details" })).toBeTruthy();
  await waitFor(() => expect(sent.at(-1)).toEqual(peek("maple")));
});

test("top task status counts parents and parts but not dropped tasks", async () => {
  const { frame, node } = fixture(checklist);
  const phases = [{ id: "42", title: "Parent", taskStatus: "active", items: [
    { id: "43", text: "Done part", status: "done" }, { id: "44", text: "Dropped part", status: "dropped" },
  ] }];
  frame(3, [["set", "dock.hud", { mode: "topbar", phases }]]);
  const tasks = node("dock.hud");
  expect([...tasks.querySelectorAll<HTMLElement>(".sf-member-task-bars i")].map(el => el.dataset.state)).toEqual(["active", "done"]);
  const button = within(tasks).getByRole("button", { name: "Tasks, 1/2" });
  await userEvent.setup().click(button);
  expect(within(tasks.querySelector<HTMLElement>(".sf-member-checklist")!).getByText("Done part")).toBeTruthy();
});
