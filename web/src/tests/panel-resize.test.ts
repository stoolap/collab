import { afterEach, expect, test, vi } from "vitest";
import { panelWidths } from "../tsp/kinds/panel-resize";

afterEach(() => vi.unstubAllGlobals());

test("panel width preferences survive reopen and reset independently", () => {
  const storage = new Map([["panels", '{"inbox":620,"board":360,"wrong":"500","small":210}']]);
  vi.stubGlobal("localStorage", { getItem: (key: string) => storage.get(key), setItem: storage.set.bind(storage) });
  const widths = panelWidths("panels");
  expect(widths.get("inbox")).toBe(620);
  expect(widths.get("wrong")).toBeUndefined();
  expect(widths.get("small")).toBeUndefined();
  widths.save("inbox", 480);
  expect(panelWidths("panels").get("inbox")).toBe(480);
  widths.save("inbox");
  const reopened = panelWidths("panels");
  expect(reopened.get("inbox")).toBeUndefined();
  expect(reopened.get("board")).toBe(360);
});

test("corrupt or blocked storage does not prevent panel resizing", () => {
  vi.stubGlobal("localStorage", { getItem: () => "{", setItem() { throw new Error("Storage blocked"); } });
  const widths = panelWidths("panels");
  expect(widths.get("inbox")).toBeUndefined();
  widths.save("inbox", 480);
  expect(widths.get("inbox")).toBe(480);
});
