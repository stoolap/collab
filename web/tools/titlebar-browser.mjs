import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import { withScene } from "./today-browser.mjs";

const exec = promisify(execFile);
const overlay = "(display-mode: window-controls-overlay)";
// Match platformOverlayDimensions in DevTools' front_end/core/sdk/OverlayModel.ts.
const mac = { x: 85, y: 0, reserved: 185, height: 40 };
const windows = { x: 0, y: 0, reserved: 238, height: 33 };
// On X11 the DevTools graphic begins one classic scrollbar gutter earlier.
const captionGutter = 17;
const capture = async (page, shots, name) => {
  const path = join(shots, `paper-kite-titlebar-${name}.png`);
  await page.screenshot({ path });
  console.log(`Chromium: ${path}`);
};

async function captureWindow(page, shots, name) {
  // Playwright screenshots omit the native caption buttons.
  const [width, height, x, y] = await page.evaluate(() => [outerWidth, outerHeight, screenX, screenY]);
  const path = join(shots, `paper-kite-titlebar-native-${name}.png`);
  await exec("ffmpeg", ["-loglevel", "error", "-y", "-f", "x11grab", "-draw_mouse", "0", "-video_size", `${width}x${height}`,
    "-i", `${process.env.DISPLAY}+${x},${y}`, "-frames:v", "1", path], { timeout: 5000 });
  console.log(`Chromium window: ${path}`);
}

async function installApp(base, context, withOverlay) {
  assert.match(base, /^http:\/\/127\.0\.0\.1:\d+$/);
  const manifestId = `${base}/`, url = `${base}/live.html`;
  const tab = context.pages()[0];
  await tab.goto(url);
  const manifest = await tab.evaluate(() => fetch(document.querySelector('link[rel="manifest"]').href).then(res => res.json()));
  assert.equal(manifest.display, "standalone");
  assert.deepEqual(manifest.display_override ?? [], withOverlay ? ["window-controls-overlay"] : []);
  const cdp = await context.browser().newBrowserCDPSession();
  await cdp.send("PWA.install", { manifestId, installUrlOrBundleUrl: url });
  await cdp.send("PWA.changeAppUserSettings", { manifestId, displayMode: "standalone" });
  const [appPage] = await Promise.all([context.waitForEvent("page"), cdp.send("PWA.launch", { manifestId, url })]);
  return appPage;
}

async function toggleOverlay(page, active) {
  // Click the Linux Chromium control outside the web contents. Override its inset for other builds.
  const inset = Number(process.env.TITLEBAR_TOGGLE_INSET ?? 168);
  const [x, y] = await page.evaluate(inset => [screenX + outerWidth - inset, screenY + 14], inset);
  await exec("xdotool", ["mousemove", "--sync", `${x}`, `${y}`, "click", "1"], { timeout: 5000 });
  await page.waitForFunction(([query, active]) => matchMedia(query).matches === active && navigator.windowControlsOverlay.visible === active,
    [overlay, active]);
  await exec("xdotool", ["mousemove", "--sync", `${x}`, `${y + 440}`], { timeout: 5000 });
}

