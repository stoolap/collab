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

test("toasts stay above the run and an unknown explicit part takes precedence over a reply role", () => {
  const { frame, node, shadow } = fixture(recording);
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
