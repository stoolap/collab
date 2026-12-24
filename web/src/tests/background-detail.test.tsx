// @vitest-environment jsdom
import { fireEvent } from "@testing-library/react";
import { expect, test } from "vitest";
import { fixture } from "./tsp-fixture";

const hello = [
  { t: 0, dir: "out", verb: "q", params: {}, body: { q: "hello", v: [1], app: "kinds", ver: "fixture", features: [] } },
  { t: 0, dir: "in", verb: "r", params: {}, body: { r: "hello", v: 1, term: "tern", apc: 65536, cols: 100 } },
  { t: 0, dir: "out", verb: "o", params: {}, body: { id: "s1", mode: "inline", title: "Background job" } },
];
const elapsed = { id: "main.peek.time", k: "elapsed", p: { key: "time", age: 61000 } };

function detail(props: Record<string, unknown>, extra: unknown[] = []) {
  const root = { id: "main", k: "col", c: [{ id: "main.peek", k: "background-detail", p: { key: "peek", ...props }, c: [elapsed, ...extra] }] };
  const frame = { t: 0, dir: "out", verb: "f", params: {}, body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, root]] } };
  return fixture([...hello, frame].map(record => JSON.stringify(record)).join("\n"));
}

const running = { label: "@pebble · audit", status: "running", command: "cargo nextest run --workspace", path: "/tmp/jobs/audit.output", log: "one\ntwo" };

test("a running job heads with its member, id, time, Stop and Back, then its command and log", () => {
  const { node, sent } = detail(running);
  const root = node("main.peek");
  const head = root.querySelector(".cb-background-head")!;
  expect(root.dataset.status).toBe("running");
  expect(head.querySelector(".cb-background-label")?.textContent).toBe("@pebble · audit");
  expect(head.querySelector<HTMLElement>(".cb-background-label")?.title).toBe("/tmp/jobs/audit.output");
  expect(head.querySelector('[data-id="main.peek.time"]')).not.toBeNull();
  expect(head.querySelector(".cb-background-outcome")).toBeNull();
  expect([...head.querySelectorAll("button")].map(button => button.getAttribute("aria-label"))).toEqual(["Stop job", "Back to jobs"]);
  expect([...head.querySelectorAll("[role=tooltip]")].map(tip => tip.textContent)).toEqual(["Stop job", "Back to jobs"]);
  const command = root.querySelector<HTMLElement>(".cb-background-command")!;
  expect([command.textContent, command.title]).toEqual([running.command, running.command]);
  expect(root.querySelector(".cb-background-log")?.textContent).toBe("one\ntwo");
  for (const label of ["Stop job", "Back to jobs"]) fireEvent.click(head.querySelector(`[aria-label="${label}"]`)!);
  expect(sent.slice(-2)).toEqual([
    { verb: "e", body: { ev: "action", id: "main.peek", sf: "s1", act: "background.stop" } },
    { verb: "e", body: { ev: "action", id: "main.peek", sf: "s1", act: "background.back" } },
  ]);
});

test("a finished job has no Stop and names a failure by its exit code, else as failed", () => {
  const head = (props: Record<string, unknown>) => detail({ ...running, ...props }).node("main.peek").querySelector(".cb-background-head")!;
  const outcome = (props: Record<string, unknown>) => head(props).querySelector(".cb-background-outcome")?.textContent;
  expect(outcome({ status: "failed", exitCode: 101 })).toBe("exit 101");
  expect(outcome({ status: "failed" })).toBe("failed");
  expect(outcome({ status: "done" })).toBeUndefined();
  expect([...head({ status: "done" }).querySelectorAll("button")].map(button => button.getAttribute("aria-label"))).toEqual(["Back to jobs"]);
});

test("a member's own run has no Stop and no job in its names, and its text is no output", () => {
  const note = "3/9\nCollab shows only the progress of this run.";
  const { node } = detail({ label: "@pebble · run", status: "running", command: "cargo nextest run", run: true, log: note });
  const root = node("main.peek");
  expect([...root.querySelectorAll("button")].map(button => button.getAttribute("aria-label"))).toEqual(["Back to the list"]);
  expect(root.querySelector(".cb-background-body")?.getAttribute("aria-label")).toBe("Run progress");
  expect(root.querySelector(".cb-background-note")?.textContent).toBe(note);
  expect(root.querySelector(".cb-background-log")).toBeNull();
});

test("a CI job shows its run in place of the log, and an empty log says so", () => {
  const ci = { id: "main.peek.ci", k: "col", p: { key: "ci" }, c: [{ id: "main.peek.ci.build", k: "text", p: { key: "build", text: "Build" } }] };
  const { node } = detail({ ...running, log: undefined }, [ci]);
  expect(node("main.peek").querySelector(".cb-background-log")).toBeNull();
  expect(node("main.peek.ci").textContent).toBe("Build");
  expect(detail({ ...running, log: "" }).node("main.peek").querySelector(".cb-background-log")?.textContent).toBe("no output yet");
});
