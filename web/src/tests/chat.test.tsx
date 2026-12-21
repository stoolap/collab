// @vitest-environment jsdom
import { AiMagicIcon, SparklesIcon } from "@hugeicons/core-free-icons";
import { within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import message from "../../fixtures/kinds/message.jsonl?raw";
import questions from "../../fixtures/kinds/questions.jsonl?raw";
import seg from "../../fixtures/kinds/seg.jsonl?raw";
import suggestions from "../../fixtures/kinds/suggestions.jsonl?raw";
import toast from "../../fixtures/kinds/toast.jsonl?raw";
import { Message } from "../tsp/kinds/chat";
import { fixture } from "./tsp-fixture";

test("the three message looks keep avatar, status and streamed body separate", async () => {
  const { node, sent, frame } = fixture(message);
  expect(sent[0]).toMatchObject({ verb: "r", body: { kinds: expect.arrayContaining(["message", "questions", "suggestions", "toast", "status", "seg"]) } });
  const start = node("main.a1");
  expect(start.querySelector(".cb-msg-pic > .cb-avatar")).not.toBeNull();
  expect(start.querySelector(".cb-msg-head")?.textContent).toBe("Ada09:05");
  expect(node("main.a2").querySelector(".cb-msg-head")).toBeNull();
  expect(node("main.a3").querySelector(".cb-msg-status")?.textContent).toBe("Read 09:07");
  expect(node("main.b1").dataset.variant).toBe("bubble");
  expect(node("main.f1").dataset.variant).toBe("flat");
  const user = userEvent.setup();
  await user.click(within(node("main.a3")).getByRole("button", { name: "👍 2" }));
  expect(within(node("main.a3")).getByRole("button", { name: "👍 1" }).getAttribute("aria-pressed")).toBe("false");
  expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "change", sf: "s1", id: "main.a3", value: "👍", on: false } });
  frame(2, [["set", "main.a3", { reactions: [{ text: "👍", on: false, count: 3 }] }]]);
  expect(within(node("main.a3")).getByRole("button", { name: "👍 3" }).getAttribute("aria-pressed")).toBe("false");
  await user.click(within(node("main.f1")).getByRole("button", { name: "Reply" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "action", sf: "s1", id: "main.f1", act: "reply" } });
  expect(node("main.a1")).toBe(start);
});

test("a streamed message property draws only that message", () => {
  const draws: string[] = [];
  const { node, frame } = fixture(message, { message: {
    props: ["variant", "side", "author", "time", "avatar", "continued", "reactions", "reveal", "status", "pending"],
    View: view => { draws.push(view.node.id); return <Message {...view} />; },
  } });
  const before = node("main.a2");
  draws.length = 0;
  frame(2, [["set", "main.a2", { status: "Edited" }]]);
  expect(draws).toEqual(["main.a2"]);
  expect(node("main.a2")).toBe(before);
  expect(before.querySelector(".cb-msg-status")?.textContent).toBe("Edited");
});

test("a waiting plan keeps its reply quote, sends the three actions, and clears the band on verdict", async () => {
  const { node, frame, sent } = fixture(message);
  const band = "main.b1.plan";
  frame(2, [["set", "main.b1", { forMe: true, replyQuote: "Make a plan" }]]);
  expect(node("main.b1").classList.contains("approval-pending")).toBe(false);
  frame(3, [["set", "main.b1", { approvalPending: true }], ["add", band, "main.b1", null, {
    id: band, k: "row", p: { role: "collab.view.plan.approval" }, c: [
      { id: `${band}.status`, k: "text", p: { text: "Needs your approval" } },
      { id: `${band}.actions`, k: "row", c: ["Review", "Send back", "Approve"].map((text, i) => ({
        id: `${band}.actions.${i}`, k: "button", p: { text, actions: { click: "click" } },
      })) },
    ],
  }]]);
  expect(node("main.b1").classList.contains("approval-pending")).toBe(true);
  expect(node("main.b1").querySelector(".cb-msg-quote")?.textContent).toBe("Make a plan");
  expect(node("main.b1").querySelector(".cb-msg-body")?.lastElementChild).toBe(node(band));
  const buttons = within(node(band)).getAllByRole("button");
  expect(buttons.map(b => b.textContent)).toEqual(["Review", "Send back", "Approve"]);
  const user = userEvent.setup(), from = sent.length;
  for (const button of buttons) await user.click(button);
  expect(sent.slice(from)).toEqual(buttons.map((_, i) => ({
    verb: "e", body: { ev: "action", sf: "s1", id: `${band}.actions.${i}`, act: "click" },
  })));
  frame(4, [["set", "main.b1", { approvalPending: null }], ["del", band]]);
  expect(node("main.b1").classList.contains("approval-pending")).toBe(false);
  expect(node("main.b1").classList.contains("for-me")).toBe(true);
  expect(node("main.b1").querySelector("[data-role='collab.view.plan.approval']")).toBeNull();
});

