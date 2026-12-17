// CHROMIUM=/path/to/chrome node web/tools/install-browser.mjs PORT 'Collab · project'
import assert from "node:assert/strict";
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
    const navigation = await page("Page.navigate", { url: address });
    assert.ok(!navigation.errorText, `${address}: ${navigation.errorText}`);
    let loaded;
    const deadline = Date.now() + 5000;
    do {
      loaded = await evaluate(`document.readyState === 'complete' && isSecureContext &&
        location.href === ${JSON.stringify(address)} && !!document.querySelector('link[rel="manifest"]')`);
      if (!loaded) await delay(50);
    } while (!loaded && Date.now() < deadline);
    assert.ok(loaded, `The live install page must load in a secure context at ${address}`);
    const manifest = await page("Page.getAppManifest");
    assert.deepEqual(manifest.errors, []);
    assert.equal(new URL(manifest.url).origin, new URL(address).origin);
    assert.equal(JSON.parse(manifest.data).name, name);
    assert.deepEqual((await page("Page.getInstallabilityErrors")).installabilityErrors, []);

    for (const scheme of ["light", "dark"]) {
      await page("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
      assert.ok(await evaluate(`(() => {
        const active = [...document.querySelectorAll('meta[name="theme-color"]')].filter(tag => matchMedia(tag.media).matches);
        if (active.length !== 1) return false;
        const probe = document.createElement('span');
        probe.style.color = active[0].content;
        document.body.append(probe);
        const equal = getComputedStyle(probe).color === getComputedStyle(document.documentElement).backgroundColor;
        probe.remove();
        return equal;
      })()`), `${scheme} title color must match the page background at ${address}`);
    }
    console.log(`Chromium: installable as ${name} in both themes at ${address}`);
  } finally {
    removeHandlers();
    await chrome.close();
  }
}
