// @vitest-environment jsdom
import userEvent from "@testing-library/user-event";
import { beforeAll, expect, test } from "vitest";
import { Surface, type Node } from "../engine";
import recording from "../../fixtures/recorded-changes.jsonl?raw";
import { recordedChanges } from "../tsp/kinds/changes";
import { foldLayout } from "../tsp/kinds/fold-model";
import { watchRecordedPaths } from "../tsp/kinds/recorded-paths";
import { ViewStore } from "../tsp/store";
import { fixture } from "./tsp-fixture";

// jsdom has no modal dialogs; Chromium checks the real one (tools/changes-browser.mjs).
beforeAll(() => {
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) { this.removeAttribute("open"); };
});

type Raw = { id: string; k: string; p?: Record<string, unknown>; c?: Raw[] };

function tree() {
  const nodes = new Map<string, Node>();
  const add = (raw: Raw, parent: string) => {
    nodes.set(raw.id, { id: raw.id, kind: raw.k, props: raw.p ?? {}, children: (raw.c ?? []).map(child => child.id), parent });
    for (const child of raw.c ?? []) add(child, raw.id);
  };
  const frame = recording.trim().split("\n").map(line => JSON.parse(line)).find(record => record.verb === "f");
  add(frame.body.ops[0][4], "s1");
  const lookup = (id: string) => nodes.get(id);
  return foldLayout(lookup("main")!.children, lookup, true, false).runs.map(run => ({ run, changes: recordedChanges(run.steps, lookup) }));
}

test("a run's recorded changes are the diffs its finished tools made, by file", () => {
  const [first, single, working] = tree();
  expect([first.run.added, first.run.removed]).toEqual([16, 5]);
  expect(first.changes.files.map(file => [file.dir, file.name, file.added, file.removed])).toEqual([
    ["demo", "preview.ts", 4, 0], ["demo", "report.test.ts", 1, 1], ["demo", "report.ts", 6, 2],
  ]);
  // Two edits to one file keep their hunks in the order they were made.
  expect(first.changes.files[2].hunks.map(hunk => hunk.newStart)).toEqual([12, 41, 74]);
  // The failed and the stopped edit, and the count without a diff, are not recorded changes.
  expect([first.changes.added, first.changes.removed]).toEqual([11, 3]);
  expect(single.changes.files.map(file => [file.path, file.added, file.removed])).toEqual([["Cargo.toml", 1, 1]]);
  expect([working.run.working, working.run.added, working.changes.files]).toEqual([true, 3, []]);
});

test("project marks track only recorded, in-root diffs while watched", () => {
  const surface = new Surface("s");
  const store = new ViewStore(surface, {}, () => {}, { features: new Set(), keys: { kitty: false, paste: false }, mac: false, write() {} });
  let sequence = 0;
  const frame = (...ops: unknown[]) => store.update(surface.apply(++sequence, ops));
  const add = (id: string, parent: string, k: string, p = {}) => ["add", id, parent, null, { id, k, p }];
  const hunks = [{ oldStart: 1, newStart: 1, lines: ["+new line"] }];
  frame(add("main", "s", "col"), add("group", "main", "col"), add("tool", "group", "tool", { status: "running" }),
    add("diff", "tool", "diff", { path: "/project/docs/note.md", hunks }), add("text", "main", "text"));
  const seen: string[][] = [];
  const stop = watchRecordedPaths(store, "/project", paths => seen.push([...paths]));
  frame(["set", "tool", { status: "done" }]);
  frame(["text", "text", "append", "new reply"]);
  frame(add("unrelated", "main", "tool"));
  frame(["set", "diff", { path: "/elsewhere/note.md" }]);
  frame(["set", "diff", { path: "docs/note.md:2" }]);
  frame(["set", "diff", { path: "docs/new.md", hunks: null, text: "rename from docs/note.md\nrename to docs/new.md\n" }]);
  frame(["del", "group"]);
  stop();
  frame(["add", "tool", "main", null, { id: "tool", k: "tool", p: { status: "done" }, c: [{ id: "diff", k: "diff", p: { path: "note.md", hunks } }] }]);
  expect(seen).toEqual([[], ["docs/note.md"], [], ["docs/note.md"], ["docs/new.md"], []]);
});

