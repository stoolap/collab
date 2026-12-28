import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { installKindPage } from "./kind-browser.mjs";
import { withScene } from "./today-browser.mjs";

const desktop = { width: 1280, height: 800 };
const phone = { width: 390, height: 844 };
const short = [{ width: 390, height: 480 }, { width: 390, height: 390 }];
const shell = '[data-role="collab.view.shell.result"]';
const composer = '[data-composer-part="composer"]';
const send = '[data-role="collab.view.composer.send"]';
const equal = (a, b, label) => assert.ok(Math.abs(a - b) <= 1, `${label}: ${a} vs ${b}`);

export async function verifyShellResult(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const load = name => readFile(join(corpus, `shell-${name}.tsp`));
  const shot = (page, name) => page.screenshot({ path: join(shots, `shell-result-${name}.png`) });
  for (const scheme of ["dark", "light"]) {
    await withScene(browser, base, await load("finished"), async (page, reader) => {
      const well = reader.locator(shell);
      await well.getByText("Exit 0", { exact: true }).waitFor();
      for (const [name, viewport] of [["finished", desktop], ["phone", phone]]) {
        await page.setViewportSize(viewport);
        const size = await well.evaluate((el, composer) => {
          const box = node => node.getBoundingClientRect();
          const form = el.closest(composer);
          const editor = form.querySelector(".cb-editor");
          const text = el.querySelector(".cb-row > .cb-text");
          const border = parseFloat(getComputedStyle(form).borderWidth);
          const style = getComputedStyle(el);
          const paint = document.createElement("div");
          paint.style.backgroundColor = `var(--theme-${getComputedStyle(el).colorScheme === "dark" ? "page" : "inset-fill"})`;
          el.append(paint);
          const fill = getComputedStyle(paint).backgroundColor;
          paint.remove();
          return { first: form.firstElementChild === el, border: style.borderWidth, radius: style.borderRadius, fill: style.backgroundColor, expected: fill,
            inset: [box(el).top - box(form).top - border, box(el).left - box(form).left - border, box(form).right - box(el).right - border],
            gap: box(editor).top - box(el).bottom, text: box(editor.querySelector(".cb-ed-text")).left - box(text).left,
            wrap: box(el.querySelector(".cb-row > .cb-row")).top > box(text).bottom - 1 };
        }, composer);
        console.log(`${name} ${scheme}: ${JSON.stringify(size)}`);
        assert.ok(size.first);
        assert.equal(size.border, "0px");
        assert.equal(size.radius, "16px");
        assert.equal(size.fill, size.expected);
        for (const inset of size.inset) equal(inset, 8, "inner inset");
        equal(size.gap, 8, "editor gap");
        equal(size.text, 0, "editor text alignment");
        assert.equal(size.wrap, name === "phone");
        await well.getByText("Advisor sees this result", { exact: true }).waitFor();
        await shot(page, `${name}-${scheme}`);
      }
    }, scheme);
  }
  const actions = [];
  const onAction = event => actions.push(event.id);
  const running = await load("running");
  const { sf, s } = JSON.parse(running.toString().match(/\x1b_tsp;f;([^\x1b]+)\x1b\\/)[1]);
  await withScene(browser, base, running, async (page, reader) => {
    await page.setViewportSize(desktop);
    const well = reader.locator(shell);
    const stop = well.getByRole("button", { name: "Stop", exact: true });
    const close = well.getByRole("button", { name: "Close", exact: true });
    await well.getByText("Running", { exact: true }).waitFor();
    await shot(page, "running-dark");
    await reader.locator(".cb-editor.focused").waitFor();
    await reader.locator(`${composer} .cb-editor`).click();
    await page.keyboard.press("Tab");
    await reader.locator("textarea.cb-ime:focus").waitFor({ state: "attached" });
    const ring = await reader.locator(composer).evaluate(el => {
      const { outlineStyle, outlineWidth } = getComputedStyle(el);
      return `${outlineStyle} ${outlineWidth}`;
    });
    assert.equal(ring, "solid 2px", "Tab in the editor shows the composer's focus ring");
    await stop.focus();
    await page.keyboard.press("Tab");
    await close.and(page.locator(":focus")).waitFor();
    await page.keyboard.press("Shift+Tab");
    await stop.and(page.locator(":focus")).waitFor();
    await page.keyboard.press("Enter");
    await close.click();
    assert.deepEqual(actions.map(id => id.split(".").at(-1)), ["stop", "close"]);
  }, "dark", 1, { onAction, onConnect: socket => {
    const frame = { sf, s: s + 1, ops: [["focus", "dock.line.ed"]] };
    socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify(frame)}\x1b\\`));
  } });

  await withScene(browser, base, await load("failed"), async (page, reader) => {
    await page.setViewportSize(desktop);
    const well = reader.locator(shell);
    const failure = well.getByText("Exit 1", { exact: true });
    await failure.waitFor();
    assert.equal(await failure.evaluate(el => el.closest(".cb-t-error") !== null), true);
    const output = well.locator('[data-role="collab.view.shell.result.output"]');
    const scroll = await output.evaluate(el => {
      const scroller = el.parentElement;
      const style = getComputedStyle(el);
      return { line: parseFloat(style.lineHeight), visible: scroller.clientHeight, total: scroller.scrollHeight, top: scroller.scrollTop,
        font: style.fontFamily, mono: style.getPropertyValue("--theme-mono").trim() };
    });
    console.log(`failed dark: ${JSON.stringify(scroll)}`);
    equal(scroll.visible, 7 * scroll.line, "seven output lines");
    equal(scroll.top + scroll.visible, scroll.total, "follows the output end");
    assert.ok(scroll.total > scroll.visible);
    assert.equal(scroll.font.replaceAll('"', ""), scroll.mono.replaceAll('"', ""));
    await shot(page, "failed-dark");
    await reader.locator(send).click();
  }, "dark", 1, { onAction });
  assert.equal(actions.at(-1), "dock.line.bar.send");

  await withScene(browser, base, await load("tall"), async (page, reader) => {
    for (const viewport of [desktop, phone, ...short]) {
      await page.setViewportSize(viewport);
      const size = await reader.locator(composer).evaluate((el, send) => {
        const box = node => node.getBoundingClientRect();
        const dock = el.closest(".cb-dock");
        const draft = el.querySelector(".cb-ed-scroll");
        const action = box(el.querySelector(send));
        const output = el.querySelector(".cb-scroll-view");
        const pane = dock.parentElement;
        const style = getComputedStyle(pane);
        const room = pane.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
        const dockBox = box(dock);
        return { top: box(el).top, bottom: box(el).bottom, dockTop: dockBox.top, dockBottom: dockBox.bottom, dockHeight: dockBox.height,
          dockLimit: room - Math.min(room * 0.25, 108), draft: draft.clientHeight, fullDraft: draft.scrollHeight,
          output: output.clientHeight, outputLine: parseFloat(getComputedStyle(output).lineHeight), actionTop: action.top, actionBottom: action.bottom };
      }, send);
      console.log(`tall ${viewport.width}×${viewport.height}: ${JSON.stringify(size)}`);
      assert.ok(size.top >= Math.max(0, size.dockTop) && size.bottom <= viewport.height, JSON.stringify(size));
      assert.ok(size.dockHeight <= size.dockLimit, JSON.stringify(size));
      assert.ok(size.fullDraft > size.draft, JSON.stringify(size));
      assert.ok(size.actionTop >= size.dockTop && size.actionBottom <= size.dockBottom, JSON.stringify(size));
      assert.ok(size.output >= size.outputLine && size.draft >= 24, JSON.stringify(size));
      await reader.locator(send).click({ trial: true });
      if (viewport.height === 480) await shot(page, "short-dark");
    }
  }, "dark");

  const overlap = [];
  const page = await browser.newPage({ viewport: desktop, reducedMotion: "reduce" });
  try {
    await page.goto(`${base}/framework.html`);
    await installKindPage({ evaluate: expression => page.evaluate(expression) });
    for (const name of ["tray-with", "tray-without"]) {
      const records = Array.from((await load(name)).toString().matchAll(/\x1b_tsp;([of]);([^\x1b]+)\x1b\\/g),
        ([, verb, body]) => ({ dir: "out", verb, body: JSON.parse(body) }));
      await page.evaluate(records => window.drawKind(records, true, 0, { reader: true }), records);
      const tray = page.locator(".cb-dock > .cb-tray");
      await tray.waitFor();
      const measure = () => tray.evaluate((el, composer) => {
        const form = el.nextElementSibling;
        if (!form?.matches(composer)) throw new Error("The composer does not follow the tray");
        return el.getBoundingClientRect().bottom - form.getBoundingClientRect().top;
      }, composer);
      const dots = await measure();
      await tray.locator(".cb-tray-pip").first().click({ force: true });
      await tray.and(page.locator(":not(.tier-dots)")).waitFor();
      await tray.evaluate(async el => {
        el.getBoundingClientRect();
        await Promise.allSettled(el.getAnimations().map(animation => animation.finished));
      });
      const cards = await measure();
      console.log(`${name}: folded ${dots}px, open ${cards}px overlap`);
      assert.ok(cards > 0, "the open tray sits behind the top of the composer");
      overlap.push([dots, cards]);
    }
  } finally { await page.close(); }
  for (let i = 0; i < overlap[0].length; i++) equal(overlap[0][i], overlap[1][i], "tray overlap with and without a result");
}
