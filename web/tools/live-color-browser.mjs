import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";

export async function verifyLiveColors(base, engine, browser, shots) {
  const page = await browser.newPage({ viewport: { width: 1470, height: 820 }, colorScheme: "light", reducedMotion: "reduce" });
  try {
    // The Linux engines report their normal vendors. Give each the macOS platform.
    await page.addInitScript(() => Object.defineProperty(navigator, "platform", { value: "MacIntel" }));
    await page.route("**/files", route => route.fulfill({ json: { entries: [], more: 0 } }));
    let peer;
    const key = "a".repeat(64);
    await page.routeWebSocket("**/live", socket => {
      peer = socket;
      socket.onMessage(message => {
        if (message !== '{"t":"code","code":"123456","files":true}') return;
        socket.send(JSON.stringify({ t: "open", key, files: { token: key, max_bytes: 4096 } }));
        const panel = { id: "messages", k: "overlay", p: { side: "right", head: "My messages", size: "sm" },
          c: [{ id: "post", k: "text", p: { text: "The flight checks are ready." } }] };
        const folder = { id: "dock.line.bar.extras.folder", k: "button", p: { role: "collab.project-folder", text: "Project" } };
        const ops = [["add", "main", "s1", null, { id: "main", k: "col" }],
          ["add", "dock", "s1", null, { id: "dock", k: "col", c: [folder] }],
          ["add", "layer", "s1", null, { id: "layer", k: "col", c: [panel] }]];
        const packet = (verb, body) => `\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`;
        socket.send(Buffer.from(packet("o", { id: "s1", mode: "inline" }) + packet("f", { sf: "s1", s: 1, ops })));
      });
      socket.send(JSON.stringify({ t: "hello", page: key, files: true }));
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
        const body = () => getComputedStyle(document.body).backgroundColor;
        const safari = root.hasAttribute("data-desktop-apple-webkit");
        const result = { safari, connected: root.hasAttribute("data-live-connected"), root: getComputedStyle(root).backgroundColor,
          body: body(), surface: getComputedStyle(document.querySelector("#surface")).backgroundColor,
          panel: getComputedStyle(probe).color, page: getComputedStyle(probe).backgroundColor };
        root.removeAttribute("data-desktop-apple-webkit");
        const unadjusted = body();
        if (safari) root.setAttribute("data-desktop-apple-webkit", "");
        probe.remove();
        return { ...result, unadjusted };
      });
      const unadjusted = connected ? colors.panel : colors.page;
      const matched = scheme === "dark" ? "rgb(11, 19, 31)" : "rgb(241, 241, 241)";
      assert.equal(colors.connected, connected, `${engine} ${scheme}: root follows the live surface`);
      assert.equal(colors.safari, engine === "webkit", `${engine}: desktop Apple WebKit detection`);
      assert.equal(colors.body, connected && colors.safari ? matched : unadjusted, `${engine} ${scheme}: body color`);
      assert.equal(colors.unadjusted, unadjusted, `${engine} ${scheme}: body color without desktop Safari detection`);
      assert.equal(colors.root, colors.page, `${engine} ${scheme}: root stays page-colored`);
      assert.equal(colors.surface, colors.page, `${engine} ${scheme}: live surface stays page-colored`);
    };
    await check(false, "dark");
    await check(false, "light");
    await page.locator("#code").fill("123456");
    await surface.waitFor();
    await check(true, "light");
    await check(true, "dark");
    await verifyWindowTrim(page, engine, check, shots);
    if (engine === "webkit" && shots) await captureSafariBody(page, shots);
    await peer.close({ code: 4001 });
    await surface.waitFor({ state: "hidden" });
    await check(false, "dark");
    await check(false, "light");
    console.log(`${engine}: connection and system theme set the body color without repainting the live surface`);
  } finally {
    await page.close();
  }
}

async function verifyWindowTrim(page, engine, check, shots) {
  await page.locator('[data-id="dock.line.bar.extras.folder"]').click();
  const cards = page.locator("[data-beside] > .sf-ov-card");
  await cards.nth(1).waitFor();
  if (shots) await mkdir(shots, { recursive: true });
  for (const scheme of ["light", "dark"]) {
    await page.emulateMedia({ colorScheme: scheme });
    for (const mode of ["tab", "installed"]) {
      const installed = mode === "installed";
      const look = await cards.evaluateAll((cards, installed) => {
        const reader = cards[0].closest(".sf-reader");
        // A headless tab cannot open the OS app window. Enable its media rule in the shadow sheet.
        const sheet = cards[0].getRootNode().querySelector("style").sheet;
        const find = rules => {
          for (const rule of rules) {
            if (rule instanceof CSSMediaRule && /display-mode:|^all$|^not all$/.test(rule.conditionText)) return rule;
            if (rule.cssRules) { const found = find(rule.cssRules); if (found) return found; }
          }
        };
        const trim = find(sheet.cssRules);
        trim.media.mediaText = installed ? "all" : "not all";
        const line = getComputedStyle(reader, "::before");
        return { line: [line.content, line.borderTopWidth], panels: cards.map(card => {
          const left = card.parentElement.classList.contains("side-left");
          const corner = getComputedStyle(card, "::after");
          const backing = getComputedStyle(card, "::before");
          const panel = getComputedStyle(card);
          return [corner.content, backing.content, left ? corner.borderTopLeftRadius : corner.borderTopRightRadius,
            left ? panel.borderRightWidth : panel.borderLeftWidth];
        }) };
      }, installed);
      const paint = installed && engine !== "webkit" ? '""' : "none";
      const panel = [paint, paint, "10px", "1px"];
      assert.deepEqual(look, { line: [installed ? '""' : "none", "1px"], panels: [panel, panel] }, `${engine} ${scheme} ${mode}: window trim`);
      await check(true, scheme);
      if (shots) {
        const shot = label => capture(page, join(shots, `trim-${engine}-${scheme}-${mode}-${label}.png`));
        await shot("after");
        // Restore the former shared trim rule for a before image of the same frame.
        await page.evaluate(() => document.documentElement.removeAttribute("data-desktop-apple-webkit"));
        await shot("before");
        if (engine === "webkit") await page.evaluate(() => document.documentElement.setAttribute("data-desktop-apple-webkit", ""));
      }
    }
  }
}

async function capture(page, path) {
  // Let the engine paint the theme change before capturing the frame.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await page.screenshot({ animations: "disabled", path });
}

async function captureSafariBody(page, shots) {
  for (const width of [1100, 360]) {
    await page.setViewportSize({ width, height: 820 });
    await page.locator('[data-id="messages"] .sf-ov-card').waitFor();
    for (const scheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme: scheme });
      const shot = label => capture(page, join(shots, `safari-body-${width}-${scheme}-${label}.png`));
      await shot("after");
      // Restore only the old body color. Leave Safari's window trim in place.
      await page.evaluate(() => { document.body.style.backgroundColor = "var(--theme-docked-panel)"; });
      await shot("before");
      await page.evaluate(() => document.body.style.removeProperty("background-color"));
    }
  }
}
