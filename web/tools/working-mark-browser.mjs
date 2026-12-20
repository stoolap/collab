import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

export async function verifyWorkingMark(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const recording = await readFile(join(corpus, "paper-kite-working-mark.tsp"));
  const waitingAt = recording.lastIndexOf("\x1b_tsp;f;");
  assert.ok(waitingAt > recording.indexOf("\x1b_tsp;f;"), "the SDK recorded a working frame and a waiting update");
  const working = recording.subarray(0, waitingAt);
  const waiting = recording.subarray(waitingAt);
  for (const scheme of ["light", "dark"]) for (const scale of [1, 4]) {
    let peer;
    await withScene(browser, base, working, async (page, reader) => {
      const row = reader.locator('[data-role="collab.view.working"]');
      const mark = row.locator('[data-role="collab.view.working.mark"]');
      await mark.waitFor();
      const assertStill = async () => {
        await mark.locator("circle[fill-opacity]").first().waitFor({ state: "detached" });
        assert.deepEqual(await mark.evaluate(async el => {
          let writes = 0;
          const count = new MutationObserver(records => { writes += records.length; });
          count.observe(el, { attributes: true, subtree: true, attributeFilter: ["fill-opacity"] });
          await new Promise(resolve => setTimeout(resolve, 200));
          count.disconnect();
          return { writes, animations: el.getAnimations({ subtree: true }).length,
            fills: Array.from(el.querySelectorAll("circle"), circle => getComputedStyle(circle).fillOpacity) };
        }), { writes: 0, animations: 0, fills: Array(13).fill("1") });
      };
      assert.equal(await mark.getAttribute("data-active"), "", "the SDK says members are working");
      await assertStill(); // withScene starts with reduced motion.
      const source = await page.locator("#connection .connection-logo circle").evaluateAll(dots => dots.slice(0, 13).map(dot => [
        dot.cx.baseVal.value, dot.cy.baseVal.value, dot.r.baseVal.value * 1.3,
      ]));
      const dots = mark.locator("circle");
      const positions = () => dots.evaluateAll(elements => elements.map(dot => [dot.cx.baseVal.value, dot.cy.baseVal.value, dot.r.baseVal.value]));
      const looks = await positions();
      assert.equal(looks.length, 13);
      for (const [i, dot] of looks.entries()) assert.ok(dot.every((n, j) => Math.abs(n - source[i][j]) < .0001));
      const box = await mark.boundingBox();
      assert.deepEqual([box.width, box.height], [18, 18]);
      await page.emulateMedia({ colorScheme: scheme, reducedMotion: "no-preference" });
      await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
      const label = row.locator('[data-role="collab.view.working.label"]');
      assert.deepEqual(await label.evaluate(el => [
        el.getAnimations({ subtree: true }).length,
        getComputedStyle(el.firstElementChild).color === getComputedStyle(el.parentElement).color,
      ]), [0, true], "the status text stays still and uses the working row's ink");
      const fills = [];
      await mark.locator("circle[fill-opacity]").first().waitFor();
      for (let phase = 0; phase < 3; phase++) {
        const frame = await page.waitForFunction(({ selector, fills }) => {
          const el = document.querySelector(".tsp-surface")?.shadowRoot?.querySelector(selector);
          if (!el) return false;
          const fill = Array.from(el.querySelectorAll("circle"), dot => dot.getAttribute("fill-opacity")).join(",");
          return !fills.includes(fill) && fill;
        }, { selector: '[data-role="collab.view.working.mark"]', fills });
        fills.push(await frame.jsonValue());
        assert.deepEqual(await positions(), looks, "a phase changes light, not geometry");
        await row.screenshot({ path: join(shots, `working-mark-${scheme}-${scale}x-${phase}.png`) });
      }
      assert.equal(new Set(fills).size, 3, "the light changes around the mark");
      assert.equal(await mark.evaluate(el => el.getAnimations({ subtree: true }).length), 0);
      await page.emulateMedia({ reducedMotion: "reduce" });
      await assertStill();
      await page.emulateMedia({ reducedMotion: "no-preference" });
      await mark.locator("circle[fill-opacity]").first().waitFor();
      peer.send(waiting);
      await row.getByText("@pebble waits for you").waitFor();
      await assertStill();
      await row.screenshot({ path: join(shots, `working-mark-${scheme}-${scale}x-waiting.png`) });
    }, scheme, scale, { onConnect: socket => { peer = socket; } });
  }
  console.log("Chromium: working mark uses 13 stationary logo dots; waiting and reduced motion keep full light");
}