test("message copy omits hidden branches, hidden spans and password values", async () => {
  const { node, frame, sent } = fixture(message, { input: { props: ["text", "secret"], View: ({ attrs }) => <input {...attrs} type="password" /> } });
  frame(2, [["add", "copy", "main", null, { id: "copy", k: "message", p: { actions: [{ act: "copy" }], reveal: "always" }, c: [
    { id: "copy.md", k: "md", p: { text: "**Visible Markdown**" } },
    { id: "copy.hidden", k: "col", p: { hidden: true }, c: [{ id: "copy.hidden.text", k: "text", p: { text: "hidden branch" } }] },
    { id: "copy.spans", k: "text", p: { spans: [{ t: "public " }, { t: "hidden span ", s: "muted hide" }, { t: "text" }] } },
    { id: "copy.secret", k: "input", p: { secret: true, text: "hidden password" } },
  ] }]]);
  const user = userEvent.setup();
  const count = sent.length;
  await user.click(within(node("copy")).getByRole("button", { name: "Copy" }));
  expect(await navigator.clipboard.readText()).toBe("**Visible Markdown**\npublic text");
  expect(sent).toHaveLength(count);
});

test("steps require the current answer and submit the reported and locally picked values", async () => {
  const { node, sent } = fixture(questions);
  const view = within(node("main.steps"));
  const user = userEvent.setup();
  const count = sent.length;
  expect(view.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("2");
  await user.click(view.getByRole("button", { name: "Next" }));
  expect(sent).toHaveLength(count);
  expect(view.queryByRole("button", { name: "Skip" })).toBeNull();
  await user.click(view.getByRole("radio", { name: /Stoolap/ }));
  await user.click(view.getByRole("button", { name: "Next" }));
  await user.click(view.getByRole("button", { name: "Send" }));
  expect(sent.slice(count)).toEqual([
    { verb: "e", body: { sf: "s1", ev: "change", id: "main.steps", item: "db", value: "stoolap" } },
    { verb: "e", body: { sf: "s1", ev: "action", id: "main.steps", act: "next", item: "db" } },
    { verb: "e", body: { sf: "s1", ev: "action", id: "main.steps", act: "submit", value: { lang: "rust", db: "stoolap" } } },
  ]);
});

test("inline picks and list navigation keep Tern's event distinctions and program values", async () => {
  const { node, sent, frame } = fixture(questions);
  const user = userEvent.setup();
  const inl = within(node("main.inline"));
  const list = within(node("main.list"));
  await user.click(inl.getByRole("radio", { name: "Not yet" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "change", id: "main.inline", item: "go", value: "no" } });
  await user.click(list.getByRole("button", { name: /Tags/ }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "select", id: "main.list", item: "tags" } });
  expect(list.getByRole("checkbox", { name: "web" }).getAttribute("aria-checked")).toBe("true");
  await user.click(list.getByRole("checkbox", { name: "web" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "change", id: "main.list", item: "tags", value: ["ui"] } });
  frame(2, [["set", "main.list", { answers: { tags: ["rust"] }, step: 1 }]]);
  expect(list.getByRole("checkbox", { name: "rust" }).getAttribute("aria-checked")).toBe("true");
  expect(list.getByRole("checkbox", { name: "ui" }).getAttribute("aria-checked")).toBe("false");
  expect(list.getByRole("button", { name: "Submit" }).getAttribute("aria-disabled")).toBe("true");
});

