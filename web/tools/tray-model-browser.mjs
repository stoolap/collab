import assert from "node:assert/strict";
import { join } from "node:path";
import { installKindPage } from "./kind-browser.mjs";
import { trayModelScene } from "./tray-model-scene.mjs";

export async function verifyTrayModels(base, engine, browser, shots) {
  const page = await browser.newPage({ viewport: { width: 1100, height: 760 }, reducedMotion: "no-preference" });
  try {
    await page.goto(`${base}/framework.html`);
    await installKindPage({ evaluate: expression => page.evaluate(expression) });
    await page.evaluate(async records => {
      await window.drawKind(records, false, 400, { reader: true });
      const root = document.querySelector(".tsp-surface").shadowRoot;
      window.trayModelTest = { seek(fraction, offset = 0) {
        for (const slide of root.querySelectorAll(".sf-tray-model-slide")) {
          const [animation] = slide.getAnimations();
          if (!animation) continue;
          animation.pause();
          animation.currentTime = animation.effect.getTiming().duration * fraction + offset;
        }
      }, read() {
        const names = [...root.querySelectorAll(".sf-tray-model-slide")];
        const [long, , short] = names;
        if (!short) return {};
        const box = long.parentElement;
        const left = box.getBoundingClientRect().left;
        const label = long.getBoundingClientRect();
        return {
          count: names.length, shift: label.left - left, distance: label.width - box.getBoundingClientRect().width,
          longMoves: long.getAnimations().length, shortMoves: short.getAnimations().length,
          shortFits: short.getBoundingClientRect().width <= short.parentElement.clientWidth,
          neighbors: [...box.parentElement.children].filter(el => el !== box).map(el => {
            const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height];
          }),
          ellipsis: getComputedStyle(long.firstElementChild).textOverflow,
          paused: getComputedStyle(long).animationPlayState === "paused",
        };
      } };
    }, await trayModelScene());
    const read = () => page.evaluate(() => window.trayModelTest.read());
    await page.waitForFunction(() => window.trayModelTest.read().longMoves === 1);
    const first = await read();
    assert.equal(first.count, 6);
    assert.ok(first.distance > 4, `${engine}: the long name must overflow`);
    assert.ok(first.shortFits && first.shortMoves === 0, `${engine}: the short name must fit and stay still`);
    await page.waitForFunction(() => {
      const { shift, distance } = window.trayModelTest.read();
      return shift < -2 && shift > 2 - distance;
    });
    await page.waitForFunction(() => {
      const { shift, distance } = window.trayModelTest.read();
      return distance > 4 && Math.abs(shift + distance) < 1;
    });
    assert.deepEqual((await read()).neighbors, first.neighbors, `${engine}: motion does not move the task number or meter`);
    await page.evaluate(() => {
      Object.defineProperty(document, "hidden", { value: true, configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
    });
    assert.ok((await read()).paused, `${engine}: a hidden tab pauses the slide`);
    await page.evaluate(() => {
      delete document.hidden;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    assert.equal((await read()).paused, false);
    const seek = (fraction, offset) => page.evaluate(([f, ms]) => window.trayModelTest.seek(f, ms), [fraction, offset]);
    await seek(0, 750);
    assert.ok(Math.abs((await read()).shift) < 1, `${engine}: hold the start for at least 750 ms on load`);
    if (shots) await page.screenshot({ path: join(shots, `${engine}-tray-model-start.png`) });
    for (const ms of [-750, 750]) {
      await seek(1, ms);
      const { shift, distance } = await read();
      assert.ok(Math.abs(shift + distance) < 1, `${engine}: hold the end for at least 1.5 s`);
    }
    if (shots) await page.screenshot({ path: join(shots, `${engine}-tray-model-end.png`) });
    await seek(1.5);
    const returning = await read();
    assert.ok(Math.abs(returning.shift + returning.distance / 2) < 1, `${engine}: slide back after the hold`);
    for (const ms of [-750, 750]) {
      await seek(2, ms);
      assert.ok(Math.abs((await read()).shift) < 1, `${engine}: hold the start for at least 1.5 s before repeating`);
    }
    await page.emulateMedia({ reducedMotion: "reduce" });
    const reduced = await read();
    assert.ok(reduced.longMoves === 0 && reduced.shortMoves === 0 && reduced.shift === 0 && reduced.ellipsis === "ellipsis",
      `${engine}: reduced motion keeps the ellipsis without animation, ${JSON.stringify(reduced)}`);
    console.log(`${engine}: long tray model names reach the end; short names, hidden tabs and reduced motion stay still`);
  } finally {
    await page.close();
  }
}
