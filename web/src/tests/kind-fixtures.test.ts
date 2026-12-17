import { readdirSync, readFileSync } from "node:fs";
import { expect, test } from "vitest";
import registry from "../../registry.json";
import { Replay } from "../engine/replay";
import { parseRecording } from "../link";

const dir = new URL("../../fixtures/kinds/", import.meta.url);
const fixtures = readdirSync(dir).filter(name => name.endsWith(".jsonl")).map(name => name.slice(0, -".jsonl".length));

// Every kind collab sends: the registry's drawn and pending kinds, and the
// kinds the registry does not list yet: `el` (src/tui/tsp/spend.rs), `block`
// (cards.rs output_node), `effort` (cards.rs, the member row), `field` and
// `input` (signin.rs, other_endpoints.rs).
const unlisted = ["block", "effort", "el", "field", "input"];
// A fixture of a documented role that Tern draws over a kind: the tray is `omp.tray` on a `col`.
const roleFixtures: Readonly<Record<string, string>> = { tray: "omp.tray", tape: "omp.tape" };
// A second fixture of a kind, for one case Tern's recording checks: `side` is a non-modal side sheet.
const kindFixtures: Readonly<Record<string, string>> = { side: "overlay" };
const collabKinds = [...new Set([...Object.keys(registry.kinds), ...Object.keys(registry.pending.kinds), ...unlisted])].sort();

test("every kind collab sends has its own fixture", () => {
  expect(collabKinds.filter(kind => !fixtures.includes(kind))).toEqual([]);
});

test("every kind, property and role still pending in the registry says why", () => {
  const { reason, kinds, roles } = registry.pending;
  const said = reason.overrides as Record<string, string>;
  for (const [kind, props] of Object.entries(kinds)) {
    for (const prop of props) expect(said[`${kind}.${prop}`] ?? said[kind], `${kind}.${prop}`).toMatch(/\w{4,}.*\./);
  }
  for (const role of roles) expect(said[`role ${role.split(".")[0]}`] ?? said[`role ${role}`], role).toMatch(/\w{4,}.*\./);
});

test.each(fixtures)("%s.jsonl plays in the web's replay without a surface error and holds its kind", name => {
  const kinds = new Set<string>(), roles = new Set<string>();
  const replay = new Replay(registry, {
    update: () => {},
    frameError: msg => { throw new Error(msg); },
    close: () => {},
    warn: message => { throw new Error(message); },
  });
  const messages = [...parseRecording(readFileSync(new URL(`${name}.jsonl`, dir), "utf8"))];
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
