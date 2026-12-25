// @vitest-environment jsdom
import { within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import questions from "../../fixtures/kinds/questions.jsonl?raw";
import { fixture } from "./tsp-fixture";

const card = "dock.question", body = `${card}.body`, foot = `${card}.foot`;
const items = [
  { id: "0", prompt: "Where?", required: true,
    choices: [{ value: "0", label: "Disk", detail: "Easy to inspect" }, { value: "other", label: "Other…" }] },
  { id: "1", prompt: "Which checks?", required: true, multi: true,
    choices: [{ value: "0", label: "Format" }, { value: "1", label: "Tests" }, { value: "other", label: "Other…" }] },
];

function ask(step = 0, total = 1) {
  const f = fixture(questions), id = `${body}.options${step}`;
  f.frame(2, [["add", "dock", "s1", null, { id: "dock", k: "col", c: [
    { id: card, k: "col", p: { role: "collab.view.ask" }, c: [
      { id: `${card}.avatar`, k: "avatar", p: { text: "alice", size: "sm" } },
      { id: body, k: "col", c: [{ id, k: "questions", p: { items: items.slice(0, total), step, submit: "Send answers",
        answers: step ? { 0: "0" } : {} } }] },
      { id: foot, k: "row", c: [{ id: `${foot}.dismiss`, k: "button", p: { text: "Dismiss", actions: { click: "click" } } }] },
    ] },
  ] }]]);
  return { ...f, id, view: within(f.node(card)), band: within(f.node(card).querySelector(".cb-decision-band") as HTMLElement) };
}

test("Ask takes its author from the avatar, and a send with no answer shows collab's error above the actions", async () => {
  const { node, id, view, band, frame, sent } = ask();
  const user = userEvent.setup();
  const send = band.getByRole("button", { name: "Send answers" });
  const from = sent.length;
  expect(node(card).querySelector(".cb-decision-head strong")?.textContent).toBe("@alice");
  expect(view.getByText("asks you")).toBeTruthy();
  expect(view.getByText("Needs your answer")).toBeTruthy();
  expect(view.getByText("Easy to inspect")).toBeTruthy();
  expect(view.queryByText("Skip")).toBeNull();
  expect(send.hasAttribute("aria-disabled")).toBe(false);
  await user.click(send);
  frame(3, [["add", `${body}.error`, body, null, { id: `${body}.error`, k: "text", p: { text: "Answer each question before you send." } }]]);
  const alert = view.getByRole("alert");
  expect(alert.textContent).toBe("Answer each question before you send.");
  expect(alert.previousElementSibling?.className).toBe("cb-decision-body");
  expect(alert.nextElementSibling?.className).toBe("cb-decision-band");
  await user.click(view.getByRole("radio", { name: /Disk/ }));
  frame(4, [["del", `${body}.error`]]);
  expect(view.queryByRole("alert")).toBeNull();
  await user.click(send);
  expect(sent.slice(from)).toEqual([
    { verb: "e", body: { sf: "s1", ev: "action", id, act: "submit", value: {} } },
    { verb: "e", body: { sf: "s1", ev: "change", id, item: "0", value: "0" } },
    { verb: "e", body: { sf: "s1", ev: "action", id, act: "submit", value: { "0": "0" } } },
  ]);
});

test("on question two the blue band keeps Back and submits both selected checks", async () => {
  const { id, view, band, sent } = ask(1, 2);
  const user = userEvent.setup();
  expect(view.getByText("2 of 2")).toBeTruthy();
  expect(band.getByRole("button", { name: "Back" })).toBeTruthy();
  await user.click(view.getByRole("checkbox", { name: "Format" }));
  await user.click(view.getByRole("checkbox", { name: "Tests" }));
  await user.click(band.getByRole("button", { name: "Send answers" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "action", id, act: "submit", value: { "0": "0", "1": ["0", "1"] } } });
});

test("Other opens in place and leaves Save and Cancel on their existing routes", async () => {
  const { id, view, band, frame, node, sent } = ask();
  const user = userEvent.setup();
  const other = view.getByRole("radio", { name: "Other…" });
  await user.click(other);
  expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "change", id, item: "0", value: "other" } });
  frame(3, [
    ["add", `${body}.other`, body, null, { id: `${body}.other`, k: "editor", p: { placeholder: "Write your own answer" } }],
    ["del", `${foot}.dismiss`],
    ...["cancel", "save"].map((key, i) => ["add", `${foot}.${key}`, foot, null,
      { id: `${foot}.${key}`, k: "button", p: { text: i ? "Save answer" : "Cancel", actions: { click: "click" } } }]),
  ]);
  expect(other.closest(".q-choices")?.nextElementSibling).toBe(node(`${body}.other`));
  expect(band.queryByRole("button", { name: "Send answers" })).toBeNull();
  await user.click(band.getByRole("button", { name: "Save answer" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "action", id: `${foot}.save`, act: "click" } });
  await user.click(band.getByRole("button", { name: "Cancel" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "action", id: `${foot}.cancel`, act: "click" } });
  frame(4, [["del", `${body}.other`], ["del", `${foot}.cancel`], ["del", `${foot}.save`],
    ["add", `${foot}.dismiss`, foot, null, { id: `${foot}.dismiss`, k: "button", p: { text: "Dismiss", actions: { click: "click" } } }]]);
  expect(band.getAllByRole("button").map(button => button.textContent)).toEqual(["Dismiss", "Send answers"]);
});

test("the buttons that change a pick sit beside the question, and the band holds only the answers", async () => {
  const { view, band, frame, sent } = ask(1, 2);
  frame(3, [["clear", "Clear choice"], ["edit", "Edit other answer"]].map(([key, label]) =>
    ["add", `${foot}.${key}`, foot, `${foot}.dismiss`, { id: `${foot}.${key}`, k: "button", p: { text: label, actions: { click: "click" } } }]));
  expect(band.getAllByRole("button").map(button => button.textContent)).toEqual(["Dismiss", "Back", "Send answers"]);
  const user = userEvent.setup();
  for (const [key, name] of [["clear", "Clear choice"], ["edit", "Edit other answer"]]) {
    await user.click(view.getByRole("button", { name }));
    expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "action", id: `${foot}.${key}`, act: "click" } });
  }
});
