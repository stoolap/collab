// @vitest-environment jsdom
import { within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import poll from "../../fixtures/kinds/poll.jsonl?raw";
import { fixture } from "./tsp-fixture";

test("a Web ballot keeps the original choice and footer events", async () => {
  const { frame, shadow, sent } = fixture(poll);
  const card = within(shadow.querySelector<HTMLElement>(".cb-decision-card")!);
  const user = userEvent.setup();
  const ballot = "dock.ballot";
  const vote = card.getByRole("button", { name: "Vote" });
  expect(card.getByText("@cedar")).toBeTruthy();
  expect(card.getByText("opened poll 1")).toBeTruthy();
  expect(card.getByText("1 of 4 voted")).toBeTruthy();
  expect(card.getByText("Needs your vote")).toBeTruthy();
  expect(vote.getAttribute("aria-disabled")).toBe("true");
  const count = sent.length;
  await user.click(vote);
  expect(sent).toHaveLength(count);

  const yes = card.getByRole("radio", { name: "Yes" });
  await user.click(yes);
  expect(sent.at(-1)).toMatchObject({ verb: "e", body: { ev: "change", id: `${ballot}.poll1`, item: "1", value: "1" } });
  frame(2, [
    ["set", `${ballot}.poll1`, { answers: { "1": "1" } }],
    ["set", `${ballot}.why1`, { placeholder: "Why (optional)", readonly: false }],
    ["set", `${ballot}.foot.vote1`, { disabled: false }],
  ]);
  expect(yes.getAttribute("aria-checked")).toBe("true");
  expect(vote.hasAttribute("aria-disabled")).toBe(false);

  const none = card.getByRole("radio", { name: "None of these" });
  await user.click(none);
  expect(sent.at(-1)).toMatchObject({ verb: "e", body: { ev: "change", id: `${ballot}.poll1`, item: "1", value: "2" } });
  frame(3, [
    ["set", `${ballot}.poll1`, { answers: { "1": "2" } }],
    ["set", `${ballot}.why1`, { placeholder: "Why none fits (needed)" }],
    ["set", `${ballot}.foot.vote1`, { disabled: true }],
  ]);
  expect(none.getAttribute("aria-checked")).toBe("true");
  expect(vote.getAttribute("aria-disabled")).toBe("true");
  frame(4, [
    ["set", `${ballot}.why1`, { text: "Wait for the report." }],
    ["set", `${ballot}.foot.vote1`, { disabled: false }],
  ]);
  expect(vote.hasAttribute("aria-disabled")).toBe(false);
  await user.click(vote);
  expect(sent.at(-1)).toMatchObject({ verb: "e", body: { ev: "action", id: `${ballot}.foot.vote1`, act: "click" } });
  await user.click(card.getByRole("button", { name: "Later" }));
  expect(sent.at(-1)).toMatchObject({ verb: "e", body: { ev: "action", id: `${ballot}.foot.later`, act: "click" } });
});
