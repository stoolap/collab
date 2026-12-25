import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

export async function verifySurfaceEdges(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const frame = name => readFile(join(corpus, `paper-kite-${name}.tsp`));
  const [closed, detail, job] = await Promise.all([frame("member-bar-closed"), frame("member-bar-waiting"), frame("job-running")]);
  const initial = JSON.parse(closed.toString().split('\x1b_tsp;f;').at(-1).split('\x1b\\')[0]);
  const results = [];
  for (const theme of ["light", "dark"]) {
    async function check(page, surface, name, { ownBorder = false, shadowEdge = !ownBorder } = {}) {
      await surface.waitFor();
      const { actual, expected, box } = await surface.evaluate((el, { ownBorder, shadowEdge }) => {
        const root = el.getRootNode();
        const composer = root.querySelector('[data-composer-part="composer"]');
        const probe = document.createElement('i');
        el.append(probe);
        probe.style.border = '1px solid var(--theme-line)';
        const line = composer ? getComputedStyle(composer).borderTopColor : getComputedStyle(probe).borderTopColor;
        probe.style.boxShadow = `${shadowEdge ? `0 0 0 1px ${line}, ` : ''}0 1px 2px rgb(0 0 0 / 8%)`;
        const style = getComputedStyle(el);
        const actual = { shadow: style.boxShadow, border: style.borderTopWidth, ...(ownBorder && { line: style.borderTopColor }) };
        const expected = { shadow: getComputedStyle(probe).boxShadow, border: ownBorder ? '1px' : '0px', ...(ownBorder && { line }) };
        probe.remove();
        const { x, y, width, height } = el.getBoundingClientRect();
        return { actual, expected, box: { x, y, width, height, radius: style.borderTopLeftRadius } };
      }, { ownBorder, shadowEdge });
      const scene = `${name}-${theme}`;
      results.push({ scene, actual, expected });
      console.log(`Chromium: ${scene} ${JSON.stringify(box)} ${actual.shadow}`);
      await page.screenshot({ path: join(shots, `${scene}.png`), animations: "disabled" });
    }

    let socket;
    await withScene(browser, base, closed, async (page, reader) => {
      const bar = reader.locator('.cb-member-bar');
      const task = bar.getByRole('button', { name: 'Tasks, 1/3' });
      await task.click();
      await check(page, bar.locator('.cb-ck-pop'), 'tasks');
      await task.click();

      await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: async () => {} } }));
      const button = reader.locator('.cb-msg-act[data-act="copy"]').last();
      await button.scrollIntoViewIfNeeded();
      await button.evaluate(el => el.click());
      await check(page, reader.getByRole('status').filter({ hasText: /^Copied$/ }), 'copied');

      socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: initial.sf, s: initial.s + 1, ops: [
        ['add', 'dock.notice', 'dock', null, { id: 'dock.notice', k: 'toast',
          p: { text: 'Ada wrote to you', sub: 'The preview is ready.', action: 'open=ada', label: 'Open', ttl: 10000 } }],
      ] })}\x1b\\`));
      await check(page, reader.locator('.cb-toast-layer > .cb-notice'), 'toast', { ownBorder: true, shadowEdge: true });
    }, theme, 1, { onConnect(value) { socket = value; } });

    await withScene(browser, base, detail, async (page, reader) => {
      await check(page, reader.locator('.cb-member-detail'), 'member');
    }, theme);

    await withScene(browser, base, job, async (page, reader) => {
      await reader.locator('.cb-background-mark').click();
      await check(page, reader.locator('.cb-background-pop'), 'background', { ownBorder: true });
    }, theme);

    const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: theme });
    try {
      await page.routeWebSocket("**/live", socket => socket.send(JSON.stringify({ t: "hello", page: "a".repeat(64) })));
      await page.goto(`${base}/live.html`);
      await page.locator('#connection[data-state="code"]').waitFor();
      const { stage, pageFill, edge, separated, slots } = await page.locator('#connection').evaluate(panel => {
        const probe = panel.appendChild(document.createElement('i'));
        probe.style.color = 'var(--theme-line)';
        const edge = getComputedStyle(probe).color;
        probe.remove();
        const style = getComputedStyle(panel.querySelector('.connection-card'));
        const pageFill = getComputedStyle(document.body).backgroundColor;
        const ctx = new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true });
        const paint = color => {
          ctx.fillStyle = color;
          ctx.fillRect(0, 0, 1, 1);
          return ctx.getImageData(0, 0, 1, 1).data.join(',');
        };
        return { stage: { width: style.width, border: style.border, fill: style.backgroundColor },
          pageFill, edge, separated: paint(pageFill) !== paint(edge),
          slots: [...panel.querySelectorAll('.code-slots span')].map(slot => {
            const style = getComputedStyle(slot);
            return { fill: style.backgroundColor, border: style.border };
          }) };
      });
      assert.deepEqual(stage, { width: '480px', border: `1px solid ${edge}`, fill: pageFill }, `connection-${theme}: the start card`);
      assert.ok(separated, `connection-${theme}: slot border separates the code from the page`);
      assert.deepEqual(slots, Array(6).fill({ fill: pageFill, border: `1px solid ${edge}` }), `connection-${theme}: all six slots have the theme's edge`);
      console.log(`Chromium: connection-${theme} uses the start card and six visible slot borders`);
      await page.screenshot({ path: join(shots, `connection-${theme}.png`), animations: "disabled" });
    } finally {
      await page.close();
    }
  }
  assert.deepEqual(results.map(({ scene, actual }) => [scene, actual]), results.map(({ scene, expected }) => [scene, expected]));
}