test("the count is its own button: it opens the recorded diffs and leaves the steps folded", async () => {
  const { shadow, node, frame, sent } = fixture(recording);
  expect(shadow.querySelectorAll("button button")).toHaveLength(0);
  const stats = [...shadow.querySelectorAll<HTMLButtonElement>(".cb-work-head .cb-changes-stat")];
  expect(stats.map(stat => stat.textContent)).toEqual(["+16 −5", "+1 −1", "+3"]);
  expect(stats[0].getAttribute("aria-label")).toBe("Recorded changes: 16 added, 5 removed");
  const toggle = shadow.querySelector<HTMLButtonElement>(".cb-work-toggle")!;
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(shadow.querySelector(".cb-changes-tip, dialog")).toBeNull();
  const user = userEvent.setup();
  const before = sent.length;
  await user.click(stats[0]);
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  const dialog = shadow.querySelector<HTMLDialogElement>("dialog.cb-changes")!;
  expect(dialog.open).toBe(true);
  expect(dialog.querySelector("h2")?.textContent).toBe("Recorded changes");
  const files = () => [...dialog.querySelectorAll<HTMLButtonElement>(".cb-changes-file")];
  expect(files().map(file => file.textContent)).toEqual(["preview.ts+4", "report.test.ts+1 −1", "report.ts+6 −2"]);
  expect(dialog.querySelector(".cb-changes-files-head")?.textContent).toBe("Files 3+11 −3");
  expect(dialog.querySelector(".cb-changes-note")?.textContent).toMatch(/^\+5 −2 of the run's lines have no recorded diff/);
  const count = () => dialog.querySelector(".cb-changes-count")?.textContent;
  expect([files()[0].getAttribute("aria-current"), count()]).toEqual(["true", "1/1"]);
  await user.click(files()[2]);
  expect([dialog.querySelector(".cb-changes-path")?.textContent, count()]).toEqual(["demo/report.ts", "1/3"]);
  expect(dialog.querySelectorAll(".cb-diff .cb-dl.add")).toHaveLength(6);
  await user.click(dialog.querySelector<HTMLButtonElement>("[aria-label='Next change']")!);
  expect(count()).toBe("2/3");
  await user.click(dialog.querySelector<HTMLButtonElement>("[aria-label='Two columns']")!);
  expect(dialog.querySelector(".cb-diff.split")).not.toBeNull();
  // The stream goes on under the window: the picked file and its layout stay.
  frame(2, [["set", "main.15", { status: "done", took: 900 }]]);
  expect([dialog.isConnected, dialog.querySelector(".cb-changes-path")?.textContent, count()]).toEqual([true, "demo/report.ts", "2/3"]);
  await user.keyboard("{Escape}");
  expect(shadow.querySelector("dialog")).toBeNull();
  // A pointer opened it: the keys go to the page's keyboard field, not back to the count.
  expect(shadow.activeElement).toBe(shadow.querySelector(".cb-ime"));
  expect(sent).toHaveLength(before);
  // The finished edit is now the working run's recorded change.
  await user.click(shadow.querySelectorAll<HTMLButtonElement>(".cb-changes-stat")[2]);
  expect([...shadow.querySelectorAll(".cb-changes-file")].map(file => file.textContent)).toEqual(["CHANGELOG.md+3"]);
  await user.click(shadow.querySelector<HTMLButtonElement>("[aria-label='Close recorded changes']")!);
  expect(node("main.15")).not.toBeNull();
});

test("a run with no recorded diff says so, and a run that leaves the view closes its window", async () => {
  const { shadow, frame } = fixture(recording);
  const user = userEvent.setup();
  await user.click(shadow.querySelectorAll<HTMLButtonElement>(".cb-changes-stat")[2]);
  const dialog = shadow.querySelector("dialog.cb-changes")!;
  expect(dialog.querySelector(".cb-changes-empty p")?.textContent).toBe("This run has no recorded diffs.");
  expect(dialog.querySelector(".cb-changes-note")?.textContent).toMatch(/^\+3 of the run's lines have no recorded diff/);
  frame(2, [["del", "main.14"], ["del", "main.15"]]);
  expect(shadow.querySelector("dialog")).toBeNull();
  expect(shadow.querySelectorAll(".cb-changes-stat")).toHaveLength(2);
});

test("a folded tool keeps all of its file diffs available to Recorded changes without rendering them", async () => {
  const { shadow, frame } = fixture(recording);
  const diff = (id: string, path: string, lines: string[]) => ({ id, k: "diff", p: { path, hunks: [{ oldStart: 1, newStart: 1, lines }] } });
  frame(2, [["del", "main.11.diff"], ["set", "main.11", { meta: ["+3 −1"] }], ["add", "patch", "main.11", null, { id: "patch", k: "col", c: [
    { id: "a", k: "col", c: [diff("a.diff", "Cargo.toml", ["-old", "+new"])] },
    { id: "b", k: "col", c: [diff("b.diff", "src/lib.rs", ["+one", "+two"])] },
  ] }]]);
  const user = userEvent.setup();
  const count = shadow.querySelector<HTMLButtonElement>('[aria-label="Recorded changes: 3 added, 1 removed"]')!;
  expect(shadow.querySelector('[data-id="a.diff"] .cb-dl, [data-id="b.diff"] .cb-dl')).toBeNull();
  await user.click(count);
  const dialog = shadow.querySelector("dialog.cb-changes")!;
  expect(dialog.querySelector(".cb-changes-files-head")?.textContent).toBe("Files 2+3 −1");
  expect(dialog.querySelector(".cb-changes-note")).toBeNull();
  await user.click([...dialog.querySelectorAll<HTMLButtonElement>(".cb-changes-file")][1]);
  expect(dialog.querySelectorAll(".cb-diff .cb-dl.add")).toHaveLength(2);
});

test("a move keeps one file entry with both paths and counts only its changed lines", async () => {
  const { shadow, frame } = fixture(recording);
  const move = (id: string, path: string, from: string, hunk = "") => ({ id, k: "diff", p: { path, text: `rename from ${from}\nrename to ${path}\n${hunk}` } });
  frame(2, [["del", "main.11.diff"], ["set", "main.11", { meta: ["+1 −1"] }], ["add", "patch", "main.11", null, { id: "patch", k: "col", c: [
    move("a.diff", "after.txt", "before.txt"),
    move("b.diff", "new/edit.txt", "old/edit.txt", "@@ -2,1 +2,1 @@\n-old\n+new\n"),
  ] }]]);
  const user = userEvent.setup();
  await user.click(shadow.querySelectorAll<HTMLButtonElement>(".cb-changes-stat")[1]);
  const dialog = shadow.querySelector("dialog.cb-changes")!;
  const files = [...dialog.querySelectorAll<HTMLButtonElement>(".cb-changes-file")];
  expect(files.map(file => file.textContent)).toEqual(["before.txt → after.txt+0 −0", "old/edit.txt → edit.txt+1 −1"]);
  expect(dialog.querySelector(".cb-changes-files-head")?.textContent).toBe("Files 2+1 −1");
  expect(dialog.querySelector(".cb-changes-diff")?.textContent).toBe("Moved from before.txt. No line changes.");
  expect(dialog.querySelector(".cb-changes-tools")).toBeNull();
  await user.click(files[1]);
  expect(dialog.querySelector(".cb-changes-path")?.textContent).toBe("new/edit.txt");
  expect(dialog.querySelectorAll(".cb-dl.add, .cb-dl.del")).toHaveLength(2);
});

test("a run of completed moves opens Recorded changes even with no changed lines", async () => {
  const { shadow, frame } = fixture(recording);
  const button = () => shadow.querySelector<HTMLButtonElement>('[aria-label="Recorded changes: 0 added, 0 removed"]');
  const move = (from: string, to: string) => `rename from ${from}\nrename to ${to}\n`;
  frame(2, [["del", "main.11.diff"], ["set", "main.11", { meta: [], status: "running" }],
    ["add", "first-move", "main.11", null, { id: "first-move", k: "diff", p: { path: "after.txt", text: move("before.txt", "after.txt") } }],
    ["add", "second-move", "main.11", null, { id: "second-move", k: "diff", p: { path: "new/doc.txt", text: "" } }]]);
  expect(button()).toBeNull();
  frame(3, [["set", "main.11", { status: "error" }]]);
  expect(button()).toBeNull();
  frame(4, [["set", "main.11", { status: "done" }]]);
  expect(button()?.textContent).toBe("+0 −0");
  const user = userEvent.setup();
  await user.click(button()!);
  const dialog = shadow.querySelector("dialog.cb-changes")!;
  expect(dialog.querySelector(".cb-changes-files-head")?.textContent).toBe("Files 1+0 −0");
  // Only a descendant changes; the tool's status and line counts stay the same.
  frame(5, [["set", "second-move", { text: move("old/doc.txt", "new/doc.txt") }]]);
  const files = [...dialog.querySelectorAll<HTMLButtonElement>(".cb-changes-file")];
  expect(files.map(file => [file.title, file.textContent])).toEqual([
    ["before.txt → after.txt", "before.txt → after.txt+0 −0"], ["old/doc.txt → new/doc.txt", "old/doc.txt → doc.txt+0 −0"],
  ]);
  expect(dialog.querySelector(".cb-changes-files-head")?.textContent).toBe("Files 2+0 −0");
  await user.click(files[1]);
  expect(dialog.querySelector(".cb-changes-diff")?.textContent).toBe("Moved from old/doc.txt. No line changes.");
  await user.keyboard("{Escape}");
  frame(6, [["del", "first-move"], ["set", "second-move", { text: "" }]]);
  expect(button()).toBeNull();
  frame(7, [["set", "second-move", { text: move("old/doc.txt", "new/doc.txt") }]]);
  expect(button()?.textContent).toBe("+0 −0");
});
