// @vitest-environment jsdom
import { act, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import recording from "../../fixtures/kinds/work-fold.jsonl?raw";
import { fixture } from "./tsp-fixture";

test("a work run times the answer, adds the lines and leaves its opening thoughts inside it", async () => {
  const { node, shadow, sent } = fixture(recording);
  const heads = [...shadow.querySelectorAll(".cb-work-head")];
  expect(heads.map(head => [...head.querySelectorAll(".cb-work-head-line > :not(.cb-work-ring)")].map(part => part.textContent)))
    .toEqual([["Worked", "4.4s", "· 3 steps"], ["Worked", "0.7s"]]);
  expect(heads[0].querySelector(".cb-changes-stat")?.textContent).toBe("+8 −2");
  expect(heads.every(head => head.tagName === "DIV" && !head.hasAttribute("aria-expanded"))).toBe(true);
  expect(shadow.querySelectorAll(".cb-work-line")).toHaveLength(3);
  expect(node("note").classList.contains("cb-folded")).toBe(true);
  const edit = node("edit"), body = node("result");
  expect(edit.querySelector(".cb-tool-body")?.hasAttribute("hidden")).toBe(true);
  expect(node("thought").parentElement).toBe(node("answer"));
  const line = [...shadow.querySelectorAll(".cb-work-line")].find(line => line.textContent?.startsWith("Edit")) as HTMLElement;
  const user = userEvent.setup();
  const sentBefore = sent.length;
  await user.click(line);
  expect(edit.classList.contains("cb-work-open")).toBe(true);
  expect(node("result")).toBe(body);
  await user.keyboard("{Enter}");
  expect(node("edit")).toBe(edit);
  expect(edit.querySelector(".cb-tool-body")?.hasAttribute("hidden")).toBe(true);
  expect(sent).toHaveLength(sentBefore);
});

test("Native, Raw and output Copy keep their tool open", async () => {
  const { frame, node, sent } = fixture(recording);
  frame(2, [["add", "output", "test", null, { id: "output", k: "block", c: [
    { id: "native", k: "text", p: { text: "Test summary" } },
    { id: "output.raw", k: "ansi", p: { text: "\u001b[32m25 passed\u001b[0m" } },
  ] }]]);
  const user = userEvent.setup();
  const tool = node("test");
  const line = tool.querySelector(".cb-work-line")!;
  const count = sent.length;
  await user.click(line);
  const button = (name: string) => within(node("output")).getByRole("button", { name });
  expect(node("output").dataset.view).toBe("native");
  await user.click(button("Copy output"));
  expect(await navigator.clipboard.readText()).toBe("25 passed");
  await navigator.clipboard.writeText("");
  await user.click(button("Raw"));
  expect(node("output").dataset.view).toBe("raw");
  await user.click(button("Copy output"));
  expect(await navigator.clipboard.readText()).toBe("25 passed");
  await user.click(button("Native"));
  expect(node("output").dataset.view).toBe("native");
  expect(line.getAttribute("aria-expanded")).toBe("true");
  expect(sent).toHaveLength(count);
});

test("the Command use card stays visible after a collapsed tool step", () => {
  const { node, frame } = fixture(recording);
  frame(2, [
    ["add", "uses-tool", "main", null, { id: "uses-tool", k: "tool", p: { title: "List files", status: "done" }, c: [
      { id: "uses-output", k: "text", p: { text: "src" } },
    ] }],
    ["add", "uses", "main", null, { id: "uses", k: "col", p: { role: "collab.view.uses" }, c: [
      { id: "uses-card", k: "card", p: { head: "Command use" }, c: [
        { id: "uses-scope", k: "text", p: { text: "Kept on this machine only" } },
      ] },
    ] }],
  ]);
  expect(node("uses-tool").querySelector(".cb-tool-body")?.hasAttribute("hidden")).toBe(true);
  expect(node("uses").classList.contains("cb-folded")).toBe(false);
  expect(node("uses").textContent).toContain("Command use");
});

test("work off bypasses grouping and the optional thought fold chains finished sections", async () => {
  const bare = fixture(recording, undefined, { foldWork: false });
  expect(bare.shadow.querySelector(".cb-work-head")).toBeNull();
  expect(bare.node("read").classList.contains("cb-folded")).toBe(false);
  const { node, shadow, frame } = fixture(recording, undefined, { foldThinking: true });
  const first = node("first-thought");
  expect(node("second-thought").classList.contains("cb-folded")).toBe(true);
  expect(node("follow").querySelectorAll(".cb-thinking-head")).toHaveLength(1);
  await userEvent.setup().click(node("follow").querySelector(".cb-thinking-head")!);
  expect(node("first-thought")).toBe(first);
  expect(node("second-thought").classList.contains("cb-folded")).toBe(false);
  frame(2, [["set", "second-thought", { live: true }]]);
  expect(node("second-thought").classList.contains("cb-thinking")).toBe(false);
  expect(shadow.querySelectorAll(".cb-thinking-head")).toHaveLength(2);
});

test("a run shows five lines, then all on request; a nested call is not a step", async () => {
  const { node, shadow, frame } = fixture(recording);
  frame(2, [
    ...Array.from({ length: 7 }, (_, i) => ["add", `extra-${i}`, "main", "answer", { id: `extra-${i}`, k: "tool", p: { title: `Call ${i}`, status: "done" } }]),
    ["add", "nested", "edit", null, { id: "nested", k: "tool", p: { title: "Nested", meta: ["+1 −3"] } }],
  ]);
  const head = shadow.querySelector<HTMLElement>(".cb-work-head.cb-work-toggles")!;
  const labels = () => [...shadow.querySelectorAll(".cb-work-line")].map(line => line.textContent);
  expect(head.querySelector(".cb-changes-stat")?.textContent).toBe("+9 −5");
  expect(head.querySelector(".cb-fold-older")?.textContent).toBe("5 earlier steps");
  expect(labels()).toEqual(["Call 2", "Call 3", "Call 4", "Call 5", "Call 6"]);
  const user = userEvent.setup();
  await user.click(head.querySelector(".cb-work-toggle")!);
  expect(labels()).toEqual(["Read", "Edit", "Testcargo nextest run", ...Array.from({ length: 7 }, (_, i) => `Call ${i}`)]);
  expect(node("read").querySelector(".cb-tool-target.path")?.textContent).toBe("src/parser.rs");
  await user.keyboard("{Enter}");
  expect(labels()).toEqual(["Call 2", "Call 3", "Call 4", "Call 5", "Call 6"]);
  expect(node("nested").classList.contains("cb-work")).toBe(false);
});

test.each([false, true])("a live thought can close locally and settles according to foldThinking=%s", async foldThinking => {
  const { node, shadow, frame } = fixture(recording, undefined, { foldThinking });
  const add = (id: string) => ["add", id, "main", null, { id, k: "col", p: { chatPart: "reply" }, c: [
    { id: `${id}-thought`, k: "section", p: { chatPart: "thought", head: "Thinking", live: true, collapsed: true, collapsible: true }, c: [
      { id: `${id}-body`, k: "md", p: { text: "First chunk" } },
    ] },
  ] }];
  const first = () => node("reason-thought").querySelector(".cb-section-head")!;
  frame(2, [add("reason")]);
  expect(first().getAttribute("aria-expanded")).toBe("true");
  const user = userEvent.setup();
  await user.click(first());
  frame(3, [["text", "reason-body", "append", " and more"]]);
  expect(first().getAttribute("aria-expanded")).toBe("false");
  frame(4, [["set", "reason-thought", { live: false }], add("next-reason")]);
  expect(node("next-reason-thought").querySelector(".cb-section-head")?.getAttribute("aria-expanded")).toBe("true");
  frame(5, [["set", "next-reason-thought", { live: false }],
    ["add", "command", "main", null, { id: "command", k: "tool", p: { title: "Command", status: "running" } }]]);
  expect(node("reason-thought").classList.contains("cb-folded")).toBe(foldThinking);
  expect(node("next-reason-thought").classList.contains("cb-folded")).toBe(foldThinking);
  expect(shadow.textContent?.includes("First chunk and more")).toBe(true);
  frame(6, [["add", "response", "main", null, { id: "response", k: "col", p: { chatPart: "reply" }, c: [
    { id: "response-md", k: "md", p: { text: "Answer" } },
  ] }]]);
  if (!foldThinking) {
    expect(first().getAttribute("aria-expanded")).toBe("false");
    expect(node("next-reason-thought").querySelector(".cb-section-head")?.getAttribute("aria-expanded")).toBe("true");
  }
});

test("thoughts take work slots; a manually opened older thought stays visible after focus leaves it", async () => {
  const { node, shadow, frame } = fixture(recording);
  frame(2, [["add", "think", "main", null, { id: "think", k: "col", p: { chatPart: "reply" }, c: [
    { id: "thoughts", k: "section", p: { chatPart: "thought", collapsible: true, live: true }, c: [
      { id: "chunk", k: "md", p: { text: "**First**\n\nOne." } },
    ] },
  ] }]]);
  const first = node("thoughts").querySelector<HTMLElement>(".cb-section-head")!;
  const user = userEvent.setup();
  await user.click(first);
  expect(first.getAttribute("aria-expanded")).toBe("false");
  frame(3, [["text", "chunk", "append", "\n\n**Second**\n\nTwo."]]);
  expect(first.getAttribute("aria-expanded")).toBe("false");
  expect(node("thoughts").querySelectorAll(".cb-section-head")).toHaveLength(2);
  await user.click(first);
  first.blur();
  frame(4, [
    ...Array.from({ length: 5 }, (_, i) => ["add", `last-${i}`, "main", null, { id: `last-${i}`, k: "tool", p: { title: `Work ${i}`, status: "done" } }]),
    ["add", "boundary", "main", null, { id: "boundary", k: "text", p: { text: "Answer" } }],
  ]);
  const lines = () => [...shadow.querySelectorAll(".cb-work-line")].map(line => line.textContent).filter(label => label?.startsWith("Work "));
  expect(lines()).toEqual(["Work 0", "Work 1", "Work 2", "Work 3", "Work 4"]);
  const steps = [...node("thoughts").querySelectorAll<HTMLElement>("[data-thought-step]")];
  expect(steps.map(step => step.hidden)).toEqual([false, false]);
  frame(5, [["set", "thoughts", { live: false }]]);
  expect(steps.map(step => step.hidden)).toEqual([false, true]);
  const head = shadow.querySelector<HTMLElement>(".cb-work-head.cb-work-toggles")!;
  expect(head.querySelector(".cb-fold-older")?.textContent).toBe("1 earlier step");
  await user.click(head.querySelector(".cb-work-toggle")!);
  expect(steps.map(step => step.hidden)).toEqual([false, false]);
});

test("thought headings come from top-level bold paragraphs; legacy labels and plain body text draw once", async () => {
  const { node, frame } = fixture(recording);
  const title = () => node("thought").querySelector<HTMLElement>(".cb-section-head")!;
  frame(2, [["set", "thought", { live: true, head: "@cedar · Thinking" }],
    ["set", "thought-body", { text: "First plain chunk." }]]);
  expect(title().textContent).toBe("");
  expect(node("thought-body").textContent).toBe("First plain chunk.");
  const user = userEvent.setup();
  title().focus();
  await user.keyboard("{Enter}");
  expect(title().getAttribute("aria-expanded")).toBe("false");
  frame(3, [["set", "thought-body", { text: "**@cedar · Compar" }]]);
  expect(title().textContent).toBe("Thought");
  expect(node("thought-body").querySelector(".cb-section-body")?.textContent).toBe("");
  frame(4, [["set", "thought-body", { text: "**@cedar · Compare headers**\n\nKeep this paragraph.\n\n**Then check the parser**" }]]);
  expect(title().querySelector(".cb-head")?.textContent).toBe("@cedar · Compare headers");
  expect(title().getAttribute("aria-expanded")).toBe("false");
  await user.keyboard("{Enter}");
  expect(title().getAttribute("aria-expanded")).toBe("true");
  expect(node("thought-body").textContent).toContain("Keep this paragraph.");
  const heads = () => [...node("thought").querySelectorAll(".cb-section-head .cb-head")].map(head => head.textContent);
  expect(heads()).toEqual(["@cedar · Compare headers", "Then check the parser"]);
  for (const [i, source] of ["```text\n**code**\n```", "- **List item**"].entries()) {
    frame(5 + i, [["set", "thought-body", { text: source }]]);
    expect(heads()).toEqual([]);
  }
  frame(7, [["set", "thought-body", { text: "**The only title**" }]]);
  expect(heads()).toEqual(["The only title"]);
  frame(8, [["text", "thought-body", "append", " is now part of a paragraph"]]);
  expect(heads()).toEqual([]);
  expect(node("thought-body").textContent).toBe("The only title is now part of a paragraph");
  frame(9, [["set", "thought-body", { text: "**First** and **last**" }]]);
  expect(heads()).toEqual([]);
  frame(10, [["set", "thought", { author: "@cedar" }], ["set", "thought-body", { text: "**First**\n\n**Second**" }]]);
  expect(heads()).toEqual(["@cedar · First", "@cedar · Second"]);
  frame(11, [["set", "thought-body", { text: "Paragraph one.\n\nParagraph two." }]]);
  // Before a title each paragraph is its own step, named as Tern names it.
  expect(node("thought-body").textContent).toBe("@cedar · Paragraph one.@cedar · Paragraph two.");
});

test.each([false, true])("a legacy thought with a non-Markdown child keeps its head and all children (has Markdown: %s)", async hasMarkdown => {
  const { frame, node, shadow } = fixture(recording);
  frame(2, [
    ["add", "legacy", "main", null, { id: "legacy", k: "col", p: { chatPart: "reply" }, c: [
      { id: "legacy.section", k: "section", p: { chatPart: "thought", head: "Legacy heading", collapsible: true, collapsed: true }, c: [
        ...(hasMarkdown ? [{ id: "legacy.md", k: "md", p: { text: "**One**\n\n**Two**\n\n**Three**" } }] : []),
        { id: "legacy.text", k: "text", p: { text: "Keep this extra child." } },
      ] },
    ] }],
    ...Array.from({ length: 4 }, (_, i) => ["add", `tool.${i}`, "main", null, { id: `tool.${i}`, k: "tool", p: { title: `Call ${i}` } }]),
  ]);
  expect(shadow.querySelector(".cb-fold-older")).toBeNull();
  expect(node("legacy.text")?.textContent).toBe("Keep this extra child.");
  if (hasMarkdown) expect(node("legacy.md")?.textContent).toBe("OneTwoThree");
  const head = node("legacy.section").querySelector<HTMLElement>(".cb-section-head")!;
  expect(head?.textContent).toBe("Legacy heading");
  expect(head.getAttribute("aria-expanded")).toBe("true");
  head.focus();
  await userEvent.setup().keyboard("{Enter}");
  expect(head.getAttribute("aria-expanded")).toBe("false");
  await userEvent.setup().keyboard(" ");
  expect(head.getAttribute("aria-expanded")).toBe("true");
});

test("toasts stay above the run and an unknown explicit part takes precedence over a reply role", () => {
  const { frame, node, shadow } = fixture(recording, undefined, { foldThinking: true });
  expect(node("first-thought").classList.contains("cb-thinking")).toBe(true);
  frame(2, [["add", "transient", "main", "edit", { id: "transient", k: "toast", p: { text: "A toast", ttl: 10000 } }]]);
  expect(shadow.querySelectorAll(".cb-work-head")).toHaveLength(2);
  expect(shadow.querySelector(".cb-toast-layer")?.textContent).toContain("A toast");
  frame(3, [["set", "follow", { chatPart: "custom" }]]);
  expect(shadow.querySelectorAll(".cb-work-head")).toHaveLength(1);
  expect(node("first-thought").classList.contains("cb-thinking")).toBe(false);
});

test("only the last reveal opens its step before measuring the nested target", async () => {
  const { frame, node, shadow } = fixture(recording);
  const viewport = shadow.querySelector<HTMLElement>(".cb-main-viewport")!;
  viewport.style.overflowY = "auto";
  Object.defineProperties(viewport, { scrollHeight: { value: 900 }, clientHeight: { value: 200 } });
  const target = node("result");
  target.getBoundingClientRect = () => {
    expect(node("edit").classList.contains("cb-work-open")).toBe(true);
    return new DOMRect(0, 400, 100, 20);
  };
  frame(2, [["reveal", "read", "start"], ["reveal", "result", "start"]]);
  expect(viewport.scrollTop).toBe(0);
  await act(async () => { await new Promise(requestAnimationFrame); });
  expect(node("read").querySelector(".cb-work-line")?.getAttribute("aria-expanded")).toBe("false");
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
  expect(tool.classList.contains("cb-work-now")).toBe(true);
  keep.focus();
  draws.length = 0;
  frame(3, [["text", "chunk", "append", " more text"]]);
  expect(draws).toEqual([]);
  frame(4, [["set", "live", { status: "done" }], ["add", "boundary", "main", null, { id: "boundary", k: "text", p: { text: "Done" } }]]);
  expect(node("live")).toBe(tool);
  expect(tool.parentElement).toBe(parent);
  expect(tool.classList.contains("cb-folded")).toBe(false);
  expect((keep.getRootNode() as ShadowRoot).activeElement).toBe(keep);
});

test("100 text updates and unrelated rows read no selection or position in FoldedMain", () => {
  const { frame, node, shadow } = fixture(recording);
  const viewport = shadow.querySelector<HTMLElement>(".cb-main-viewport")!;
  Object.defineProperties(viewport, { scrollHeight: { value: 900 }, clientHeight: { value: 200 } });
  viewport.removeAttribute("data-following");
  const calls: string[] = [];
  const count = (name: string) => { if (new Error().stack?.includes("fold.tsx:")) calls.push(name); };
  const selection = document.getSelection.bind(document);
  const readSelection = vi.spyOn(document, "getSelection").mockImplementation(() => { count("getSelection"); return selection(); });
  const rect = vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(() => {
    count("getBoundingClientRect"); return new DOMRect(0, 0, 100, 20);
  });
  const rects = vi.spyOn(Element.prototype, "getClientRects").mockImplementation(() => {
    count("getClientRects"); return [new DOMRect(0, 0, 100, 20)] as unknown as DOMRectList;
  });
  try {
    for (let i = 0; i < 100; i++) frame(i + 2, [
      ["set", "follow-answer", { text: `Frame ${i}` }],
      ["add", `tail.${i}`, "main", null, { id: `tail.${i}`, k: "text", p: { text: "Outside the run" } }],
    ]);
    expect(node("follow-answer").textContent).toBe("Frame 99");
    expect(node("tail.99").textContent).toBe("Outside the run");
    expect(calls).toEqual([]);
  } finally { readSelection.mockRestore(); rect.mockRestore(); rects.mockRestore(); }
});
