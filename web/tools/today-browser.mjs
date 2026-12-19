import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";

const desktop = { width: 1440, height: 900 };
const segment = (root, key) => root.locator(`[data-id="dock.line.bar.extras.${key}"]`);

export async function captureToday(base, browser, corpus, shots, mode) {
  await mkdir(shots, { recursive: true });
  if (mode === "--panels") return capturePanels(base, browser, corpus, shots);
  const withRail = mode === "--rail";
  const recording = await readFile(join(corpus, "paper-kite-live.tsp"));
  await withScene(browser, base, recording, async (page, reader) => {
    const rail = reader.locator(".sf-rail");
    for (const scheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme: scheme });
      await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
      await settle(page);
      const transcript = reader.locator(".sf-main-viewport");
      for (const text of ["Keep the queue comparison separate from deployment.", "I’ll compare the saved report", "The saved report is byte-for-byte unchanged.",
        "I’ll compare the two saved batches"]) {
        await fullyShown(transcript.locator(".sf-message .sf-md").filter({ hasText: text }), text);
      }
      await fullyShown(transcript.locator(".sf-work-head").filter({ hasText: /Work(?:ed|ing)/ }), "work notice group");
      await fullyShown(reader.locator('[data-role="omp.working.label"]').filter({ hasText: /1 working.*waits for you/ }), "member activity");
      await fullyShown(reader.locator('[data-id="dock.tray.pebble"]').filter({ hasText: /@pebble.*thinking/ }), "working member");
      await fullyShown(reader.locator(".sf-dock .ask-card").filter({ hasText: "fixture-check demo/fixtures/queue.json" }), "permission card");
      await fullyShown(reader.locator('[data-id="dock.line.ed"]'), "composer");
      if (withRail) await railWidth(rail, 48);
      for (const chip of ["folder", "unread", "head", "crew"]) {
        await fullyShown(segment(withRail ? rail : reader, chip), `${chip} chip`);
      }
      await capture(page, shots, `paper-kite-today-${scheme}`);
    }
    if (!withRail) return;
    await page.emulateMedia({ colorScheme: "light" });
    await reader.and(page.locator('[data-theme="light"]')).waitFor();
    const brand = rail.locator(".sf-rail-brand");
    const closedTip = brand.getByRole("tooltip");
    await brand.hover();
    await fullyShown(closedTip, "closed logo tooltip");
    assert.match(await closedTip.textContent(), /^collab v\S+ · paper-kite$/);
    assert.equal(await brand.locator(".sf-rail-brand-copy").isVisible(), false);
    await page.mouse.move(380, 12);
    await brand.focus();
    await page.keyboard.press("Tab");
    assert.equal(await closedTip.isVisible(), false);
    await page.keyboard.press("Shift+Tab");
    await fullyShown(closedTip, "keyboard focus shows the closed logo tooltip");
    await capture(page, shots, "paper-kite-rail-brand-tooltip");
    // The opening, stopped at a tenth and at half its time (the easing does most of the move early): the rail grows,
    // the words fade in, and the conversation and the dock slide along.
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await page.mouse.move(380, 12);
    let half;
    for (const [part, name] of [[10, "start"], [2, "middle"]]) {
      half = await railAt(reader, part);
      assert.ok(half.count >= 3 && half.box === 232 && half.rail > 48 && half.rail < 232,
        `the rail's clip, the conversation and the dock must animate open, with no width to lay out: ${JSON.stringify(half)}`);
      await page.screenshot({ path: join(shots, `paper-kite-rail-opening-${name}.png`) });
    }
    // A second press mid-way turns back from where the rail is.
    await rail.getByRole("button", { name: "Collapse toolbar" }).focus();
    await page.keyboard.press("Enter");
    const back = await rail.evaluate(el => el.getAnimations().map(motion => 232 - parseFloat(/inset\(\S+ ([\d.]+)px/.exec(motion.effect.getKeyframes()[0].clipPath)[1])));
    assert.equal(back.length, 1);
    assert.ok(Math.abs(back[0] - half.rail) < 1, `the closing must start at ${half.rail} px, not ${back[0]} px`);
    await railWidth(rail, 48);
    await page.emulateMedia({ reducedMotion: "reduce" });
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    assert.deepEqual(await reader.evaluate(el => Array.from(el.querySelectorAll(".sf-rail, .sf-main-area, .sf-dock"), part => part.getAnimations().length)), [0, 0, 0],
      "reduced motion opens the rail at once");
    await railWidth(rail, 232);
    await page.mouse.move(380, 12);
    const project = brand.locator(".sf-rail-project"), version = brand.locator(".sf-rail-version");
    await fullyShown(project, "short project name");
    assert.equal(await project.textContent(), "paper-kite");
    assert.equal(await version.evaluate(el => getComputedStyle(el).fontSize), "12px");
    await capture(page, shots, "paper-kite-rail-expanded");
    await page.emulateMedia({ colorScheme: "dark" });
    await reader.and(page.locator('[data-theme="dark"]')).waitFor();
    await capture(page, shots, "paper-kite-rail-expanded-dark");
    await page.emulateMedia({ colorScheme: "light" });
    await reader.and(page.locator('[data-theme="light"]')).waitFor();

    await segment(rail, "folder").click();
    const files = reader.locator(".sf-file-sheet[data-beside]");
    await fullyShown(files.locator('.sf-file-row[title="fixtures"]'), "project folder row");
    const railBox = await rail.boundingBox(), fileBox = await files.locator(".sf-file-card").boundingBox();
    assert.ok(fileBox.x >= railBox.x + railBox.width - 1, "file tree must sit beside the rail");
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-files");
    // The open file tree slides with the closing rail.
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await rail.getByRole("button", { name: "Collapse toolbar" }).click();
    assert.ok(await reader.locator(".sf-file-sheet").evaluate(el => el.getAnimations().some(motion => motion.effect.getKeyframes()[0].transform?.startsWith("translateX"))),
      "the file tree must slide with the rail");
    await reader.evaluate(el => el.getAnimations({ subtree: true }).forEach(motion => motion.effect.getComputedTiming().endTime !== Infinity && motion.finish()));
    await railWidth(rail, 48);
    await page.emulateMedia({ reducedMotion: "reduce" });

    await files.locator(".sf-file-card").getByRole("button", { name: "Close project files" }).click();
    await reader.locator(".sf-file-sheet").waitFor({ state: "hidden" });
    await page.setViewportSize({ width: 680, height: 900 });
    await rail.waitFor({ state: "hidden" });
    for (const key of ["folder", "unread", "head", "crew"]) {
      await fullyShown(segment(reader.locator(".sf-dock"), key), `${key} fallback chip`);
    }
    await capture(page, shots, "paper-kite-rail-narrow");
  });
  if (!withRail) return;

  const long = await readFile(join(corpus, "paper-kite-rail-long.tsp"));
  const older = (await readFile(join(corpus, "paper-kite-rail-unnamed.tsp"), "utf8")).replace(/,"ver":"[^"]+"/, "");
  let folderTop;
  await withScene(browser, base, long, async (page, reader) => {
    const rail = reader.locator(".sf-rail");
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await railWidth(rail, 232);
    folderTop = (await segment(rail, "folder").boundingBox()).y;
    const project = rail.locator(".sf-rail-project");
    assert(await project.evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"));
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-long-light");
    await page.emulateMedia({ colorScheme: "dark" });
    await reader.and(page.locator('[data-theme="dark"]')).waitFor();
    await project.hover();
    const tip = rail.locator(".sf-rail-brand").getByRole("tooltip");
    await fullyShown(tip, "long project tooltip");
    assert.equal(await tip.textContent(), "paper-kite-export-comparison-workspace");
    await capture(page, shots, "paper-kite-rail-long-dark");
  });
  await withScene(browser, base, Buffer.from(older), async (page, reader) => {
    const rail = reader.locator(".sf-rail"), brand = rail.locator(".sf-rail-brand");
    await brand.hover();
    assert.equal(await brand.getByRole("tooltip").textContent(), "collab");
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await railWidth(rail, 232);
    assert.equal(await brand.locator(".sf-rail-project, .sf-rail-version").count(), 0);
    assert.equal((await segment(rail, "folder").boundingBox()).y, folderTop, "missing name must not move the doors");
  });

  const stress = await readFile(join(corpus, "paper-kite-rail-stress.tsp"));
  await withScene(browser, base, stress, async (page, reader) => {
    const rail = reader.locator(".sf-rail");
    await railWidth(rail, 48);
    await fullyShown(segment(rail, "unread").locator('.sf-rail-count').filter({ hasText: /^1$/ }), "one unread badge when closed");
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await railWidth(rail, 232);
    await fullyShown(segment(rail, "crew").locator('.sf-rail-count').filter({ hasText: /^7$/ }), "seven members badge when expanded");
    await fullyShown(segment(rail, "unread").locator('.sf-rail-count').filter({ hasText: /^1$/ }), "one unread badge when expanded");
    for (const label of [/^poll \d+ · vote/, /^Paused/, /^New build/]) {
      await fullyShown(rail.getByRole("button", { name: label }), `rail status ${label}`);
    }
    await fullyShown(segment(rail, "keys").filter({ hasText: "Help" }), "Help beside Restart");
    const dock = reader.locator(".sf-dock");
    await fullyShown(dock.locator('[data-id="dock.ballot"]').filter({ hasText: "Which saved batch should we compare first?" }), "poll card");
    await fullyShown(dock.locator('[data-id="dock.line.address"]').filter({ hasText: "@pebble" }), "draft address");
    await fullyShown(dock.locator('[data-id="dock.line.ed"]').filter({ hasText: "compare the checked export" }), "draft editor");
    await fullyShown(segment(dock, "ref.0").filter({ hasText: "task 41" }), "task reference stays in composer");
    await fullyShown(segment(dock, "filter").filter({ hasText: "group only" }), "conversation filter stays in composer");
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-stress");
  });
}

