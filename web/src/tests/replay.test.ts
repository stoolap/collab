import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import registry from "../../registry.json";
import { Surface } from "../engine";
import { Replay, type Notices } from "../engine/replay";
import { parseRecording } from "../link";

const add = (id: string, parent: string, k = "text", p = {}) => ["add", id, parent, null, { id, k, p }];
const open = { dir: "out", verb: "o", body: { id: "s1" } } as const;
const frame = (s: number, ops: unknown[]) => ({ dir: "out", verb: "f", body: { sf: "s1", s, ops } }) as const;

test("applies tree order, deletion, props and Unicode text atomically", () => {
  const surface = new Surface("s1", registry);
  expect(surface.apply(1, [add("main", "s1", "col"), add("a", "main", "code", { text: "a😀ğ", lang: "txt" }), add("b", "main")]).error).toBeUndefined();
  expect(surface.apply(2, [["move", "b", "main", "a"], ["set", "a", { lang: null }], ["splice", "a", 1, 2, "🧪"]]).error).toBeUndefined();
  expect(surface.node("main")?.children).toEqual(["b", "a"]);
  expect(surface.apply(3, [["text", "a", "append", "ç"]]).changes).toEqual([{ type: "text", id: "a", mode: "append", text: "ç" }]);
  expect(surface.node("a")?.props).toEqual({ text: "a🧪ğç" });
  expect(surface.apply(4, [["del", "main"], add("replacement", "s1")]).error).toBeUndefined();
  expect(surface.roots).toEqual(["replacement"]);
  expect(surface.node("a")).toBeUndefined();
});

test("only a rejected operation is rolled back; later operations and actions still work", () => {
  const surface = new Surface("s1", registry);
  surface.apply(1, [add("main", "s1", "col"), add("button", "main", "button")]);
  const button = surface.node("button");
  const result = surface.apply(7, [
    ["add", "broken", "main", null, { id: "broken", k: "col", c: [{ id: "reused", k: "text" }, { id: "button", k: "text" }] }],
    ["move", "button", "s1", "missing"],
    ["set", "broken", { text: "not applied" }],
    add("reused", "main", "text", { text: "works" }),
    ["del", "reused"],
    ["focus", "reused"],
    add("tail", "main"),
  ]);
  expect(result.rejected).toEqual([
    { op: 0, msg: "Duplicate or empty ID: button" }, { op: 1, msg: "Invalid sibling" },
    { op: 2, msg: "Unknown ID: broken" }, { op: 5, msg: "Unknown ID: reused" },
  ]);
  expect(result.effects).toEqual([]);
  expect(result.error).toBeUndefined();
  expect(surface.sequence).toBe(7);
  expect(surface.node("main")?.children).toEqual(["button", "tail"]);
  expect(surface.node("button")).toBe(button);
  expect(surface.node("broken")).toBeUndefined();
  expect(surface.mayAct("button")).toBe(true);
  expect(surface.apply(8, false).error).toBe("Expected frame operations");
  expect(surface.sequence).toBe(7);
  expect(surface.apply(2, [["set", "tail", { text: "live" }]]).rejected).toBeUndefined();
  expect(surface.sequence).toBe(2);
  expect(surface.node("tail")?.props.text).toBe("live");
});

test("rejects cycles, excess depth and invalid UTF-16 splice boundaries", () => {
  const surface = new Surface("s", registry);
  const chain = Array.from({ length: 64 }, (_, i) => add(`d${i}`, i ? `d${i - 1}` : "s", "col"));
  const { rejected } = surface.apply(1, [...chain, add("code", "s", "code", { text: "a😀b" }),
    ["move", "d0", "d1", null], add("too-deep", "d63"), ["move", "d0", "code", null],
    ["splice", "code", 2, 1, "SECRET"], ["splice", "code", 1, 1, "SECRET"], ["splice", "code", 4, 1, "SECRET"]]);
  expect(rejected).toEqual([
    { op: 65, msg: "Move would create a cycle" }, { op: 66, msg: "Node depth limit exceeded" },
    { op: 67, msg: "Node depth limit exceeded" }, { op: 68, msg: "Invalid splice" },
    { op: 69, msg: "Invalid splice" }, { op: 70, msg: "Invalid splice" },
  ]);
  expect(surface.roots).toEqual(["d0", "code"]);
  expect(surface.node("code")?.props.text).toBe("a😀b");
});

