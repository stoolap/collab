// CHROMIUM=/path/to/chrome node web/tools/install-browser.mjs PORT 'project · collab'
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { launchChromium, onInterrupt } from "./chromium.mjs";

const [, , port, name] = process.argv;
assert.ok(/^\d+$/.test(port ?? "") && name, "Pass the live server port and expected app name.");

for (const host of ["127.0.0.1", "localhost"]) {
  const address = `http://${host}:${port}/`;
  const chrome = launchChromium();
  const removeHandlers = onInterrupt(chrome.close);
  try {
    const page = await chrome.page();
    const evaluate = async expression => {
      const result = await page("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      assert.ok(!result.exceptionDetails, result.exceptionDetails?.exception?.description);
      return result.result.value;
    };
    const waitFor = async expression => {
      const deadline = Date.now() + 5000;
      do {
        if (await evaluate(expression)) return;
        await delay(50);
      } while (Date.now() < deadline);
      assert.fail(`Expected ${expression} at ${address}`);
    };
    const navigation = await page("Page.navigate", { url: address });
    assert.ok(!navigation.errorText, `${address}: ${navigation.errorText}`);
    await waitFor(`document.readyState === 'complete' && isSecureContext &&
      location.href === ${JSON.stringify(address)} && !!document.querySelector('link[rel="manifest"]')`);
    const manifest = await page("Page.getAppManifest");
    assert.deepEqual(manifest.errors, []);
    assert.equal(new URL(manifest.url).origin, new URL(address).origin);
    const app = JSON.parse(manifest.data);
    assert.equal(app.name, name);
    assert.equal(app.short_name, name);
    assert.equal(await evaluate("document.title"), name);
    assert.equal(await evaluate(`document.querySelector('meta[name="apple-mobile-web-app-title"]').content`), name);
    assert.deepEqual((await page("Page.getInstallabilityErrors")).installabilityErrors, []);

    for (const scheme of ["light", "dark"]) {
      await page("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
      await waitFor(`document.documentElement.dataset.liveTheme === '${scheme}'`);
      const colors = await evaluate(`(() => {
        const active = [...document.querySelectorAll('meta[name="theme-color"]')].filter(tag => !tag.media || matchMedia(tag.media).matches);
        if (active.length !== 1) throw Error('Expected one active theme-color tag.');
        const probe = document.createElement('span');
        probe.style.backgroundColor = 'var(--theme-docked-panel)';
        document.body.append(probe);
        const style = getComputedStyle(probe);
        const panel = style.backgroundColor;
        const rgb = color => { probe.style.color = color; return style.color; };
        const surface = document.querySelector('#surface');
        const connection = document.querySelector('#connection');
        const startup = getComputedStyle(document.body).backgroundColor;
        // Simulate opening the live surface without exchanging a pairing code.
        connection.hidden = true;
        surface.hidden = false;
        document.documentElement.setAttribute('data-live-connected', '');
        const body = getComputedStyle(document.body).backgroundColor;
        const surfaceColor = getComputedStyle(surface).backgroundColor;
        document.documentElement.removeAttribute('data-live-connected');
        surface.hidden = true;
        connection.hidden = false;
        const colors = { panel, title: rgb(active[0].content), fallback: rgb(${JSON.stringify(app.theme_color)}),
          splash: rgb(${JSON.stringify(app.background_color)}), page: rgb('var(--theme-page)'), startup, body, surfaceColor };
        probe.remove();
        return colors;
      })()`);
      assert.equal(colors.title, colors.panel, `${scheme} title color must match the panel at ${address}`);
      assert.equal(colors.startup, colors.page, `${scheme} pairing canvas stays page-colored`);
      assert.equal(colors.body, colors.panel, `${scheme} connected body matches the panel`);
      assert.equal(colors.surfaceColor, colors.page, `${scheme} live surface stays page-colored`);
      if (scheme === "light") {
        assert.equal(colors.fallback, colors.panel);
        assert.equal(colors.splash, colors.page);
      }
    }

    // Reload with the live module blocked. The connection screen must paint in the stored theme without it.
    const [origin, module] = await evaluate(`(() => {
      const boot = document.head.querySelector('script[src="/assets/theme-preference.js"]');
      if (!boot || boot.type || boot.defer || boot.async) throw Error('The theme script must block the head parser.');
      localStorage.setItem('collab-web.1 theme', 'light');
      return [performance.timeOrigin, document.head.querySelector('script[type="module"][src]').src];
    })()`);
    await page("Network.enable");
    await page("Network.setBlockedURLs", { urls: [module] });
    await page("Page.reload", { ignoreCache: true });
    await waitFor(`performance.timeOrigin !== ${origin} && performance.getEntriesByName('first-contentful-paint').length > 0`);
    const firstPaint = await evaluate(`({
      systemDark: matchMedia('(prefers-color-scheme: dark)').matches,
      scheme: getComputedStyle(document.documentElement).colorScheme,
      body: getComputedStyle(document.body).backgroundColor,
      meta: document.querySelector('meta[name="theme-color"]:not([media])').content,
      connection: !document.querySelector('#connection').hidden,
    })`);
    const lightPage = `rgb(${app.background_color.slice(1).match(/../g).map(hex => parseInt(hex, 16)).join(", ")})`;
    assert.deepEqual(firstPaint, { systemDark: true, scheme: "light", body: lightPage,
      meta: app.theme_color, connection: true });
    if (host === "127.0.0.1" && process.env.SHOTS) {
      const { data } = await page("Page.captureScreenshot", { format: "png" });
      writeFileSync(join(process.env.SHOTS, "connection-stored-light-system-dark.png"), Buffer.from(data, "base64"));
    }
    console.log(`Chromium: installable as ${name}; stored Light paints before the live module on a dark system at ${address}`);
  } finally {
    removeHandlers();
    await chrome.close();
  }
}