export async function verifyTitlebar(base, context, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const [closed, detail, unpeek, panel] = await Promise.all(["closed", "detail", "unpeek", "panel"].map(scene =>
    readFile(join(corpus, `paper-kite-member-bar-${scene}.tsp`))));
  const appPage = await installApp(base, context, true);
  const off = new Map();
  const baseline = process.env.TITLEBAR_BASELINE_URL;
  const reference = new Map(), desktop = { width: 960, height: 720 };
  let socket, peek = false;
  await withScene(context, base, closed, async (page, reader) => {
    const bar = reader.locator(".sf-member-bar");
    const task = bar.getByRole("button", { name: /^Tasks,/ });
    const worker = bar.locator('[data-member="pebble"]');
    const state = () => page.evaluate(query => ({ active: matchMedia(query).matches,
      visible: navigator.windowControlsOverlay.visible, rect: navigator.windowControlsOverlay.getTitlebarAreaRect().toJSON() }), overlay);
    const bounds = async rect => {
      const box = await bar.boundingBox();
      assert.equal(box.height, 44);
      assert.ok(box.x >= rect.x && box.x + box.width <= rect.x + rect.width + 1, JSON.stringify({ box, rect }));
      assert.equal(box.y, rect.y);
      for (const [locator, region] of [[bar, "drag"], [bar.locator(".sf-member-strip-wrap"), "no-drag"], [task, "no-drag"]]) {
        assert.equal(await locator.evaluate(el => getComputedStyle(el).getPropertyValue("app-region")), region);
      }
      return box;
    };
    const divider = async () => {
      const { x, y, width, color, topRules, panels } = await reader.evaluate(el => {
        const area = el.getBoundingClientRect();
        const bar = el.querySelector(".sf-member-bar");
        const tree = el.querySelector(".sf-file-sheet[data-beside]:not(.sf-hidden) .sf-file-card");
        const panels = tree ? [el.querySelector(".sf-rail"), tree].filter(Boolean).map(panel => {
          const { left, width } = panel.getBoundingClientRect();
          return { x: Math.floor(left - area.x + width / 2), fill: getComputedStyle(panel).backgroundColor };
        }) : [];
        return { x: area.x, y: bar.getBoundingClientRect().bottom - 1, width: area.width,
          color: getComputedStyle(el, "::after").borderBottomColor,
          topRules: [el, bar].map(part => getComputedStyle(part, "::before").content), panels };
      });
      assert.deepEqual(topRules, ["none", "none"], "the app does not add a rule at the top of the caption");
      const line = await page.screenshot({ clip: { x, y, width, height: 2 }, scale: "css" });
      const mismatch = await page.evaluate(async ({ png, color, panels }) => {
        const image = new Image();
        image.src = `data:image/png;base64,${png}`;
        await image.decode();
        const canvas = document.createElement("canvas");
        canvas.width = image.width;
        canvas.height = 3;
        const ctx = canvas.getContext("2d");
        ctx.drawImage(image, 0, 0);
        ctx.fillStyle = color;
        ctx.fillRect(0, 2, 1, 1);
        const expected = ctx.getImageData(0, 2, 1, 1).data;
        const data = ctx.getImageData(0, 0, canvas.width, 1).data;
        const i = data.findIndex((value, i) => value !== expected[i % 4]);
        if (i !== -1) return { row: 0, x: Math.floor(i / 4), actual: [...data.slice(i - i % 4, i - i % 4 + 4)], expected: [...expected] };
        for (const { x, fill } of panels) {
          ctx.fillStyle = fill;
          ctx.fillRect(0, 2, 1, 1);
          const expected = [...ctx.getImageData(0, 2, 1, 1).data];
          const actual = [...ctx.getImageData(x, 1, 1, 1).data];
          if (actual.some((value, i) => value !== expected[i])) return { row: 1, x, actual, expected };
        }
        return null;
      }, { png: line.toString("base64"), color, panels });
      assert.equal(mismatch, null, `one bottom rule spans the window: ${JSON.stringify(mismatch)}`);
    };
    const theme = async scheme => {
      await page.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
      await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
    };
    await page.waitForFunction(() => matchMedia("(display-mode: standalone)").matches);
    assert.equal((await state()).visible, false);
    const railBox = () => reader.locator(".sf-rail").boundingBox();
    const offRail = await railBox();
    const documentId = await page.evaluate(() => performance.timeOrigin);
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      off.set(scheme, await bar.screenshot());
      await captureWindow(page, shots, `off-${scheme}`);
    }
    await toggleOverlay(page, true);
    await page.waitForFunction(bar => {
      const rect = navigator.windowControlsOverlay.getTitlebarAreaRect();
      return bar.getBoundingClientRect().right <= rect.right + 1;
    }, await bar.elementHandle());
    const { rect } = await state();
    assert.equal(rect.x, 0, "Linux leaves the controls on the right");
    assert.ok(rect.width < await page.evaluate(() => innerWidth) && rect.height > 0);
    const nativeBar = await bounds(rect);
    assert.equal((await railBox()).y, nativeBar.y + nativeBar.height, "the rail starts below the member bar divider");
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      const matchingTheme = await page.evaluate(() => Array.from(document.querySelectorAll('meta[name="theme-color"]'))
        .find(meta => !meta.media || matchMedia(meta.media).matches)?.content);
      const background = await bar.evaluate(el => getComputedStyle(el).backgroundColor);
      const rgb = matchingTheme.match(/[0-9a-f]{2}/gi).map(byte => parseInt(byte, 16));
      assert.equal(background, `rgb(${rgb.join(", ")})`);
      await divider();
      await captureWindow(page, shots, `on-${scheme}`);
    }
    await task.click();
    await bar.locator(".sf-member-checklist").waitFor();
    await page.mouse.click(700, 175);
    await bar.locator(".sf-member-checklist").waitFor({ state: "hidden" });
    await toggleOverlay(page, false);
    assert.equal(await page.evaluate(() => performance.timeOrigin), documentId, "the Chromium button does not reload Paper Kite");
    assert.deepEqual(await railBox(), offRail, "the off-mode rail returns to its original bounds");
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      assert.ok((await bar.screenshot()).equals(off.get(scheme)), "the native-off member bar returns to the same pixels");
    }
    if (baseline) {
      await page.setViewportSize(desktop);
      for (const scheme of ["light", "dark"]) {
        await theme(scheme);
        reference.set(scheme, await bar.screenshot());
      }
    }

    // Enable the same production rule with a left or right safe rectangle.
    // Omit DevTools' caption graphic so it cannot cover the app's rule.
    for (const [platform, controls] of [["Windows", windows], ["Mac", mac]]) {
      await page.setViewportSize({ width: 390, height: 844 });
      const rect = { ...controls, width: 390 - controls.reserved - captionGutter };
      await reader.evaluate((el, { query, rect }) => {
        const root = el.getRootNode();
        const styles = [...root.styleSheets, ...root.adoptedStyleSheets];
        const rule = styles.flatMap(sheet => [...sheet.cssRules]).find(rule =>
          (rule.conditionText === query || rule.conditionText === "all") && rule.cssText.includes("--sf-title-width"));
        if (!rule) throw new Error("Expected the product's titlebar media rule");
        rule.media.mediaText = "all";
        for (const [name, size] of Object.entries({ x: rect.x, y: rect.y, width: rect.width })) {
          el.style.setProperty(`--sf-title-${name}`, `${size}px`);
        }
      }, { query: overlay, rect });
      await bounds(rect);
      await task.click();
      await bar.locator(".sf-member-checklist").waitFor();
      await page.keyboard.press("Escape");
      await divider();
      await capture(page, shots, `emulated-${platform.toLowerCase()}-narrow`);
    }
    const expandedDesktop = { ...desktop, width: 1280 };
    await page.setViewportSize(expandedDesktop);
    const macWidth = expandedDesktop.width - mac.reserved - captionGutter;
    await reader.evaluate((el, width) => el.style.setProperty("--sf-title-width", `${width}px`), macWidth);
    const desktopMac = { ...mac, width: macWidth };
    const steadyBar = await bounds(desktopMac);
    const toolbar = reader.locator(".sf-rail");
    await toolbar.getByRole("button", { name: "Expand toolbar" }).click();
    assert.deepEqual(await bounds(desktopMac), steadyBar, "expanding the toolbar does not move the titlebar");
    const folder = reader.locator('[data-id="dock.line.bar.extras.folder"]');
    await folder.click();
    const files = reader.locator(".sf-file-sheet[data-beside]");
    await files.locator('.sf-file-row[title="fixtures"]').waitFor();
    const barWithFiles = await bounds(desktopMac);
    assert.deepEqual(barWithFiles, steadyBar, "opening the project tree does not move the titlebar");
    const dividerBottom = barWithFiles.y + barWithFiles.height;
    assert.equal((await railBox()).y, dividerBottom, "the rail starts below the divider with left caption controls");
    assert.equal((await files.boundingBox()).y, dividerBottom,
      "the project tree starts below the member bar divider");
    for (const scheme of ["light", "dark"]) {
      await theme(scheme);
      await divider();
      await capture(page, shots, `emulated-mac-files-${scheme}`);
    }
    await folder.click();
    await files.waitFor({ state: "hidden" });
    await toolbar.getByRole("button", { name: "Collapse toolbar" }).click();
    assert.deepEqual(await bounds(desktopMac), steadyBar, "closing both panels does not move the titlebar");
    await worker.hover();
    const card = bar.getByRole("group", { name: "@pebble details" });
    await card.getByText("headers.csv", { exact: false }).waitFor();
    assert.equal(await card.evaluate(el => getComputedStyle(el).getPropertyValue("app-region")), "no-drag");
    await worker.focus();
    await page.keyboard.press("Escape");
    await card.waitFor({ state: "hidden" });
    socket.send(panel);
    const right = reader.locator('[data-id="layer.board"] .sf-ov-card');
    await right.waitFor();
    const header = await bar.boundingBox();
    assert.ok((await right.boundingBox()).y >= header.y + header.height);
    await divider();
    await capture(page, shots, "emulated-mac-panel");

    await page.setViewportSize({ width: 960, height: 165 });
    const rail = reader.locator(".sf-rail-scroll");
    const top = (await rail.boundingBox()).y;
    assert.ok(top >= mac.height, "the rail's clipping edge starts below the left caption controls");
    const scrolled = await rail.evaluate(el => { el.scrollTop = el.scrollHeight; return el.scrollTop; });
    assert.ok(scrolled > 0, "the short window must actually scroll its rail");
    assert.equal((await rail.boundingBox()).y, top, "scrolling the rail cannot expose content behind the caption controls");
  }, "light", 1, { appPage, onConnect(value) { socket = value; }, onAction(action, socket) {
    if (action.act !== "tray.peek") return;
    if (action.value === "pebble" && !peek) {
      socket.send(detail);
      peek = true;
    } else if (!action.value && peek) socket.send(unpeek);
  } });
  await appPage.close();
  if (baseline) {
    const appPage = await installApp(baseline, context, false);
    await appPage.setViewportSize(desktop);
    await withScene(context, baseline, closed, async (page, reader) => {
      await page.waitForFunction(() => matchMedia("(display-mode: standalone)").matches);
      for (const scheme of ["light", "dark"]) {
        await page.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
        await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
        assert.ok((await reader.locator(".sf-member-bar").screenshot()).equals(reference.get(scheme)),
          `the overlay-off member bar matches the previous build in ${scheme}`);
      }
    }, "light", 1, { appPage });
    console.log("Standalone member bar matches the baseline in both themes.");
  }
  await verifyModalTitlebar(base, context, corpus, shots, closed);
}