test("unknown kinds block descendants, unknown props block only their node, and roles only warn", () => {
  const surface = new Surface("s1", registry);
  surface.apply(1, [
    add("odd", "s1", "new-kind"), add("inside", "odd", "button"),
    add("row", "s1", "row", { newProperty: 5, role: "new-role" }), add("ok", "row", "button", { role: "new-role" }),
  ]);
  expect(surface.inspect(surface.node("odd")!).warnings).toEqual(["Unknown kind: new-kind"]);
  expect(surface.inspect(surface.node("row")!).warnings).toEqual(["Unknown property: row.newProperty", "Unknown role: new-role"]);
  expect(surface.inspect(surface.node("ok")!).warnings).toEqual(["Unknown role: new-role"]);
  expect(["odd", "inside", "row", "ok"].map(id => surface.mayAct(id))).toEqual([false, false, false, true]);
});

test("when shown, a hidden replay publishes only the last tree and last focus", () => {
  const updates: Parameters<Notices["update"]>[1][] = [];
  const closed: string[] = [];
  const warnings: string[] = [];
  const errors: Parameters<NonNullable<Notices["frameError"]>>[] = [];
  const replay = new Replay(registry, { update: (_, delta) => updates.push(delta), close: id => closed.push(id),
    warn: message => warnings.push(message), frameError: (...error) => errors.push(error) });
  replay.accept(open);
  replay.accept(frame(1, [add("main", "s1", "col"), add("a", "main"), add("b", "main")]));
  updates.length = 0;
  replay.visibility(true);
  replay.accept(frame(2, [["focus", "a"], ["reveal", "a", "start"]]));
  replay.accept(frame(3, [["focus", "b"], ["scroll", "b", "end"], ["del", "a"], ["focus", "a"], add("c", "main")]));
  expect(errors).toEqual([["Unknown ID: a", "s1", 3, 3]]);
  expect(updates).toEqual([]);
  expect(replay.surface("s1")?.node("a")).toBeUndefined();
  expect(replay.surface("s1")?.node("c")).toBeDefined();
  replay.visibility(false);
  expect(updates).toEqual([{ reset: true, changes: [], effects: [{ type: "focus", id: "b" }] }]);
  replay.accept({ dir: "out", verb: "s", body: {} });
  replay.accept({ dir: "out", verb: "new", body: {} });
  expect(warnings).toEqual(["Unknown recorded message: out/new"]);
  replay.accept({ dir: "out", verb: "x", body: { id: "s1" } });
  expect(replay.surface("s1")).toBeUndefined();
  expect(closed).toEqual(["s1"]);
});

test("a replay retains a row across 200 additions and removes it when the 300-row window advances", () => {
  let publications = 0;
  const replay = new Replay(registry, { update: () => publications++, close() {}, warn: message => { throw new Error(message); } });
  const rows = (start: number, count: number) => Array.from({ length: count }, (_, i) => add(`row${start + i}`, "main", "text", { text: `Row ${start + i}` }));
  replay.accept(open);
  replay.accept(frame(1, [add("main", "s1", "col"), ...rows(0, 80)]));
  const surface = replay.surface("s1")!;
  const kept = surface.node("row20");
  const before = publications;
  replay.visibility(true);
  for (let i = 0; i < 4; i++) replay.accept(frame(i + 2, rows(80 + i * 50, 50)));
  expect(publications).toBe(before);
  replay.visibility(false);
  expect(publications).toBe(before + 1);
  expect(surface.node("row20")).toBe(kept);
  for (let i = 0; i < 6; i++) {
    const start = 280 + 50 * i;
    const first = Math.max(start - 300, 0);
    const end = start + 50 - 300;
    const evicted = Array.from({ length: end - first }, (_, n) => ["del", `row${first + n}`]);
    replay.accept(frame(i + 6, [...evicted, ...rows(start, 50)]));
  }
  expect(surface.node("row20")).toBeUndefined();
  expect(surface.node("main")?.children).toHaveLength(300);
  expect(surface.node("main")?.children[0]).toBe("row280");
});

