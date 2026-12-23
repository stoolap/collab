import { readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import registry from "../../registry.json";
import { Surfaces } from "../engine/surfaces";
import { parseRecording } from "../link/recording";
import { rendererFamilies, roleFamilies, type Renderers } from "../tsp";
import type { Roles } from "../tsp/common";
import { partProps } from "../tsp/parts";
import { webReplayRoles, webRole, webRoleSelectors } from "../tsp/role-names";

const root = new URL("../../fixtures/", import.meta.url);
const dir = new URL("kinds/", root);
const fixtures = readdirSync(dir).filter(name => name.endsWith(".jsonl")).map(name => name.slice(0, -".jsonl".length));
const commonProps = ["grow", "shrink", "basis", "min", "max", "hidden", "tone", "role", "title", "aria", "key", "mark", "href", "class", "actions", ...partProps] as const;

// A fixture of a documented role drawn over a kind: the tray is a `col`.
const roleFixtures: Readonly<Record<string, string>> = { tray: "collab.view.tray", tape: "collab.view.tape", "tray-keyboard": "collab.view.tray", poll: "collab.view.poll", "member-sheet": "collab.view.member-details", tasks: "collab.view.tasks" };
// `side` records a non-modal sheet. `work-fold` is the web's synthetic folding scene.
const kindFixtures: Readonly<Record<string, string>> = { side: "overlay", "work-fold": "tool" };
// Every kind collab sends.
const collabKinds = Object.keys(registry.kinds).sort();

test("every kind collab sends has its own fixture", () => {
  expect(collabKinds.filter(kind => !fixtures.includes(kind))).toEqual([]);
});

const otherFiles = new Set(["README.md", "role-inventory.md", "kinds/README.md", "kinds/play.mjs",
  "kinds/shoot.sh", "kinds/events/record.sh", "corpus-exceptions.json", "corpus-gestures.json",
  "dock.jsonl", "keys.jsonl", "live-proof.json", "paper-kite.jsonl", "recorded-changes.jsonl", "turn-receipt.jsonl", "unknown-prop.jsonl"]);
const kindFiles = new Set([...collabKinds, ...Object.keys(roleFixtures), ...Object.keys(kindFixtures)].map(name => `${name}.jsonl`));
function unusedFixtures(files: string[]) {
  const names = new Set(files);
  return files.filter(path => {
    if (otherFiles.has(path)) return false;
    if (path.startsWith("kinds/") && kindFiles.has(path.slice(6))) return false;
    const event = /^kinds\/events\/(.+)\.(gestures|events)$/.exec(path);
    if (!event) return true;
    const [, name, ext] = event;
    return !kindFiles.has(`${name}.jsonl`) || !names.has(`kinds/${name}.jsonl`) ||
      !names.has(`kinds/events/${name}.${ext === "events" ? "gestures" : "events"}`);
  }).sort();
}

test("every recording has a consumer, and every event file has its scene and gestures", () => {
  const files = readdirSync(root, { recursive: true, withFileTypes: true }).filter(entry => !entry.isDirectory())
    .map(entry => relative(fileURLToPath(root), join(entry.parentPath, entry.name)).split(sep).join("/"));
  expect(unusedFixtures(files)).toEqual([]);
});

test("the fixture inventory names orphan scenes and unpaired gesture or event files", () => {
  expect(unusedFixtures(["kinds/forgotten.jsonl", "leftover.json", "kinds/button.jsonl",
    "kinds/events/button.gestures", "kinds/item.jsonl", "kinds/events/item.events",
    "kinds/tray.jsonl", "kinds/events/tray.gestures", "kinds/events/tray.events",
    "kinds/events/editor.gestures", "kinds/events/editor.events"])).toEqual([
    "kinds/events/button.gestures", "kinds/events/editor.events", "kinds/events/editor.gestures",
    "kinds/events/item.events", "kinds/forgotten.jsonl", "leftover.json",
  ]);
});

// Each role of the role tables, with the kinds the recordings carry it on.
const roleTables: Roles = Object.assign({}, ...Object.values(roleFamilies));
const roleKinds = new Map<string, Set<string>>();
function carried(node: Node) {
  const role = node.p?.role;
  if (typeof role === "string" && Object.hasOwn(roleTables, role)) roleKinds.set(role, (roleKinds.get(role) ?? new Set()).add(node.k));
  for (const child of node.c ?? []) carried(child);
}
for (const entry of readdirSync(root, { recursive: true, withFileTypes: true })) {
  // keys.jsonl holds key strokes, not a recording.
  if (!entry.name.endsWith(".jsonl") || entry.name === "keys.jsonl") continue;
  for (const message of parseRecording(readFileSync(join(entry.parentPath, entry.name), "utf8"))) {
    if (message.verb !== "f") continue;
    webReplayRoles(message);
    for (const op of (message.body as { ops: unknown[][] }).ops) if (op[0] === "add") carried(op[4] as Node);
  }
}

// The props the library takes for `kind`: its own, the common ones and those of each role the recordings carry on it.
function missing(sent: Readonly<Record<string, readonly string[]>>) {
  const renderers: Renderers = Object.assign({}, ...Object.values(rendererFamilies));
  const byRole = (kind: string, prop: string) =>
    Object.entries(roleTables).some(([role, table]) => table.props.includes(prop) && !!roleKinds.get(role)?.has(kind));
  return Object.entries(sent).flatMap(([kind, props]) => !Object.hasOwn(renderers, kind) ? [`kind ${kind}`]
    : props.filter(prop => !(commonProps as readonly string[]).includes(prop) && !renderers[kind].props.includes(prop) && !byRole(kind, prop))
      .map(prop => `prop ${kind}.${prop}`));
}

test("the library takes every kind and prop collab sends", () => {
  expect(missing(registry.kinds)).toEqual([]);
  // `quiet` is the tray's, on a `col`: it does not pass on a button.
  expect(missing({ button: ["text", "newProp", "quiet"], col: ["quiet"], "new-kind": [] }))
    .toEqual(["prop button.newProp", "prop button.quiet", "kind new-kind"]);
});

// A role names its node for a role view, a style or code that reads it, or a row of role-inventory.md:
// a row's prefix, or a prefix with a role that ends in one of the row's named suffixes.
const inventory = readFileSync(new URL("role-inventory.md", root), "utf8").split("\n").filter(line => line.startsWith("| `"))
  .map(line => line.split(" | ").map((cell, index) => [...cell.matchAll(/`([^`]+)`/g)]
    .map(match => index === 0 ? webRole(`${match[1]}.`).slice(0, -1) : match[1])));
const readers = [...readdirSync(new URL("../", import.meta.url), { recursive: true, withFileTypes: true })
  .filter(entry => entry.isFile() && !entry.parentPath.includes(`${sep}tests`) && /\.(tsx?|css)$/.test(entry.name))
  .map(entry => join(entry.parentPath, entry.name)), join(process.env.COLLAB_WEB_RUST_SRC ?? "../src", "app/collab.css")]
  .map(path => webRoleSelectors(readFileSync(path, "utf8"))).join("\n");
function unexplained(roles: readonly string[]) {
  return roles.filter(role => !Object.hasOwn(roleTables, role) && !readers.includes(`"${role}"`) && !readers.includes(`'${role}'`)
    && !inventory.some(([prefixes, suffixes = []]) => prefixes.some(prefix => role === prefix
      || role.startsWith(`${prefix}.`) && suffixes.some(suffix => role.endsWith(`.${suffix}`)))));
}

test("every role collab sends has a role view, a style, code that reads it or an inventory row", () => {
  expect(unexplained(registry.roles)).toEqual([]);
  expect(unexplained(["collab.view.tray", "collab.view.tray.call", "collab.view.tray.nothing", "collab.nothing"])).toEqual(["collab.view.tray.nothing", "collab.nothing"]);
});

test.each(fixtures)("%s.jsonl plays in the web's replay without a surface error and holds its kind", name => {
  const kinds = new Set<string>(), roles = new Set<string>();
  const replay = new Surfaces({
    update: () => {},
    frameError: msg => { throw new Error(msg); },
    close: () => {},
    warn: message => { throw new Error(message); },
  });
  const messages = Array.from(parseRecording(readFileSync(new URL(`${name}.jsonl`, dir), "utf8")), webReplayRoles);
  expect(messages[0]).toMatchObject({ dir: "out", verb: "q", body: { q: "hello", app: "kinds" } });
  if (name === "image") expect(messages.find(message => message.verb === "b")?.params).toEqual({ mime: "image/png" });
  for (const message of messages) {
    // The engine replays frames. The mounted browser stages and decodes blobs.
    replay.accept(message);
    if (message.verb !== "f") continue;
    for (const op of (message.body as { ops: unknown[][] }).ops) {
      if (op[0] === "add") collect(op[4] as Node, kinds, roles);
    }
  }
  expect(replay.surface("s1")).toBeDefined();
  if (Object.hasOwn(roleFixtures, name)) expect(roles).toContain(roleFixtures[name]);
  else expect(kinds).toContain(kindFixtures[name] ?? name);
});

type Node = { k: string; p?: { role?: unknown }; c?: Node[] };
function collect(node: Node, kinds: Set<string>, roles: Set<string>) {
  kinds.add(node.k);
  if (typeof node.p?.role === "string") roles.add(node.p.role);
  for (const child of node.c ?? []) collect(child, kinds, roles);
}
