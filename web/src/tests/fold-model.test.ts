import { expect, test } from "vitest";
import type { Node } from "../engine";
import { foldLayout } from "../tsp/kinds/fold-model";

const row = (id: string, kind: string, props: Node["props"] = {}, children: string[] = []): Node =>
  ({ id, kind, props, children, parent: "main" });
const tool = (id: string, status: string, member = "cedar") => row(id, "tool", { status, actor: { text: member, seed: member } });
const reply = row("reply", "message", { chatPart: "reply" }, ["text"]);
const prose = row("text", "text");
const message = row("message", "message", { chatPart: "prompt" });

function runs(top: Node[], children: Node[] = [prose]) {
  const nodes = new Map([...top, ...children].map(node => [node.id, node]));
  return foldLayout(top.map(node => node.id), id => nodes.get(id), true, true).runs;
}

test("a reply below the run does not finish a running or preparing tool", () => {
  for (const status of ["running", "pending", "done"]) {
    expect(runs([tool("read", status), reply]).map(run => run.working)).toEqual([status !== "done"]);
  }
});

test("a mixed run stays working without opening its last, finished step", () => {
  const [run] = runs([tool("read", "running"), tool("edit", "done", "pebble"), message]);
  expect(run.steps.map(step => step.actor)).toEqual(["cedar", "pebble"]);
  expect(run.working).toBe(true);
  expect(run.openTail).toBe(false);
});

test("a live thought stays working until its own stream ends", () => {
  const thoughts = row("reply", "message", { chatPart: "reply" }, ["thought"]);
  for (const live of [true, false]) {
    const thought = row("thought", "section", { chatPart: "thought", live });
    expect(runs([thoughts, message], [thought]).map(run => run.working)).toEqual([live]);
  }
});

test("hidden rows and toasts do not end the last streaming reply", () => {
  const text = { ...prose, props: { stream: true } };
  const read = tool("read", "done");
  const hidden = row("hidden", "message", { hidden: true });
  const toast = row("toast", "toast");
  expect(runs([read, reply, hidden, toast], [text]).map(run => run.working)).toEqual([true]);
  expect(runs([read, reply, hidden, message, toast], [text]).map(run => run.working)).toEqual([false]);
});

test("the existing tail, cancelled and error rules apply to a run without active steps", () => {
  expect(runs([tool("read", "done")]).map(run => run.working)).toEqual([true]);
  expect(runs([tool("read", "cancelled")]).map(run => run.working)).toEqual([false]);
  expect(runs([tool("read", "error"), reply], [{ ...prose, props: { stream: true } }]).map(run => run.working)).toEqual([false]);
});