async function capturePanels(base, browser, corpus, shots) {
  const inbox = await readFile(join(corpus, "paper-kite-inbox.tsp"));
  const tasks = await readFile(join(corpus, "paper-kite-tasks.tsp"));
  for (const scheme of ["light", "dark"]) {
    await withScene(browser, base, inbox, async (page, reader) => {
      const rail = reader.locator(".sf-rail");
      const panel = reader.locator('[data-id="layer.inbox"]');
      const card = panel.locator(".sf-ov-card");
      const handle = card.getByRole("separator", { name: "Resize panel" });
      await railWidth(rail, 48);
      await panelWidth(panel, 400);
      await capture(page, shots, `paper-kite-inbox-default-${scheme}`);

      const max = Number(await handle.getAttribute("aria-valuemax"));
      assert.ok(max > 400 + 184, "the wide panel must fit beside the expanded rail");
      await dragPanel(page, handle, 400 - max);
      await panelWidth(panel, max);
      await capture(page, shots, `paper-kite-inbox-wide-${scheme}`);

      await rail.getByRole("button", { name: "Expand toolbar" }).press("Enter");
      await railWidth(rail, 232);
      await panelWidth(panel, max - 184);
      await capture(page, shots, `paper-kite-inbox-expanded-rail-${scheme}`);

      await page.setViewportSize({ width: 680, height: 900 });
      await rail.waitFor({ state: "hidden" });
      await panel.and(page.locator(":not([data-beside])")).waitFor();
      await handle.waitFor({ state: "hidden" });
      assert.equal((await card.boundingBox()).width, 400);
      await capture(page, shots, `paper-kite-inbox-narrow-${scheme}`);

      await page.setViewportSize(desktop);
      await railWidth(rail, 232);
      await rail.getByRole("button", { name: "Collapse toolbar" }).press("Enter");
      await railWidth(rail, 48);
      await panelWidth(panel, max);
      await dragPanel(page, handle, max - 300);
      await panelWidth(panel, 320);
      await capture(page, shots, `paper-kite-inbox-minimum-${scheme}`);
    }, scheme);

    await withScene(browser, base, tasks, async (page, reader) => {
      const panel = reader.locator('[data-id="layer.board"]');
      const handle = panel.getByRole("separator", { name: "Resize panel" });
      await panelWidth(panel, 400);
      await dragPanel(page, handle, -120);
      await panelWidth(panel, 520);
      await capture(page, shots, `paper-kite-tasks-wide-${scheme}`);
    }, scheme);
  }
}

