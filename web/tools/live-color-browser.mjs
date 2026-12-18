import assert from "node:assert/strict";

export async function verifyLiveColors(base, engine, browser) {
  const page = await browser.newPage({ colorScheme: "light" });
  try {
    let peer;
    const key = "a".repeat(64);
    await page.routeWebSocket("**/live", socket => {
      peer = socket;
      socket.onMessage(message => {
        if (message === '{"t":"code","code":"123456"}') socket.send(JSON.stringify({ t: "open", key }));
      });
      socket.send(JSON.stringify({ t: "hello", page: key }));
    });
    await page.goto(`${base}/live.html`);
    const form = page.locator("#pair");
    const surface = page.locator("#surface");
    await form.waitFor();
    const check = async (connected, scheme) => {
      await page.emulateMedia({ colorScheme: scheme });
      const colors = await page.evaluate(() => {
        const root = document.documentElement, probe = document.createElement("span");
        probe.style.color = "var(--theme-docked-panel)";
        probe.style.backgroundColor = "var(--theme-page)";
        document.body.append(probe);
        const result = { connected: root.hasAttribute("data-live-connected"), root: getComputedStyle(root).backgroundColor,
          body: getComputedStyle(document.body).backgroundColor, panel: getComputedStyle(probe).color, page: getComputedStyle(probe).backgroundColor };
        probe.remove();
        return result;
      });
      assert.equal(colors.connected, connected, `${engine} ${scheme}: root follows the live surface`);
      assert.equal(colors.body, colors.page, `${engine} ${scheme}: body stays page-colored`);
      assert.equal(colors.root, connected ? colors.panel : colors.body, `${engine} ${scheme}: root color`);
    };
    await check(false, "dark");
    await check(false, "light");
    await page.locator("#code").fill("123456");
    await surface.waitFor();
    await check(true, "light");
    await check(true, "dark");
    await peer.close({ code: 4001 });
    await surface.waitFor({ state: "hidden" });
    await check(false, "dark");
    await check(false, "light");
    console.log(`${engine}: connection and system theme set the root canvas without repainting the body`);
  } finally {
    await page.close();
  }
}