test("the other field remains the program's input when a question closes and reopens", async () => {
  const { frame, node } = fixture(questions, { input: { props: ["text"],
    View: ({ attrs, node: current }) => <input {...attrs} defaultValue={String(current.props.text ?? "")} /> } });
  frame(2, [["set", "main.steps", { step: 0, items: [
    { id: "a", prompt: "First", choices: ["A"], other: true }, { id: "b", prompt: "Second", choices: ["B"] },
  ] }], ["add", "other", "main.steps", null, { id: "other", k: "input", p: { key: "a.other", text: "" } }],
  ["add", "unrelated", "main.steps", null, { id: "unrelated", k: "input", p: { key: "not-other", text: "None" } }]]);
  const user = userEvent.setup();
  const group = within(node("main.steps"));
  const input = group.getByRole<HTMLInputElement>("textbox");
  await user.type(input, "İzmir");
  await user.click(group.getByRole("button", { name: "Next" }));
  expect(group.queryByRole("textbox")).toBeNull();
  expect(node("other")).toBe(input);
  await user.click(group.getByRole("button", { name: "Back" }));
  expect(group.getByRole("textbox")).toBe(input);
  expect(input.value).toBe("İzmir");
  expect((input.getRootNode() as ShadowRoot).activeElement).toBe(input);
  expect(node("unrelated")).toBeNull();
});

test("prompt suggestion chips draw AiMagic for sparkles without changing the shared icon", () => {
  const { frame, node } = fixture(suggestions);
  frame(2, [
    ["set", "main.chips", { composerPart: "suggestions", items: [{ text: "Run the tests", icon: "sparkles" }] }],
    ["add", "sparkles", "main", null, { id: "sparkles", k: "icon", p: { name: "sparkles" } }],
  ]);
  const paths = (element: HTMLElement) => Array.from(element.querySelectorAll("svg path"), path => path.getAttribute("d"));
  const iconPaths = (icon: typeof AiMagicIcon) => icon.filter(([tag]) => tag === "path").map(([, attrs]) => attrs.d);
  const chip = within(node("main.chips")).getByRole("button", { name: "Run the tests" });
  expect(paths(chip)).toEqual(iconPaths(AiMagicIcon));
  expect(paths(node("sparkles"))).toEqual(iconPaths(SparklesIcon));
});

test("suggestions, toast controls and segments emit their own actions", async () => {
  const s = fixture(suggestions);
  const t = fixture(toast);
  const g = fixture(seg);
  const user = userEvent.setup();
  await user.click(within(s.node("main.chips")).getByRole("button", { name: "Türkçe bir öneri" }));
  expect(s.sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "activate", id: "main.chips", item: "Türkçe bir öneri" } });
  t.frame(3, [["add", "dock.retry", "dock", null, { id: "dock.retry", k: "toast", p: { text: "An action without a label", action: "retry" } }]]);
  expect(t.shadow.querySelectorAll(".cb-toast-layer > .cb-notice")).toHaveLength(3);
  expect(t.shadow.querySelector(".cb-toast-layer > .cb-notice")?.textContent).toContain("An action without a label");
  await user.click(within(t.shadow.querySelector<HTMLElement>(".cb-toast-layer > .cb-notice")!).getByRole("button", { name: "Retry" }));
  expect(t.sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "action", id: "dock.retry", act: "retry" } });
  expect(t.shadow.querySelectorAll(".cb-toast-layer > .cb-notice")).toHaveLength(3);
  expect(g.node("dock.bar.right").parentElement?.className).toBe("cb-st-r");
  const right = g.node("dock.bar.right");
  await user.click(g.node("dock.bar.click"));
  expect(g.sent.at(-1)).toEqual({ verb: "e", body: { sf: "s1", ev: "action", id: "dock.bar.click", act: "help" } });
  g.frame(2, [["set", "dock.bar.click", { text: "View help" }]]);
  expect(g.node("dock.bar.right")).toBe(right);
});

test("explicit and fallback protocol parts need no program identity", () => {
  const { frame, node } = fixture(message);
  frame(2, [["set", "main.a1", { role: "collab.view.assistant", chatPart: "unsupported" }],
    ["set", "main.a2", { role: "collab.view.assistant" }],
    ["set", "main.a3", { role: "other.user", chatPart: "prompt" }],
    ["add", "composer", "s1", null, { id: "composer", k: "row", p: { role: "collab.view.editor", ask: true, folded: true } }]]);
  expect(node("main.a1").dataset.chatPart).toBeUndefined();
  expect(node("main.a2").dataset.chatPart).toBe("reply");
  expect(node("main.a3").dataset.chatPart).toBe("prompt");
  expect(node("composer").dataset.composerPart).toBe("composer");
  expect(node("composer").dataset.composerFolded).toBe("true");
});
