// @vitest-environment jsdom
import { readdirSync, readFileSync } from "node:fs";
import { act } from "@testing-library/react";
import { expect, test } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";

const kinds = readdirSync("fixtures/kinds").filter(name => name.endsWith(".jsonl"));
const focusable = "button, input, textarea, select, a[href], [tabindex], [contenteditable]";

// A screen reader cannot follow the focus into a part hidden from it (WAI-ARIA aria-hidden): Chromium then refuses the attribute.
test.each(kinds)("%s: no element that takes the focus is hidden from a screen reader", name => {
  const host = document.createElement("main");
  document.body.append(host);
  const tsp = mountTsp(host, { send: () => undefined });
  act(() => { for (const message of parseRecording(readFileSync(`fixtures/kinds/${name}`, "utf8"))) if (message.dir === "out") tsp.accept(webReplayRoles(message)); });
  const shadow = host.firstElementChild!.shadowRoot!;
  const hidden = [...shadow.querySelectorAll<HTMLElement>(focusable)].filter(el => el.closest('[aria-hidden="true"]')).map(el => el.outerHTML.slice(0, 120));
  expect(hidden).toEqual([]);
  expect(shadow.querySelector(".cb-ime")).not.toBeNull();
  act(() => tsp.dispose());
  host.remove();
});