async function panelWidth(panel, width) {
  const beside = panel.and(panel.page().locator("[data-beside]"));
  await beside.locator(`.sf-panel-resize[aria-valuenow="${width}"]:not([hidden])`).waitFor();
  assert.equal((await beside.locator(".sf-ov-card").boundingBox()).width, width);
}

async function dragPanel(page, handle, delta) {
  const { x, y, width, height } = await handle.boundingBox();
  await page.mouse.move(x + width / 2, y + height / 2);
  await page.mouse.down();
  await page.mouse.move(x + width / 2 + delta, y + height / 2, { steps: 8 });
  await page.mouse.up();
  await page.mouse.move(380, 12);
}

async function withScene(browser, base, recording, run, colorScheme = "light") {
  const page = await browser.newPage({ viewport: desktop, colorScheme, reducedMotion: "reduce" });
  try {
    page.setDefaultTimeout(5000);
    const faults = [];
    page.on("pageerror", error => faults.push(error.message));
    const key = "a".repeat(64);
    await page.route("**/files", async route => {
      assert.deepEqual(route.request().postDataJSON(), { path: "" });
      await route.fulfill({ json: { entries: [{ name: "fixtures", dir: true }, { name: "README.md" }], more: 0 } });
    });
    await page.routeWebSocket("**/live", socket => {
      socket.onMessage(message => {
        if (message === '{"t":"code","code":"123456","files":true}') {
          socket.send(JSON.stringify({ t: "open", key, files: { token: key, max_bytes: 4096 } }));
          socket.send(recording);
        }
      });
      socket.send(JSON.stringify({ t: "hello", page: key, files: true }));
    });
    await page.goto(`${base}/live.html`);
    await page.locator("#code").fill("123456");
    const reader = page.locator('.sf-reader[data-mode="inline"]');
    await reader.waitFor();
    await run(page, reader);
    assert.deepEqual(faults, []);
  } finally {
    await page.close();
  }
}

