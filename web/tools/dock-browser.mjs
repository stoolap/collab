import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { installKindPage, ternRole } from "./kind-browser.mjs";

export async function verifyDockMotion(base, shots, engine, browser) {
  const page = await browser.newPage({ viewport: { width: 1470, height: 850 }, colorScheme: "light", deviceScaleFactor: 2 });
  await page.goto(`${base}/framework.html`);
  await installKindPage({ evaluate: expression => page.evaluate(expression) });

  const records = (await readFile(new URL("../fixtures/dock.jsonl", import.meta.url), "utf8"))
    .trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
  const ops = records.find(record => record.verb === "f").body.ops;
  const dock = ops.find(op => op[4]?.id === "dock")[4];
  dock.c = dock.c.filter(node => node.id !== "dock.checks");
  const activity = dock.c.find(node => node.id === "dock.activity");
  activity.c = activity.c.filter(node => node.p.role === ternRole("hud.todo"));
  const tray = dock.c.find(node => node.id === "dock.tray");
  tray.p.quiet = true;
  tray.c = tray.c.filter(node => node.p.role === ternRole("tray.card")).slice(0, 4);
  tray.c.forEach(node => { node.p.status = "done"; });
  const main = ops.find(op => op[4]?.id === "main")[4];
  main.c = Array.from({ length: 100 }, (_, i) => ({ id: `line.${i}`, k: "text", p: { text: `Conversation message ${i + 1}` } }));

  await page.evaluate(async records => {
    document.body.style.zoom = "1.1";
    document.querySelector("main").style.height = "calc(100vh / 1.1)";
    await window.drawKind(records, false, 400, { reader: true });
    const root = document.querySelector(".tsp-surface").shadowRoot;
    const view = root.querySelector(".cb-main-viewport");
    const dock = root.querySelector(".cb-dock"), tray = dock.querySelector(".cb-tray");
    const composer = dock.querySelector('[data-composer-part="composer"]');
    const content = view.querySelector(".cb-main-content"), last = content.querySelector('[data-id="line.99"]');
    const box = el => { const { x, width, height } = el.getBoundingClientRect(); return { x, width, height }; };
    const sample = time => {
      const style = getComputedStyle(dock);
      const cards = [...tray.querySelectorAll(".cb-tray-card")].map(box);
      return { time, mode: style.display, columns: style.gridTemplateColumns, dock: box(dock),
        view: box(view), composer: box(composer), cards, folded: tray.matches(".tier-dots"), top: view.scrollTop,
        lastAboveDock: dock.getBoundingClientRect().top - last.getBoundingClientRect().bottom,
        padding: getComputedStyle(content).paddingBlockEnd, scrollPadding: getComputedStyle(view).scrollPaddingBlockEnd,
        floats: getComputedStyle(root.querySelector(".cb-main-floats")).insetBlockEnd,
        following: view.hasAttribute("data-following"), gap: view.scrollHeight - view.clientHeight - view.scrollTop };
    };
    let frame, trace;
    function tick(time) { trace.push(sample(time)); frame = requestAnimationFrame(tick); }
    window.readAboveDock = () => { view.scrollTop -= 700; view.dispatchEvent(new Event("scroll")); };
    window.dockSample = sample;
    window.startDockTrace = () => { trace = [sample(performance.now())]; frame = requestAnimationFrame(tick); };
    window.lastDockFrame = () => trace.at(-1);
    window.stopDockTrace =() => { cancelAnimationFrame(frame); return trace; };
  }, records);

  if (shots) await mkdir(shots, { recursive: true });
  const shot = name => shots && page.screenshot({ path: join(shots, `dock-${engine}-${name}.png`) });
  const pip = page.locator(".cb-tray-pip").first();
  const editor = page.locator('[data-id="dock.line.ed"]');
  await pip.waitFor();
  // On a busy computer the frames can be 250 ms apart: trace the changed dock, then 250 ms of its motion.
  const settled = async folded => {
    await page.waitForFunction(folded => window.lastDockFrame().folded === folded, folded, { timeout: 5000, polling: 50 });
    await page.waitForTimeout(250);
  };
  for (const following of [true, false]) {
    if (following) await shot("folded");
    else await page.evaluate(() => window.readAboveDock());

    await page.evaluate(() => window.startDockTrace());
    await pip.click({ force: true });
    if (following) await shot("opening");
    await settled(false);
    const opened = await page.evaluate(() => window.dockSample());
    if (following) await shot("open");
    await editor.click({ force: true });
    await settled(true);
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
        // The open dock has one pixel at each side for the rows' outlines.
        !equal(dock.width, frame.folded ? before.composer.width : frame.view.width + 2) ||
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

  const failures = [];
  for (const dark of [false, true]) {
    for (const zoom of [1, 1.1]) {
      await page.evaluate(async ({ records, dark, zoom }) => {
        document.body.style.zoom = zoom;
        document.querySelector("main").style.height = `calc(100vh / ${zoom})`;
        await window.drawKind(records, dark, 400, { reader: true });
      }, { records, dark, zoom });
      await pip.waitFor();
      for (const folded of [true, false]) {
        if (!folded) {
          await pip.click({ force: true });
          await page.locator(".cb-tray-card").first().waitFor();
        }
        const mode = `${dark ? "dark" : "light"}, ${Math.round(zoom * 100)}%, ${folded ? "folded" : "open"}`;
        const corner = shots && zoom === 1.1 && folded && join(shots, `dock-${engine}-${dark ? "dark" : "light"}-corner.png`);
        const edges = await composerEdges(page, corner);
        if (edges.some(edge => edge.borderError > 3 || edge.fillError > 3 || edge.contrast < 8)) failures.push({ mode, edges });
        if (!dark && zoom === 1.1) await verifyTaskList(page, engine, shot, folded);
      }
    }
  }
  assert.deepEqual(failures, [], `${engine}: each straight composer edge paints a distinct border, then its fill`);
}

async function verifyTaskList(page, engine, shot, folded) {
  const button = page.locator(".cb-ck-pill");
  const popup = page.locator(".cb-ck-pop");
  await button.click();
  await popup.waitFor();
  const state = await popup.evaluate(card => {
    const surface = card.closest(".cb-surface"), dock = surface.querySelector(".cb-dock");
    const box = card.getBoundingClientRect();
    const hit = card.getRootNode().elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
    return { outsideClip: card.parentElement === surface && getComputedStyle(dock).overflow === "clip",
      above: box.bottom < dock.querySelector(".cb-ck-pill").getBoundingClientRect().top,
      hit: card.contains(hit) };
  });
  assert.deepEqual(state, { outsideClip: true, above: true, hit: true }, `${engine}: the task list opens above its button, outside the dock clip`);
  await shot(`tasks-${folded ? "folded" : "open"}`);
  await button.click();
  await popup.waitFor({ state: "detached" });
}

async function composerEdges(page, corner) {
  const composer = page.locator('[data-composer-part="composer"]');
  const box = await composer.boundingBox();
  const colors = await composer.evaluate(el => {
    const style = getComputedStyle(el);
    return { border: style.borderTopColor, fill: style.backgroundColor };
  });
  const clip = { x: Math.floor(box.x) - 5, y: Math.floor(box.y) - 5,
    width: Math.ceil(box.width) + 11, height: Math.ceil(box.height) + 11 };
  const png = await page.screenshot({ clip });
  if (corner) await page.screenshot({ path: corner, clip: { ...clip, width: 90, height: 75 } });
  return page.evaluate(async ({ png, clip, box, colors }) => {
    const bytes = Uint8Array.from(atob(png), c => c.charCodeAt(0));
    const image = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const canvas = document.createElement("canvas");
    canvas.width = image.width; canvas.height = image.height;
    const ctx = canvas.getContext("2d");
    ctx.drawImage(image, 0, 0);
    const left = box.x - clip.x, top = box.y - clip.y;
    const right = left + box.width, bottom = top + box.height;
    const x = (left + right) / 2, y = (top + bottom) / 2;
    const scale = window.devicePixelRatio;
    const rgb = (a, b) => ctx.getImageData(a, b, 1, 1).data.slice(0, 3);
    const px = (a, b) => rgb(Math.floor(a * scale), Math.floor(b * scale));
    const resolveColor = color => {
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      return rgb(0, 0);
    };
    const border = resolveColor(colors.border), fill = resolveColor(colors.fill);
    const distance = (a, b) => Math.max(...a.map((channel, i) => Math.abs(channel - b[i])));
    const sides = [d => px(x, top + d), d => px(left + d, y), d => px(right - d, y), d => px(x, bottom - d)];
    // Allow for fractional boxes. The border is darker than the fill in light mode and lighter in dark mode.
    return sides.map(read => {
      const inside = read(4);
      const edge = [.2, .55, .9, 1.15].map(read).reduce((best, pixel) =>
        distance(border, pixel) < distance(border, best) ? pixel : best);
      // At 110% zoom, WebKit can still sample the dark inset shadow at 2 px.
      return { borderError: distance(border, edge), fillError: Math.max(distance(fill, read(3)), distance(fill, inside)),
        contrast: distance(inside, edge) };
    });
  }, { png: png.toString("base64"), clip, box, colors });
}
