// @vitest-environment jsdom
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import recording from "../../fixtures/kinds/work-fold.jsonl?raw";
import { fixture } from "./tsp-fixture";

test("a work run times the answer, adds the lines and leaves its opening thoughts inside it", async () => {
  const { node, shadow, sent } = fixture(recording);
  const heads = [...shadow.querySelectorAll(".sf-work-head")];
  expect(heads.map(head => head.textContent)).toEqual(["Worked for 4.4s+8 −2", "Worked for 0.7s"]);
  expect(heads.every(head => head.tagName === "DIV" && !head.hasAttribute("aria-expanded"))).toBe(true);
  expect(shadow.querySelectorAll(".sf-work-line")).toHaveLength(3);
  expect(node("note").classList.contains("sf-folded")).toBe(true);
  const edit = node("edit"), body = node("result");
  expect(edit.classList.contains("sf-folded")).toBe(true);
  expect(node("thought").parentElement).toBe(node("answer"));
  const line = [...shadow.querySelectorAll(".sf-work-line")].find(line => line.textContent?.startsWith("Edit")) as HTMLElement;
  const user = userEvent.setup();
  const sentBefore = sent.length;
  await user.click(line);
  expect(edit.classList.contains("sf-work-open")).toBe(true);
  expect(node("result")).toBe(body);
  await user.keyboard("{Enter}");
  expect(node("edit")).toBe(edit);
  expect(edit.classList.contains("sf-folded")).toBe(true);
  expect(sent).toHaveLength(sentBefore);
});

test("work off bypasses grouping and the optional thought fold chains finished sections", async () => {
  const bare = fixture(recording, undefined, { foldWork: false });
  expect(bare.shadow.querySelector(".sf-work-head")).toBeNull();
  expect(bare.node("read").classList.contains("sf-folded")).toBe(false);
  const { node, shadow, frame } = fixture(recording, undefined, { foldThinking: true });
  const first = node("first-thought");
  expect(node("second-thought").classList.contains("sf-folded")).toBe(true);
  expect(node("follow").querySelectorAll(".sf-thinking-head")).toHaveLength(1);
  await userEvent.setup().click(node("follow").querySelector(".sf-thinking-head")!);
  expect(node("first-thought")).toBe(first);
  expect(node("second-thought").classList.contains("sf-folded")).toBe(false);
  frame(2, [["set", "second-thought", { live: true }]]);
  expect(node("second-thought").classList.contains("sf-thinking")).toBe(false);
  expect(shadow.querySelectorAll(".sf-thinking-head")).toHaveLength(2);
});

test("a run shows five lines, then all on request; a nested call is not a step", async () => {
  const { node, shadow, frame } = fixture(recording);
  frame(2, [
    ...Array.from({ length: 7 }, (_, i) => ["add", `extra-${i}`, "main", "answer", { id: `extra-${i}`, k: "tool", p: { title: `Call ${i}`, status: "done" } }]),
    ["add", "nested", "edit", null, { id: "nested", k: "tool", p: { title: "Nested", meta: ["+1 −3"] } }],
  ]);
  const head = shadow.querySelector<HTMLButtonElement>("button.sf-work-head")!;
  const labels = () => [...shadow.querySelectorAll(".sf-work-line")].map(line => line.textContent);
  expect(head.textContent).toMatch(/\+9 −5\+5/);
  expect(labels()).toEqual(["Call 2", "Call 3", "Call 4", "Call 5", "Call 6"]);
  const user = userEvent.setup();
  await user.click(head);
  expect(labels()).toEqual(["Readsrc/parser.rs", "Edit+9 −5src/parser.rs", "Testcargo nextest run", ...Array.from({ length: 7 }, (_, i) => `Call ${i}`)]);
  await user.keyboard("{Enter}");
  expect(labels()).toEqual(["Call 2", "Call 3", "Call 4", "Call 5", "Call 6"]);
  expect(node("nested").classList.contains("sf-work")).toBe(false);
});