function play(source: string, update: Notices["update"]) {
  const replay = new Replay(registry, {
    update,
    frameError: msg => { throw new Error(msg); },
    close: () => {},
    warn: message => { throw new Error(message); },
  });
  for (const message of parseRecording(source)) replay.accept(message);
}

test("the checked-in SDK exchange removes the old plan and streams only the appended text", () => {
  let replacementCount = 0;
  let append = "";
  play(readFileSync(new URL("../../fixtures/short.jsonl", import.meta.url), "utf8"), (surface, delta) => {
    if (surface.sequence === 1) expect(surface.node("main.0.plan.approve0")).toBeDefined();
    if (surface.sequence === 2) {
      expect(surface.node("main.0.plan.approve0")).toBeUndefined();
      expect(surface.node("main.2.plan.approve2")).toBeDefined();
      expect(surface.node("main")?.children.filter(id => id === "main.2")).toEqual(["main.2"]);
      replacementCount++;
    }
    for (const change of delta?.changes ?? []) if (change.type === "text" && change.mode === "append") append += change.text;
  });
  expect(replacementCount).toBe(1);
  expect(append).toBe("\nSecond line: ölçüm 🧪");
});

const longFixture = process.env.COLLAB_WEB_LONG_FIXTURE;
test.skipIf(!longFixture)("the SDK long exchange evicts the first row in frame 11 (set COLLAB_WEB_LONG_FIXTURE to run)", () => {
  let lastFrame = 0;
  play(readFileSync(longFixture!, "utf8"), surface => {
    lastFrame = surface.sequence;
    if (lastFrame === 10) expect(surface.node("main.0")).toBeDefined();
    if (lastFrame === 11) expect(surface.node("main.0")).toBeUndefined();
    if (lastFrame === 15) expect(surface.node("main")?.children).toHaveLength(300);
  });
  expect(lastFrame).toBe(15);
});

test("bad recorder envelopes identify the line", () => {
  expect(() => [...parseRecording('\n{"dir":"out"}')]).toThrow("TSP recording line 2");
});

test("sheets retain order, respect the byte limit and arrive together on resume", () => {
  const changes: string[][] = [];
  const errors: string[] = [];
  const styles = (surface: Surface) => changes.push([...replay.sheets(surface)].map(({ name, css }) => `${name}:${css}`));
  const replay = new Replay(registry, {
    update: (surface, delta) => { if (delta?.reset) styles(surface); }, style: styles,
    close: () => {}, warn: msg => { throw new Error(msg); }, styleError: (_, __, msg) => errors.push(msg),
  });
  const sheet = (name: string, css: unknown) => replay.accept({ dir: "out", verb: "s", body: { sf: "s1", name, css } });
  replay.accept(open);
  sheet("app", "a{}");
  sheet("later", "b{}");
  sheet("app", "a{color:red}");
  sheet("later", "ğ".repeat(131072));
  sheet("bad name", ".a{}");
  expect(errors).toEqual(["Surface stylesheet limit exceeded", "Invalid sheet name"]);
  expect(changes.at(-1)).toEqual(["app:a{color:red}", "later:b{}"]);
  replay.visibility(true);
  sheet("app", null);
  sheet("later", "c{}");
  expect(changes).toHaveLength(3);
  replay.visibility(false);
  expect(changes.at(-1)).toEqual(["later:c{}"]);
  replay.accept({ dir: "out", verb: "x", body: { id: "s1" } });
  replay.accept(open);
  expect([...replay.sheets(replay.surface("s1")!)]).toEqual([]);
});
