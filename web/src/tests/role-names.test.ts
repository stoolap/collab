import { expect, test } from "vitest";
import { webReplayRoles, webRole, webRoleSelectors } from "../tsp/role-names";
import prefixes from "../tsp/role-prefixes.txt?raw";

const [legacy] = prefixes.split(/\r?\n/);

test("the Web maps Tern roles without changing existing Collab roles", () => {
  expect(webRole(`${legacy}welcome`)).toBe("collab.view.welcome");
  expect(webRole("collab.welcome")).toBe("collab.welcome");
});

test("role selectors map exact, prefix and substring values, not other attributes", () => {
  const input = `[data-role="${legacy}tray"], [data-role^='${legacy}tray.'], [data-role*=${legacy}tray], [title='[data-role="${legacy}tray"]']`;
  expect(webRoleSelectors(input)).toBe(
    `[data-role="collab.view.tray"], [data-role^='collab.view.tray.'], [data-role*=collab.view.tray], [title='[data-role="${legacy}tray"]']`,
  );
});

test("replay maps only the surface and node roles, not text or action data", () => {
  const role = `${legacy}tray`;
  const open = { dir: "out" as const, verb: "o", body: { role, title: role } };
  const child = { p: { role, act: role, text: role } };
  const node = { p: { role: "collab.welcome" }, c: [child] };
  const props = { role, text: role };
  const frame = { dir: "out" as const, verb: "f", body: { ops: [["add", "id", "root", null, node], ["set", "id", props], ["text", "id", "replace", role]] } };
  webReplayRoles(open);
  webReplayRoles(frame);
  expect(open.body).toEqual({ role: "collab.view.tray", title: role });
  expect(node.p.role).toBe("collab.welcome");
  expect(child.p).toEqual({ role: "collab.view.tray", act: role, text: role });
  expect(props).toEqual({ role: "collab.view.tray", text: role });
  expect(frame.body.ops[2][3]).toBe(role);
});
