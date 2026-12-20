import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";

export async function verifyConnection(base, browser, shots) {
  await mkdir(shots, { recursive: true });
  for (const colorScheme of ["light", "dark"]) {
    const page = await browser.newPage({ viewport: { width: 720, height: 480 }, colorScheme });
    try {
      await page.clock.install();
      let peer;
      const received = [];
      const reply = value => peer.send(JSON.stringify(value));
      await page.routeWebSocket("**/live", socket => {
        peer = socket;
        socket.onMessage(value => received.push(JSON.parse(value)));
      });
      const url = `${base}/live.html`;
      await page.goto(url);
      await page.waitForFunction(() => document.querySelector(".connection-logo circle").style.length > 0);
      const state = name => page.locator(`#connection[data-state="${name}"]`).waitFor();
      const fromHistory = () => page.evaluate(() => {
        for (const type of ["pagehide", "pageshow"]) dispatchEvent(new PageTransitionEvent(type, { persisted: true }));
      });
      const capture = async name => {
        assert.ok(await page.evaluate(() => document.documentElement.scrollHeight === innerHeight &&
          document.documentElement.scrollWidth === innerWidth), `${name} fits the viewport`);
        await page.screenshot({ path: join(shots, `connection-${name}-${colorScheme}.png`) });
      };
      const firstDot = page.locator(".connection-logo circle").first();
      const animation = () => firstDot.evaluate(dot => getComputedStyle(dot).animationName);
      assert.equal(await animation(), "connection-bloom");
      await page.locator(".connection-logo").evaluate(logo => {
        for (const animation of logo.getAnimations({ subtree: true })) {
          animation.pause();
          animation.currentTime = 450;
        }
      });
      await capture("connecting");
      await page.emulateMedia({ reducedMotion: "reduce" });
      assert.equal(await animation(), "none");
      await page.emulateMedia({ reducedMotion: "no-preference" });

      reply({ t: "hello", page: "a".repeat(64) });
      await state("code");
      const input = page.locator("#code");
      await input.pressSequentially("417");
      await capture("code");
      await page.setViewportSize({ width: 360, height: 480 });
      await capture("code-360");
      // All remaining states also fit in a short, narrow window.
      await input.pressSequentially("902");
      await state("checking");
      assert.deepEqual(received, [{ t: "code", code: "417902" }]);
      assert.equal(await page.locator(".connection-logo svg").evaluate(logo => getComputedStyle(logo).animationName), "connection-turn");
      await capture("checking");
      await page.clock.pauseAt(new Date(await page.evaluate(() => Date.now()) + 1000));
      reply({ t: "no", why: "wrong", left: 3 });
      await page.locator("#connection[data-rejecting]").waitFor();
      await capture("wrong");
      await page.clock.runFor(600);
      assert.equal(await input.inputValue(), "");
      assert.equal(await input.evaluate(element => element === document.activeElement), true);
      await page.clock.resume();
      // Enter submits a complete value even when it was set without an input event.
      await input.evaluate(element => { element.value = "123456"; });
      await input.press("Enter");
      await state("checking");
      assert.deepEqual(received.at(-1), { t: "code", code: "123456" });
      await peer.close({ code: 4001 });
      await state("ended");
      await fromHistory();
      assert.ok(await page.getByRole("heading", { name: "The group has ended" }).isVisible());
      await capture("ended");
      await page.reload();
      await peer.close({ code: 4000 });
      await state("other-tab");
      await fromHistory();
      assert.ok(await page.getByRole("heading", { name: "This group is open in another tab" }).isVisible());
      await capture("other-tab");
      await Promise.all([page.waitForEvent("load"), page.getByRole("button", { name: "Use it here", exact: true }).click()]);
      await state("connecting");
    } finally {
      await page.close();
    }
  }
  console.log("Chromium: connection states, reduced motion, code entry, retry button and 360×480 layout passed in both themes");
}
