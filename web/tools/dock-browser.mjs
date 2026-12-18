import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { installKindPage } from "./kind-browser.mjs";

// PLAYWRIGHT_MODULE is the absolute path to an external install's playwright/index.mjs.
// Use the same scenario in the other engines with DOCK_BROWSER=chromium or firefox.
export async function verifyDockMotion(base, shots, ownBrowser) {
  const entry = process.env.PLAYWRIGHT_MODULE;
  assert.ok(entry, "Set PLAYWRIGHT_MODULE to an installed Playwright module");
  const engine = process.env.DOCK_BROWSER ?? "webkit";
  const driver = (await import(entry))[engine];
  assert.ok(driver, `Unknown Playwright browser: ${engine}`);
  const browser = await driver.launch(engine === "chromium" ? { executablePath: process.env.CHROMIUM } : {});
  ownBrowser(browser);
  const page = await browser.newPage({ viewport: { width: 1470, height: 850 }, colorScheme: "light" });
  await page.goto(`${base}/framework.html`);
  await installKindPage({ evaluate: expression => page.evaluate(expression) });

  const records = (await readFile(new URL("../fixtures/dock.jsonl", import.meta.url), "utf8"))
    .trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
  const ops = records.find(record => record.verb === "f").body.ops;
  const dock = ops.find(op => op[4]?.id === "dock")[4];
  dock.c = dock.c.filter(node => node.id !== "dock.checks");
  const activity = dock.c.find(node => node.id === "dock.activity");
  activity.c = activity.c.filter(node => node.p.role === "omp.hud.todo");
  const tray = dock.c.find(node => node.id === "dock.tray");
  tray.p.quiet = true;
  tray.c = tray.c.filter(node => node.p.role === "omp.tray.card").slice(0, 4);
  tray.c.forEach(node => { node.p.status = "done"; });
  const main = ops.find(op => op[4]?.id === "main")[4];
  main.c = Array.from({ length: 100 }, (_, i) => ({ id: `line.${i}`, k: "text", p: { text: `Conversation message ${i + 1}` } }));

  await page.evaluate(async records => {
    document.body.style.zoom = "1.1";
    document.querySelector("main").style.height = "calc(100vh / 1.1)";
    await window.drawKind(records, false, 400, { reader: true });
    const root = document.querySelector(".tsp-surface").shadowRoot;
    const view = root.querySelector(".sf-main-viewport");
    const dock = root.querySelector(".sf-dock"), tray = dock.querySelector(".sf-tray");
    const composer = dock.querySelector('[data-composer-part="composer"]');
    const content = view.querySelector(".sf-main-content"), last = content.querySelector('[data-id="line.99"]');
    const box = el => { const { x, width, height } = el.getBoundingClientRect(); return { x, width, height }; };
    const sample = time => {
      const style = getComputedStyle(dock);
      const cards = [...tray.querySelectorAll(".sf-tray-card")].map(box);
      return { time, mode: style.display, columns: style.gridTemplateColumns, dock: box(dock),
        view: box(view), composer: box(composer), cards, folded: tray.matches(".tier-dots"), top: view.scrollTop,
        lastAboveDock: dock.getBoundingClientRect().top - last.getBoundingClientRect().bottom,
        padding: getComputedStyle(content).paddingBlockEnd, scrollPadding: getComputedStyle(view).scrollPaddingBlockEnd,
        floats: getComputedStyle(root.querySelector(".sf-main-floats")).insetBlockEnd,
        following: view.hasAttribute("data-following"), gap: view.scrollHeight - view.clientHeight - view.scrollTop };
    };
    let frame, trace;
    function tick(time) { trace.push(sample(time)); frame = requestAnimationFrame(tick); }
    window.readAboveDock = () => { view.scrollTop -= 700; view.dispatchEvent(new Event("scroll")); };
    window.dockSample = sample;
    window.startDockTrace = () => { trace = [sample(performance.now())]; frame = requestAnimationFrame(tick); };
    window.stopDockTrace = () => { cancelAnimationFrame(frame); return trace; };
  }, records);

  if (shots) await mkdir(shots, { recursive: true });
  const shot = name => shots && page.screenshot({ path: join(shots, `dock-${engine}-${name}.png`) });
  const pip = page.locator(".sf-tray-pip").first();
  const editor = page.locator('[data-id="dock.line.ed"]');
  await pip.waitFor();
  for (const following of [true, false]) {
    if (following) await shot("folded");
    else await page.evaluate(() => window.readAboveDock());

    await page.evaluate(() => window.startDockTrace());
    await pip.click({ force: true });
    if (following) await shot("opening");
    await page.waitForTimeout(250);
    const opened = await page.evaluate(() => window.dockSample());
    if (following) await shot("open");
    await editor.click({ force: true });
    await page.waitForTimeout(250);
    const trace = await page.evaluate(() => window.stopDockTrace());
    if (following) await shot("refolded");

    const ms = trace.slice(2).map((frame, i) => frame.time - trace[i + 1].time).sort((a, b) => a - b);
    assert.ok(ms.length > 0, "sample the dock during the transition");
    console.log(`${engine} ${browser.version()}: ${following ? "at end" : "reading above end"}; ` +
      `${trace.length} dock frames, median ${ms[Math.floor(ms.length / 2)].toFixed(1)} ms, max ${ms.at(-1).toFixed(1)} ms`);

    const before = trace[0];
    assert.ok(before.folded && before.following === following);
    assert.ok(trace.some(frame => !frame.folded && frame.cards.length === 4) && trace.at(-1).folded,
      `${engine}: marks open the tray and the editor folds it; ${JSON.stringify(trace.at(-1))}`);
    const failures = trace.filter(frame => {
      const { composer, dock, cards } = frame;
      const equal = (x, y) => Math.abs(x - y) <= 1;
      return frame.mode !== (frame.folded ? "grid" : "flex") ||
        !equal(dock.width, frame.folded ? before.composer.width : frame.view.width) ||
        !equal(composer.width, before.composer.width) || !equal(composer.height, before.composer.height) ||
        !equal(composer.x, before.composer.x) || composer.x < dock.x - 1 || composer.x + composer.width > dock.x + dock.width + 1 ||
        cards.some((card, i) => card.width < 150 || (i > 0 && card.x < cards[i - 1].x + cards[i - 1].width - 1)) ||
        (following ? !frame.following || frame.gap > 2 : frame.following || !equal(frame.top, before.top));
    });
    assert.deepEqual(failures.slice(0, 2), [], `${engine}: dock geometry and scroll position at every frame`);
    if (following) {
      for (const frame of [before, opened, trace.at(-1)]) {
        const padding = parseFloat(frame.padding);
        assert.ok(frame.lastAboveDock >= -2 && padding > 0 &&
          [frame.scrollPadding, frame.floats].every(value => Math.abs(parseFloat(value) - padding) <= 1),
          `${engine}: the last row and floating controls clear the dock: ${JSON.stringify(frame)}`);
      }
    }
  }
}