test.each([false, true])("a live thought can close locally and settles according to foldThinking=%s", async foldThinking => {
  const { node, shadow, frame } = fixture(recording, undefined, { foldThinking });
  const add = (id: string) => ["add", id, "main", null, { id, k: "col", p: { chatPart: "reply" }, c: [
    { id: `${id}-thought`, k: "section", p: { chatPart: "thought", head: "Thinking", live: true, collapsed: true, collapsible: true }, c: [
      { id: `${id}-body`, k: "md", p: { text: "First chunk" } },
    ] },
  ] }];
  const first = () => node("reason-thought").querySelector(".sf-section-head")!;
  frame(2, [add("reason")]);
  expect(first().getAttribute("aria-expanded")).toBe("true");
  const user = userEvent.setup();
  await user.click(first());
  frame(3, [["text", "reason-body", "append", " and more"]]);
  expect(first().getAttribute("aria-expanded")).toBe("false");
  frame(4, [["set", "reason-thought", { live: false }], add("next-reason")]);
  expect(node("next-reason-thought").querySelector(".sf-section-head")?.getAttribute("aria-expanded")).toBe("true");
  frame(5, [["set", "next-reason-thought", { live: false }],
    ["add", "command", "main", null, { id: "command", k: "tool", p: { title: "Command", status: "running" } }]]);
  expect(node("reason").classList.contains("sf-folded")).toBe(foldThinking);
  expect(node("next-reason").classList.contains("sf-folded")).toBe(foldThinking);
  expect(shadow.textContent?.includes("First chunk and more")).toBe(true);
  frame(6, [["add", "response", "main", null, { id: "response", k: "col", p: { chatPart: "reply" }, c: [
    { id: "response-md", k: "md", p: { text: "Answer" } },
  ] }]]);
  if (!foldThinking) {
    expect(first().getAttribute("aria-expanded")).toBe("false");
    expect(node("next-reason-thought").querySelector(".sf-section-head")?.getAttribute("aria-expanded")).toBe("true");
  }
});

test("open thoughts stay visible without taking slots from the five work steps", async () => {
  const { node, shadow, frame } = fixture(recording);
  frame(2, [
    ...Array.from({ length: 2 }, (_, i) => ["add", `think-${i}`, "main", null, { id: `think-${i}`, k: "col", p: { chatPart: "reply" }, c: [
      { id: `thought-${i}`, k: "section", p: { chatPart: "thought", head: `Thought ${i}`, collapsible: true, collapsed: true } },
    ] }]),
    ...Array.from({ length: 6 }, (_, i) => ["add", `last-${i}`, "main", null, { id: `last-${i}`, k: "tool", p: { title: `Work ${i}`, status: "done" } }]),
    ["add", "boundary", "main", null, { id: "boundary", k: "text", p: { text: "Answer" } }],
  ]);
  const lines = () => [...shadow.querySelectorAll(".sf-work-line")].map(line => line.textContent).filter(label => label?.startsWith("Work "));
  expect(lines()).toEqual(["Work 1", "Work 2", "Work 3", "Work 4", "Work 5"]);
  for (let i = 0; i < 2; i++) expect(node(`think-${i}`).classList.contains("sf-folded")).toBe(false);
  await userEvent.setup().click(shadow.querySelector("button.sf-work-head")!);
  expect(lines()).toEqual(["Work 0", "Work 1", "Work 2", "Work 3", "Work 4", "Work 5"]);
});

