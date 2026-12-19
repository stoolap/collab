import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

const frames = recording => Array.from(recording.toString().matchAll(/\x1b_tsp;f;([^\x1b]+)\x1b\\/g), match => JSON.parse(match[1]));
const escapeKey = packet => packet === "\x1b" || packet === "\x1b[27u";

// Where the keys go when a surface closes (task 2596): a pointer opener leaves them with the composer,
// a keyboard opener takes them back, and a surface opened from the composer gives them back to it.
export async function verifyFocusReturn(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const closed = await readFile(join(corpus, "paper-kite-member-bar-closed.tsp"));
  const usage = frames(await readFile(join(corpus, "paper-kite-titlebar-usage.tsp"))).flatMap(frame => frame.ops)
    .find(op => op[0] === "add" && op[1] === "layer")[4].c.find(node => node.id === "layer.spend");
  const last = frames(closed).at(-1);
  let socket, seq = last.s, panelOpen = false;
  const actions = [];
  const send = (...ops) => socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: last.sf, s: ++seq, ops })}\x1b\\`));
  await withScene(browser, base, closed, async (page, reader) => {
    await page.route("**/file", route => route.fulfill({ contentType: "text/plain", body: "# Paper Kite\n\nCompare the saved export.\n" }));
    const composer = reader.locator('[data-id="dock.line.ed"]');
    await composer.waitFor();
    const keys = async () => reader.evaluate(el => {
      const root = el.getRootNode(), active = root.activeElement;
      return {
        composer: !!active?.matches("textarea.cb-ime"),
        ring: [...root.querySelectorAll(":focus-visible")].filter(node => !node.matches("textarea")).map(node => node.getAttribute("aria-label") ?? node.className),
      };
    });
    const atComposer = async (what) => assert.deepEqual(await keys(), { composer: true, ring: [] }, `${what}: the composer has the keys and no button shows a ring`);
    const atOpener = async (opener, what) => assert.ok(await opener.evaluate(el => el.getRootNode().activeElement === el && el.matches(":focus-visible")),
      `${what}: the keys go back to the opener`);
    const tabTo = async target => {
      // A key press first: Chromium then draws a script focus as a keyboard one, as after Tab.
      await page.keyboard.press("Shift");
      await target.focus();
      assert.ok(await target.evaluate(el => el.matches(":focus-visible")), `Tab reaches the opener, not ${await reader.evaluate(el => {
        const a = el.getRootNode().activeElement; return a?.outerHTML.slice(0, 200); })} from ${await target.evaluate(el => el.outerHTML.slice(0, 200))}`);
    };
    const fromComposer = async () => {
      await reader.locator('[data-composer-part="composer"] .cb-editor').click();
      await reader.locator("textarea.cb-ime:focus").waitFor({ state: "attached" });
    };
    const settle = () => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));

    const surfaces = [
      // No shortcut opens the tree, and Escape in the composer goes to the program.
      { name: "project files (side panel)", opener: reader.locator('[data-id="dock.line.bar.extras.folder"]'), shown: reader.locator(".cb-file-sheet:not(.cb-sheet-exit)"),
        shortcut: false },
      { name: "Usage (program side panel)", opener: reader.locator('[data-id="dock.line.bar.extras.spend"]'), shown: reader.locator('[data-id="layer.spend"] .cb-ov-card'),
        program: true },
      // Tab to a capsule shows its card.
      { name: "member card (popup)", opener: reader.locator(".cb-member-capsule").first(), shown: reader.locator(".cb-member-detail"), opensOnFocus: true, fromComposer: () => reader.locator(".cb-member-capsule").first().hover() },
      { name: "file viewer (modal)", opener: reader.getByRole("treeitem", { name: "README.md" }), shown: reader.locator("dialog.cb-file-viewer"),
        async before() {
          await reader.locator('[data-id="dock.line.bar.extras.folder"]').click();
          await reader.getByRole("treeitem", { name: "README.md" }).waitFor();
        },
        async after() {
          await page.keyboard.press("Escape");
          if (await reader.locator(".cb-file-sheet:not(.cb-sheet-exit)").count()) await reader.locator('[data-id="dock.line.bar.extras.folder"]').click();
          await reader.locator(".cb-file-sheet:not(.cb-sheet-exit)").waitFor({ state: "hidden" });
        } },
    ];
    for (const surface of surfaces) {
      const { name, opener, shown } = surface;
      const shut = async () => {
        await page.keyboard.press("Escape");
        await shown.waitFor({ state: "hidden" });
        await settle();
      };
      // A pointer opened it.
      await surface.before?.();
      await opener.click();
      await shown.waitFor();
      await shut();
      await page.mouse.move(700, 300);
      await capture(page, shots, `focus-pointer-${name.split(" ")[0].toLowerCase()}`);
      await atComposer(`${name}, pointer then Escape`);
      const acted = actions.length;
      await page.keyboard.press("Enter");
      await settle();
      assert.equal(await shown.count(), 0, `${name}: Enter does not open it again`);
      assert.equal(actions.length, acted, `${name}: Enter sends no action`);
      await surface.after?.();
      // The keyboard opened it.
      await surface.before?.();
      await tabTo(opener);
      if (!surface.opensOnFocus) await page.keyboard.press("Enter");
      await shown.waitFor();
      await shut();
      await atOpener(opener, `${name}, keyboard then Escape`);
      await surface.after?.();
      // A shortcut (or a hover, for the member card) opened it while the composer had the keys: the composer keeps them.
      if (surface.shortcut === false) continue;
      await surface.before?.();
      await fromComposer();
      if (surface.fromComposer) await surface.fromComposer();
      else await opener.evaluate(el => el.click());
      await shown.waitFor();
      await shut();
      await atComposer(`${name}, from the composer then Escape`);
      await surface.after?.();
    }
  }, "light", 1, {
    onConnect(open) { socket = open; },
    onAction(event) {
      actions.push(event);
      if (event.act === "rail.open" || /spend/.test(JSON.stringify(event))) {
        if (!panelOpen) send(["add", usage.id, "layer", null, usage]);
        else send(["del", usage.id]);
        panelOpen = !panelOpen;
      }
    },
    onInput(packet) {
      if (escapeKey(packet) && panelOpen) {
        send(["del", usage.id]);
        panelOpen = false;
      }
    },
  });
}

async function capture(page, shots, name) {
  await page.screenshot({ path: join(shots, `${name}.png`) });
}
