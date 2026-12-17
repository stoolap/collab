import { expect, test } from "vitest";
import { asPosition } from "../tsp/input/position";

test("keeps only the surface, anchor, offset and focus from a saved position", () => {
  expect(asPosition({ surface: "s1", focus: "dock.reply", draft: "private", anchor: { node: "main.row", offset: -27.5, text: "private" } }))
    .toEqual({ surface: "s1", focus: "dock.reply", anchor: { node: "main.row", offset: -27.5 } });
});

test("ignores malformed positions and unusable anchors", () => {
  expect(asPosition(["s1"])).toBeUndefined();
  expect(asPosition({ surface: "s1", focus: [], anchor: { node: "main.row", offset: Infinity } })).toEqual({ surface: "s1" });
});