test("a standalone bold thought title becomes the toggle label without duplicating the paragraph", async () => {
  const { node, frame } = fixture(recording);
  const title = () => node("thought").querySelector<HTMLElement>(".sf-section-head")!;
  frame(2, [["set", "thought", { live: true, head: "@cedar · Thinking" }],
    ["set", "thought-body", { text: "First plain chunk." }]]);
  expect(title().textContent).toBe("@cedar · Thinking");
  expect(node("thought-body").textContent).toBe("First plain chunk.");
  const user = userEvent.setup();
  title().focus();
  await user.keyboard("{Enter}");
  expect(title().getAttribute("aria-expanded")).toBe("false");
  frame(3, [["set", "thought-body", { text: "**@cedar · Compar" }]]);
  expect(title().textContent).toBe("@cedar · Thinking");
  expect(node("thought").classList.contains("sf-thought-title")).toBe(true);
  frame(4, [["set", "thought-body", { text: "**@cedar · Compare headers**\n\nKeep this paragraph.\n\n**Then check the parser**" }]]);
  expect(title().textContent).toBe("@cedar · Compare headers");
  expect(title().getAttribute("aria-expanded")).toBe("false");
  await user.keyboard("{Enter}");
  expect(title().getAttribute("aria-expanded")).toBe("true");
  expect(node("thought").classList.contains("sf-thought-title")).toBe(true);
  expect(node("thought-body").textContent).toContain("Keep this paragraph.");
  expect(node("thought-body").textContent).toContain("Then check the parser");
  for (const [i, source] of ["```text\n**code**\n```", "- **List item**"].entries()) {
    frame(5 + i, [["set", "thought-body", { text: source }]]);
    expect(title().textContent).toBe("@cedar · Thinking");
    expect(node("thought").classList.contains("sf-thought-title")).toBe(false);
  }
  frame(7, [["set", "thought-body", { text: "**The only title**" }]]);
  expect(title().textContent).toBe("The only title");
  expect(node("thought").classList.contains("sf-thought-title")).toBe(true);
  frame(8, [["text", "thought-body", "append", " is now part of a paragraph"]]);
  expect(title().textContent).toBe("@cedar · Thinking");
  expect(node("thought").classList.contains("sf-thought-title")).toBe(false);
  expect(node("thought-body").textContent).toBe("The only title is now part of a paragraph");
  frame(9, [["set", "thought-body", { text: "**First** and **last**" }]]);
  expect(node("thought").classList.contains("sf-thought-title")).toBe(false);
});

test("toasts stay above the run and an unknown explicit part takes precedence over a reply role", () => {
  const { frame, node, shadow } = fixture(recording, undefined, { foldThinking: true });
  expect(node("first-thought").classList.contains("sf-thinking")).toBe(true);
  frame(2, [["add", "transient", "main", "edit", { id: "transient", k: "toast", p: { text: "A toast", ttl: 10000 } }]]);
  expect(shadow.querySelectorAll(".sf-work-head")).toHaveLength(2);
  expect(shadow.querySelector(".sf-toast-layer")?.textContent).toContain("A toast");
  frame(3, [["set", "follow", { chatPart: "custom" }]]);
  expect(shadow.querySelectorAll(".sf-work-head")).toHaveLength(1);
  expect(node("first-thought").classList.contains("sf-thinking")).toBe(false);
});

test("only the last reveal opens its step before measuring the nested target", () => {
  const { frame, node, shadow } = fixture(recording);
  const viewport = shadow.querySelector<HTMLElement>(".sf-main-viewport")!;
  viewport.style.overflowY = "auto";
  Object.defineProperties(viewport, { scrollHeight: { value: 900 }, clientHeight: { value: 200 } });
  const target = node("result");
  target.getBoundingClientRect = () => {
    expect(node("edit").classList.contains("sf-work-open")).toBe(true);
    return new DOMRect(0, 400, 100, 20);
  };
  frame(2, [["reveal", "read", "start"], ["reveal", "result", "start"]]);
  expect(node("read").classList.contains("sf-folded")).toBe(true);
  expect(node("result")).toBe(target);
  expect(viewport.scrollTop).toBe(400);
});

test("a stream does not redraw an unchanged card, and settling preserves its parent and focus", () => {
  const draws: string[] = [];
  const { frame, node } = fixture(recording, { sample: { props: ["text"], View: ({ attrs, node }) => {
    draws.push(node.id);
    return <button {...attrs}>{String(node.props.text ?? "")}</button>;
  } } });
  frame(2, [["add", "live", "main", null, { id: "live", k: "tool", p: { title: "Live", status: "running" }, c: [
    { id: "keep", k: "sample", p: { text: "Keep focus" } }, { id: "chunk", k: "md", p: { text: "Streaming" } },
  ] }]]);
  const keep = node("keep"), tool = node("live"), parent = tool.parentElement;
  expect(tool.classList.contains("sf-work-now")).toBe(true);
  keep.focus();
  draws.length = 0;
  frame(3, [["text", "chunk", "append", " more text"]]);
  expect(draws).toEqual([]);
  frame(4, [["set", "live", { status: "done" }], ["add", "boundary", "main", null, { id: "boundary", k: "text", p: { text: "Done" } }]]);
  expect(node("live")).toBe(tool);
  expect(tool.parentElement).toBe(parent);
  expect(tool.classList.contains("sf-folded")).toBe(false);
  expect((keep.getRootNode() as ShadowRoot).activeElement).toBe(keep);
});