const frames = recording => Array.from(recording.toString().matchAll(/\x1b_tsp;f;([^\x1b]+)\x1b\\/g), match => JSON.parse(match[1]));

async function verifyModalTitlebar(base, context, corpus, shots, closed) {
  const panels = await Promise.all([['usage', 'spend'], ['help', 'keys'], ['picker', 'members']].map(async ([name, key]) => {
    const recording = await readFile(join(corpus, `paper-kite-titlebar-${name}.tsp`));
    const layer = frames(recording).flatMap(frame => frame.ops).find(op => op[0] === "add" && op[1] === "layer")[4];
    return [name, layer.c.find(node => node.id === `layer.${key}`)];
  }));
  const baseFrame = frames(closed).at(-1);
  const url = process.env.TITLEBAR_MODAL_BASELINE_URL;
  const collect = async (base, before) => {
    const boxes = {};
    const app = await installApp(base, context, true);
    for (const appPage of [app, await context.newPage()]) {
      const installed = appPage === app;
      const cdp = await context.newCDPSession(appPage);
      const { windowId } = await cdp.send("Browser.getWindowForTarget");
      const resize = async (width, height) => {
        await cdp.send("Browser.setWindowBounds", { windowId, bounds: { width, height } });
        await appPage.waitForFunction(([w, h]) => outerWidth === w && outerHeight === h, [width, height]);
      };
      const readme = "# Paper Kite\n\n" + "- Compare the saved export.\n".repeat(48);
      await appPage.route("**/file", async route => {
        assert.deepEqual(route.request().postDataJSON(), { path: "README.md" });
        await route.fulfill({ contentType: "text/plain", headers: { "Content-Length": `${readme.length}` }, body: readme });
      });
      let socket, open, seq = baseFrame.s;
      const send = (...ops) => socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: baseFrame.sf, s: ++seq, ops })}\x1b\\`));
      await withScene(context, base, closed, async (page, reader) => {
        const bar = reader.locator(".sf-member-bar");
        const folder = reader.locator('[data-id="dock.line.bar.extras.folder"]');
        const file = reader.locator('dialog.sf-file-viewer');
        for (const mode of installed ? ["standalone", "overlay"] : ["tab"]) {
          const active = mode === "overlay";
          if (active) await toggleOverlay(page, true);
          await page.waitForFunction(mode => matchMedia(`(display-mode: ${mode})`).matches,
            active ? "window-controls-overlay" : installed ? "standalone" : "browser");
          for (const [size, height] of [["short", 600], ["tall", 850]]) {
            await resize(1000, height);
            for (const [name, node] of [...panels, ["file"]]) {
              if (node) {
                open = node.id;
                send(["add", node.id, "layer", null, node]);
              } else {
                await folder.click();
                await reader.getByRole("treeitem", { name: "README.md" }).click();
                await file.getByText("Compare the saved export.").last().waitFor({ state: "attached" });
              }
              const card = node ? reader.locator(`[data-id="${node.id}"]`).getByRole("dialog") : file;
              await card.waitFor();
              const box = await card.boundingBox();
              boxes[`${mode}-${size}-${name}`] = box;
              if (active) {
                const title = await bar.boundingBox();
                if (before && name === "usage" && size === "short") {
                  assert.ok(box.y < title.y + title.height, "baseline Usage reproduces the titlebar overlap");
                } else if (!before) {
                  assert.ok(box.y >= title.y + title.height && box.y + box.height <= await page.evaluate(() => innerHeight),
                  `${name} fits below the titlebar in the ${size} window: ${JSON.stringify(box)}`);
                  assert.equal(await card.evaluate(el => getComputedStyle(el).getPropertyValue("app-region")), "no-drag");
                  if (size === "short" && name !== "picker") {
                    const scrolled = await card.locator(name === "file" ? ".sf-file-content" : ".sf-ov-body")
                      .evaluate(el => { el.scrollTop = el.scrollHeight; const bottom = el.scrollTop; el.scrollTop = 0; return bottom; });
                    assert.ok(scrolled > 0, `${name} scrolls inside its card`);
                  }
                }
              }
              if (active && name !== "help") for (const scheme of size === "short" ? ["light", "dark"] : ["light"]) {
                await page.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
                await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
                await captureWindow(page, shots, `modal-${before ? "before" : "after"}-${name}-${size}-${scheme}`);
              }
              if (active && before) {
                if (node) { send(["del", open]); open = undefined; }
                else await page.keyboard.press("Escape");
              } else await card.getByRole("button", { name: /^Close/ }).click();
              await card.waitFor({ state: "hidden" });
              if (!node) await folder.click();
            }
          }
          if (active) {
            await resize(1000, 260);
            const job = reader.locator('.sf-tray-card[data-item="job"]');
            await job.click({ button: "right", position: { x: 12, y: 5 } });
            const menu = reader.locator(".sf-tray-menu");
            const backdrop = reader.locator(".sf-tray-backdrop");
            await menu.waitFor();
            const title = await bar.boundingBox();
            const edge = title.y + title.height;
            assert.equal((await backdrop.boundingBox()).y, before ? 0 : edge, "the transparent tray backdrop leaves the caption free");
            assert.ok((await menu.boundingBox()).y >= edge, "the tray menu starts below the titlebar");
            await page.mouse.click(600, 100);
            await menu.waitFor({ state: "hidden" });
          }
        }
      }, "light", 1, { appPage, onConnect(value) { socket = value; }, onAction(action) {
        if (open && (action.id === `${open}.end` && action.act === "click" || action.id === open && action.act === "close")) {
          send(["del", open]);
          open = undefined;
        }
      } });
      await appPage.close();
    }
    return boxes;
  };
  const before = url && await collect(url, true);
  const after = await collect(base, false);
  if (before) for (const [scene, box] of Object.entries(after)) {
    if (!scene.startsWith("overlay-")) assert.deepEqual(box, before[scene], `${scene} keeps the same rectangle`);
  }
}