async function settle(page) {
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

async function capture(page, shots, scene) {
  await settle(page);
  const path = join(shots, `${scene}.png`);
  await page.screenshot({ path });
  const { width, height } = page.viewportSize();
  console.log(`Chromium: ${path} (live inline, ${width}×${height})`);
}

// Holds every finite motion under the reader at 1/part of its time.
async function railAt(reader, part) {
  return reader.evaluate((el, part) => {
    const moving = el.getAnimations({ subtree: true }).filter(motion => motion.effect.getComputedTiming().endTime !== Infinity);
    for (const motion of moving) {
      motion.pause();
      motion.currentTime = motion.effect.getTiming().duration / part;
    }
    // The rail keeps its open box and a clip shows the part the eye sees.
    const rail = el.querySelector(".sf-rail"), clip = /^inset\(\S+ ([\d.]+)px/.exec(getComputedStyle(rail).clipPath);
    return { count: moving.length, box: rail.getBoundingClientRect().width, rail: rail.getBoundingClientRect().width - (clip ? parseFloat(clip[1]) : 0) };
  }, part);
}

async function railWidth(rail, width) {
  await rail.and(rail.page().locator(width === 232 ? "[data-expanded]" : ":not([data-expanded])")).and(rail.page().locator(":not([data-moving])")).waitFor();
  await rail.evaluate(el => Promise.all(el.getAnimations().map(motion => motion.finished)));
  assert.equal((await rail.boundingBox()).width, width);
}

async function fullyShown(locator, detail) {
  await locator.waitFor({ timeout: 5000 });
  assert.equal(await locator.count(), 1, detail);
  const geometry = await locator.evaluate(node => {
    const box = node.getBoundingClientRect();
    const viewport = node.closest(".sf-main-viewport")?.getBoundingClientRect();
    return { box: box.toJSON(), bounds: [0, viewport?.top ?? 0, innerWidth, viewport?.bottom ?? innerHeight],
      shown: getComputedStyle(node).visibility === "visible" };
  });
  const { box, bounds: [left, top, right, bottom], shown } = geometry;
  assert.ok(shown && box.width > 0 && box.height > 0 && box.left >= left && box.right <= right && box.top >= top - 1 && box.bottom <= bottom + 1,
    `${detail} must fit in the captured frame: ${JSON.stringify(geometry)}`);
}
