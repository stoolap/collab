import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";

export async function verifyConnection(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  for (const colorScheme of ["light", "dark"]) {
    const fullSize = { width: 1000, height: 800 };
    const page = await browser.newPage({ viewport: fullSize, colorScheme });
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
      let fullSizeBrandTop;
      const capture = async name => {
        const sizes = await page.evaluate(() => {
          const card = document.querySelector(".connection-card");
          const brand = card.querySelector(".connection-brand");
          const logo = brand.querySelector(".connection-logo");
          const label = brand.querySelector(".connection-name");
          const title = getComputedStyle(card.querySelector("#connection-title"));
          const rect = element => element.getBoundingClientRect();
          return {
            wide: innerWidth === 1000 && innerHeight === 800, top: rect(brand).top, width: rect(card).width === Math.min(480, innerWidth - 2 * parseFloat(getComputedStyle(card.parentElement).paddingLeft)),
            logo: rect(logo).width, name: label.textContent, nameSize: getComputedStyle(label).fontSize, title: [title.fontSize, title.fontWeight],
            accessible: logo.getAttribute("aria-label") === "Collab" && label.getAttribute("aria-hidden") === "true",
            fits: document.documentElement.scrollHeight === innerHeight && document.documentElement.scrollWidth === innerWidth,
          };
        });
        const { wide, top, ...measures } = sizes;
        assert.deepEqual(measures, { width: true, logo: 28, name: "collab", nameSize: "20px", title: ["18px", "600"], accessible: true, fits: true },
          `${name} card and viewport`);
        if (wide) {
          fullSizeBrandTop ??= top;
          assert.equal(top, fullSizeBrandTop, `${name} keeps the same brand position`);
        }
        await page.screenshot({ path: join(shots, `connection-${name}-${colorScheme}.png`) });
      };
      const phone = async name => {
        await page.setViewportSize({ width: 390, height: 720 });
        await capture(`${name}-390`);
        await page.setViewportSize(fullSize);
      };
      const firstDot =page.locator(".connection-logo circle").first();
      const animation = () => firstDot.evaluate(dot => getComputedStyle(dot).animationName);
      assert.equal(await animation(), "connection-bloom");
      await page.locator("#connection .connection-logo").evaluate(logo => {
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
      await page.setViewportSize({ width: 1000, height: 480 });
      await capture("code-short");
      await page.setViewportSize({ width: 360, height: 480 });
      await capture("code-360");
      await phone("code");
      await input.pressSequentially("902");
      await state("checking");
      assert.deepEqual(received, [{ t: "code", code: "417902" }]);
      assert.equal(await page.locator("#connection .connection-logo svg").evaluate(logo => getComputedStyle(logo).animationName), "connection-turn");
      await capture("checking");
      await page.clock.pauseAt(new Date(await page.evaluate(() => Date.now()) + 1000));
      reply({ t: "no", why: "wrong", left: 3 });
      await page.locator("#connection[data-rejecting]").waitFor();
      const fills = await page.locator("#connection .connection-logo circle").evaluateAll(dots => [...new Set(dots.map(dot => getComputedStyle(dot).fill))]);
      assert.deepEqual(fills, [await page.evaluate(() => {
        const probe = document.body.appendChild(document.createElement("i"));
        probe.style.color = "var(--theme-brand)";
        const color = getComputedStyle(probe).color;
        probe.remove();
        return color;
      })], "the mark is whole beside the error");
      await capture("wrong");
      await phone("wrong");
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
      await phone("ended");
      await page.reload();
      await peer.close({ code: 4000 });
      await state("other-tab");
      await fromHistory();
      assert.ok(await page.getByRole("heading", { name: "Open in another tab" }).isVisible());
      await capture("other-tab");
      await phone("other-tab");
      await Promise.all([page.waitForEvent("load"), page.getByRole("button", { name: "Use it here", exact: true }).click()]);
      await state("connecting");

      // Collab Desktop's own page, when the app asks for a new one: only there a page cannot connect again.
      const packaged = "http://tauri.localhost";
      const desktop = await browser.newPage({ viewport: { width: 1000, height: 800 }, colorScheme });
      try {
        await desktop.route(`${packaged}/**`, async route => route.fulfill({ response: await route.fetch({ url: route.request().url().replace(packaged, base) }) }));
        await desktop.addInitScript(() => {
          window.__TAURI_INTERNALS__ = { transformCallback: () => 0, unregisterCallback() {}, invoke: async () => { throw "Reload project page"; } };
        });
        await desktop.goto(`${packaged}/live.html`);
        await desktop.locator('#connection[data-state="reload-page"]').waitFor();
        assert.ok(await desktop.getByRole("heading", { name: "Connection lost" }).isVisible());
        assert.ok(await desktop.locator("#connection-notice").isVisible());
        for (const [name, size] of [["", { width: 1000, height: 800 }], ["-390", { width: 390, height: 720 }]]) {
          await desktop.setViewportSize(size);
          await desktop.screenshot({ path: join(shots, `connection-no-reconnect${name}-${colorScheme}.png`) });
        }
        await Promise.all([desktop.waitForEvent("load"), desktop.getByRole("button", { name: "Reload project page", exact: true }).click()]);
      } finally {
        await desktop.unrouteAll({ behavior: "ignoreErrors" });
        await desktop.close();
      }

      // Collab Desktop's event, sent before the page has loaded and before the group answers.
      const logged = [];
      page.on("console", message => logged.push(message.text()));
      await page.addInitScript(() => addEventListener("DOMContentLoaded", () => {
        for (const detail of ["24681", "246810", "135790"]) dispatchEvent(new CustomEvent("collab-pair", { detail }));
      }));
      await page.reload();
      const sent = received.length;
      reply({ t: "hello", page: "a".repeat(64) });
      await state("checking");
      assert.deepEqual(received.slice(sent), [{ t: "code", code: "246810" }]);
      const kept = await page.evaluate(() => JSON.stringify([location.href, document.title, document.cookie, { ...sessionStorage }, { ...localStorage }, history.state]));
      assert.ok(!kept.includes("246810") && !logged.join().includes("246810"), "the page keeps the code nowhere");
    } finally {
      await page.close();
    }
  }
  console.log("Chromium: a code offered before the page loads is sent once and kept nowhere");
  console.log("Chromium: six connection states share the same brand position; code entry fits at 1000×480 and 360×480 in both themes");
  await verifyStartupHellos(base, browser);
  for (const scheme of ["light", "dark"]) {
    const scene = scheme === "dark" ? "paper-kite-inbox.tsp" : "paper-kite-live.tsp";
    const recording = await readFile(join(corpus, scene));
    await verifyReconnect(base, browser, recording, shots, scheme);
    for (const width of [1000, 390]) await verifyKeepsClosing(base, browser, recording, shots, scheme, width);
  }
  await verifySlowConnection(base, browser, await readFile(join(corpus, "paper-kite-live.tsp")), shots);
  console.log("Chromium: the dropped view stays locked until the new frame restores its scroll; a final close clears the page");
}

async function verifyStartupHellos(base, browser) {
  const page = await browser.newPage();
  const input = [];
  try {
    await page.routeWebSocket("**/live", socket => {
      socket.onMessage(value => {
        if (typeof value !== "string") {
          input.push(value.toString());
          return;
        }
        if (JSON.parse(value).t !== "code") return;
        socket.send(JSON.stringify({ t: "open", key: "b".repeat(64) }));
        const hello = '\x1b_tsp;q;{"q":"hello","v":[1]}\x1b\\';
        socket.send(Buffer.from(hello.repeat(3) + '\x1b_tsp;o;{"id":"start.first-commit","mode":"screen"}\x1b\\'
          + '\x1b_tsp;f;{"sf":"start.first-commit","s":1,"ops":[]}\x1b\\'));
      });
      socket.send(JSON.stringify({ t: "hello", page: "a".repeat(64) }));
    });
    await page.goto(`${base}/live.html`);
    await page.locator("#code").fill("123456");
    for (let n = 0; n < 100 && !input.some(value => value.includes('"ev":"ack"')); n++) await new Promise(resolve => setTimeout(resolve, 20));
    assert.ok(input.some(value => value.includes('"ev":"ack"')), "the page drew a frame after the queries");
    assert.equal(input.filter(value => value.startsWith('\x1b_tsp;r;{"r":"hello"')).length, 3,
      "the offer, then the two later queries; the initial session's duplicate is skipped");
  } finally { await page.close(); }
}

async function verifySlowConnection(base, browser, recording, shots) {
  for (const [width, colorScheme, latency] of [[1000, "light", 640], [1000, "dark", 640], [390, "light", 640], [390, "dark", 1600]]) {
    const page = await browser.newPage({ viewport: { width, height: 700 }, colorScheme, reducedMotion: "reduce" });
    const probes = [], outgoing = [];
    const clock = new Date("2025-01-01T00:00:00Z");
    try {
      page.setDefaultTimeout(5000);
      await page.clock.install({ time: clock });
      await page.clock.pauseAt(new Date(clock.getTime() + 1000));
      await page.addInitScript(() => {
        window.imageWorkers = 0;
        window.Worker = class extends Worker {
          constructor(url, options) {
            super(url, options);
            if (String(url).includes("attachment-worker")) window.imageWorkers++;
          }
        };
      });
      let peer;
      await page.routeWebSocket("**/live", socket => {
        peer ??= socket;
        socket.onMessage(data => {
          if (typeof data !== "string") return outgoing.push(data.toString());
          const message = JSON.parse(data);
          if (message.t === "latency") probes.push(data);
          if (message.t === "code") {
            socket.send(JSON.stringify({ t: "open", key: "b".repeat(64), latency: true,
              attachment: { token: "a".repeat(64), max_bytes: 10240 } }));
            socket.send(recording);
          }
        });
        socket.send(JSON.stringify({ t: "hello", page: "c".repeat(64), attachments: true }));
      });
      await page.goto(`${base}/live.html`);
      await page.locator("#code").fill("123456");
      const composer = page.locator('[data-id="dock.line.ed"]');
      await composer.waitFor();
      await page.clock.runFor(100);
      await composer.click();
      const reader = page.locator(".cb-reader");
      const rail = reader.locator(".cb-rail");
      const wide = width === 1000;
      const slot = reader.locator(".cb-connection-slot");
      const card = page.locator("#slow-connection");
      const connection = name => reader.getByRole("button", { name, exact: true });
      const restart = "dock.line.bar.extras.restart";
      const frame = (s, op) => peer.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: "s1", s, ops: [op] })}\x1b\\`));
      const toggleRail = name => rail.getByRole("button", { name }).click();
      const layout = () => Promise.all([composer.boundingBox(), reader.locator(".cb-main-viewport").boundingBox(),
        rail.locator(".cb-rail-bottom").boundingBox()]);
      const neighbors = () => slot.evaluate(element => {
        const group = element.parentElement;
        const at = item => { const { x, y, width, height } = item.getBoundingClientRect(); return [x, y, width, height]; };
        const controls = [...group.children].filter(child => child !== element);
        return { slot: at(element), help: at(element.nextElementSibling), controls: controls.map(at) };
      });
      const reply = async ms => {
        for (let n = 0; n < 30 && !probes.length; n++) await new Promise(resolve => setTimeout(resolve, 10));
        assert.equal(probes.length, 1, "only one probe is pending");
        await page.clock.runFor(ms);
        peer.send(probes.shift());
        await page.clock.runFor(1);
      };
      // Use the clock, not a live server, for the link readings.
      await reply(1);
      let idle;
      if (wide) {
        frame(2, ["add", restart, "dock.line.bar.extras", null, { id: restart, k: "seg",
          p: { icon: "repeat", tone: "success", text: "New build: /restart" } }]);
        const row = rail.locator(`[data-id="${restart}"]`);
        await row.waitFor();
        const checkGap = () => row.evaluate(element => {
          const divider = element.closest(".cb-rail").querySelector(".cb-rail-bottom");
          const gap = () => divider.getBoundingClientRect().top - element.getBoundingClientRect().bottom;
          const actual = gap();
          // Take the connection switch out of layout for the reference measurement.
          const slot = element.parentElement.querySelector(".cb-connection-slot, .cb-connection-row");
          if (slot) slot.style.display = "none";
          const withoutSwitch = gap();
          slot?.style.removeProperty("display");
          return { actual, withoutSwitch };
        });
        const verifyGap = async state => {
          const { actual, withoutSwitch } = await checkGap();
          assert.equal(actual, withoutSwitch, `good link: no extra gap in the ${state} rail`);
        };
        await verifyGap("collapsed");
        await toggleRail("Expand toolbar");
        await verifyGap("expanded");
        await composer.click();
        idle = await layout();
        await page.screenshot({ path: join(shots, `good-rail-${colorScheme}.png`) });
      } else {
        await slot.waitFor();
        idle = await neighbors();
        assert.equal(idle.slot[2], 36);
        assert.ok(idle.help[2] > 0, "Help stays visible beside the slot");
        assert.equal(await slot.locator("button").count(), 0);
      }
      assert.equal(await card.isVisible(), false);
      const imageWorkers = () => page.evaluate(() => window.imageWorkers);
      assert.equal(await imageWorkers(), 0, "a good link does not start the image worker");
      await page.clock.fastForward(30_000);
      await reply(latency);
      await page.clock.fastForward(2000);
      await reply(latency);
      assert.equal(await imageWorkers(), 0, "two high samples are not a measured slow link");
      if (width === 1000 && colorScheme === "dark") {
        const id = "test.centered";
        const centered = reader.locator(`[data-id="${id}"]`);
        frame(3, ["add", id, "main", null, { id, k: "col", p: { role: "collab.setup.dialog" },
          c: [{ id: `${id}.label`, k: "text", p: { text: "Another card" } }] }]);
        await centered.waitFor();
        await page.clock.fastForward(2000);
        await reply(latency);
        await connection("Slow connection · 640 ms").waitFor();
        assert.equal(await card.isVisible(), false, "a centered card takes precedence");
        frame(4, ["del", id]);
        await centered.waitFor({ state: "detached" });
        for (let n = 0; n < 6; n++) {
          await page.clock.fastForward(2000);
          await reply(1);
        }
        await connection("Slow connection · 640 ms").waitFor({ state: "detached" });
        assert.deepEqual(await layout(), idle, "recovery leaves the conversation, composer and divider fixed");
        await page.clock.fastForward(30_000);
        await reply(latency);
        await page.clock.fastForward(2000);
        await reply(latency);
      }
      await page.clock.fastForward(2000);
      await reply(latency);
      await card.waitFor();
      assert.equal(await imageWorkers(), 1, "a measured slow link starts one image worker");
      const level = latency > 1000 ? "very-slow" : "slow";
      const label = `${level === "slow" ? "Slow" : "Very slow"} connection · ${latency} ms`;
      const icon = connection(label);
      await icon.waitFor();
      assert.equal(await icon.getAttribute("title"), label);
      if (wide) {
        assert.equal(await icon.locator(".cb-rail-label").innerText(), label);
        assert.deepEqual(await layout(), idle, "adding a status row leaves the conversation, composer and divider fixed");
      } else {
        assert.deepEqual(await neighbors(), idle, `the connection slot keeps adjacent controls fixed at ${width}px`);
      }
      const [{ y, height }, permission, flow, dock] = await Promise.all([card.boundingBox(), reader.locator(".cb-decision-card").boundingBox(),
        reader.locator(".cb-main-viewport").boundingBox(), reader.locator(".cb-dock").boundingBox()]);
      assert.ok(y + height <= permission.y, `the card clears the permission at ${width}px`);
      assert.ok(Math.abs(y + height / 2 - (flow.y + dock.y) / 2) <= 1, `the card is centered above the dock at ${width}px`);
      assert.equal(await card.getAttribute("role"), "status");
      assert.equal(await page.locator("#surface").evaluate(element => element.inert), false);
      assert.equal(await reader.locator("textarea.cb-ime:focus").count(), 1);
      assert.equal(await composer.locator(".cb-caret").count(), 1);
      await page.screenshot({ path: join(shots, `${level}-${width}-${colorScheme}.png`) });

      if (width === 1000 && colorScheme === "light") {
        await page.keyboard.type("A note");
        await page.keyboard.press("Enter");
        await page.keyboard.press("Escape");
        await page.clock.runFor(20);
        assert.ok(outgoing.join("").endsWith("A note\r\x1b[27u"), "the composer sends the typed text, Enter and Esc to the program");
        assert.equal(await card.isVisible(), true, "keys do not dismiss the card");
        await page.clock.fastForward(5000);
        await card.waitFor({ state: "hidden" });
        await icon.click();
        await card.waitFor();
        assert.equal(await reader.locator("textarea.cb-ime:focus").count(), 1, "the icon does not take pointer focus");
        await page.screenshot({ path: join(shots, "card-from-icon-1000-light.png") });
        await card.click();
        await card.waitFor({ state: "hidden" });
        assert.equal(await reader.locator("textarea.cb-ime:focus").count(), 1, "the card does not take pointer focus");
        await icon.click();
        await card.waitFor();
        await page.route("**/attachment", () => {});
        await composer.evaluate(async element => {
          const canvas = document.createElement("canvas");
          canvas.width = canvas.height = 1;
          const image = await new Promise(resolve => canvas.toBlob(resolve));
          const dataTransfer = new DataTransfer();
          dataTransfer.items.add(new File([image], "Fixture.png", { type: "image/png" }));
          element.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer }));
        });
        await page.clock.runFor(270);
        const upload = page.locator("#upload-card");
        await upload.waitFor();
        assert.equal(await card.isVisible(), false, "the upload card takes precedence over the slow notice");
        await icon.click();
        assert.equal(await card.isVisible(), false, "the icon cannot open the slow notice over the upload card");
      }
      if (wide) {
        await toggleRail("Collapse toolbar");
        assert.equal(await icon.locator(".cb-rail-label").isVisible(), false);
        await page.screenshot({ path: join(shots, `slow-rail-collapsed-${colorScheme}.png`) });
        await toggleRail("Expand toolbar");
        await peer.close({ code: 4002 });
        await page.locator("#reconnect").waitFor();
        await page.locator("#upload-card").waitFor({ state: "hidden" });
        await card.waitFor({ state: "hidden" });
        const lost = connection("Connection lost");
        await lost.waitFor();
        assert.equal(await lost.locator(".cb-rail-label").innerText(), "Connection lost");
        await page.screenshot({ path: join(shots, `lost-rail-${colorScheme}.png`), animations: "disabled" });
      }
    } finally { await page.close(); }
  }
  console.log("Chromium: a good link leaves no rail gap; link changes keep the conversation, composer and phone controls fixed");
}

export async function verifyPairedTitle(base, browser) {
  const address = "https://titles.test";
  const key = "a".repeat(64), nonce = "b".repeat(64), version = "c".repeat(64);
  const folder = "dock.line.bar.extras.folder";
  const frame = (s, ops) => Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: "title", s, ops })}\x1b\\`);
  const project = 'Kite "<one>" & Co';
  const initial = name => Buffer.concat([
    Buffer.from('\x1b_tsp;o;{"id":"title","mode":"inline"}\x1b\\'),
    frame(1, [
      ["add", "main", "title", null, { id: "main", k: "col", c: [{ id: "main.message", k: "text", p: { text: "Live stream" } }] }],
      ["add", "dock", "title", null, { id: "dock", k: "col", c: [{ id: "dock.line.bar.extras", k: "status", c: [
        { id: folder, k: "seg", p: { role: "collab.project-folder", text: "/private/kite", ...(name && { project: name }) } },
      ] }] }],
    ]),
  ]);
  const page = await browser.newPage({ viewport: { width: 390, height: 720 } });
  const peers = [];
  try {
    await page.route(`${address}/**`, async route => {
      const url = new URL(route.request().url());
      await route.fulfill({ response: await route.fetch({ url: new URL(url.pathname + url.search, base).href }) });
    });
    await page.routeWebSocket(/\/live$/, socket => {
      peers.push(socket);
      const reply = message => socket.send(JSON.stringify(message));
      socket.onMessage(value => {
        if (typeof value !== "string") return;
        const message = JSON.parse(value);
        if (message.t === "code") {
          reply({ t: "open", key });
          socket.send(initial());
        } else if (message.t === "resume") {
          const mac = createHmac("sha256", Buffer.from(key, "hex")).update("collab-web.1 server\0")
            .update(Buffer.from(message.c + nonce, "hex")).update(new URL(address).host).update(Buffer.from(version, "hex")).digest("hex");
          reply({ t: "proof", s: nonce, mac });
        } else if (message.t === "answer") {
          reply({ t: "open" });
        }
      });
      reply({ t: "hello", page: version });
    });
    await page.goto(`${address}/live.html`);
    await page.locator('#connection[data-state="code"]').waitFor();
    assert.equal(await page.title(), "collab", "the proxy does not name an unpaired tab");
    await page.evaluate(() => {
      window.titleWrites = 0;
      new MutationObserver(records => { window.titleWrites += records.length; })
        .observe(document.querySelector("title"), { childList: true, characterData: true, subtree: true });
    });
    await page.locator("#code").fill("123456");
    const message = page.locator('[data-id="main.message"]');
    await message.waitFor();
    assert.equal(await page.title(), "collab", "a paired tab without a project keeps the generic name");
    await page.evaluate(() => {
      window.waitMarks = [];
      addEventListener("collab-waiting", event => window.waitMarks.push(event.detail));
    });
    const status = (peer, waiting) => peer.send(Buffer.from(`\x1b]7501;state=idle:working=0${waiting === undefined ? "" : `:waiting=${waiting}`}\x1b\\`));
    status(peers[0]); // An old remote sends no count.
    status(peers[0], 3);
    status(peers[0], 3);
    peers[0].send(frame(2, [["set", folder, { project }]]));
    await page.waitForFunction(name => document.title === `${name} · collab`, project);
    peers[0].send(frame(3, [["set", folder, { project, text: "Same project" }], ["set", "main.message", { text: "Updated" }]]));
    await page.getByText("Updated", { exact: true }).waitFor();
    assert.deepEqual(await page.evaluate(() => window.waitMarks), [3]);
    assert.equal(await page.evaluate(() => typeof window.__collabRequest), "undefined", "a browser or an older app has no count bridge");
    assert.equal(page.url(), `${address}/live.html`, "a plain browser does not navigate to a notice request");
    assert.equal(await page.evaluate(() => window.titleWrites), 1, "a frame with the same name does not write the title");
    assert.equal(await page.locator('meta[name="apple-mobile-web-app-title"]').getAttribute("content"), "collab");
    await peers[0].close({ code: 4002 });
    await page.locator("#reconnect").waitFor();
    assert.deepEqual(await page.evaluate(() => window.waitMarks), [3, 0]);
    assert.equal(await page.title(), `${project} · collab`);
    await page.locator(".live-view[data-staging]").waitFor({ state: "attached" });
    peers[1].send(initial(project));
    await page.locator("#reconnect").waitFor({ state: "hidden" });
    status(peers[1], 3);
    await page.waitForFunction(() => window.waitMarks.join() === "3,0,3");
    assert.equal(await page.evaluate(() => window.titleWrites), 1, "reconnect with the same name does not write the title");
    const renamed = "New Kite";
    peers[1].send(frame(2, [["set", folder, { project: renamed }]]));
    await page.waitForFunction(name => document.title === `${name} · collab`, renamed);
    assert.equal(await page.evaluate(() => window.titleWrites), 2, "a different name writes the title once");
    const given = 'Paper "</title>" Kite';
    peers[1].send(frame(3, [["set", folder, { name: given }]]));
    await page.waitForFunction(name => document.title === `${name} · collab`, given);
    assert.equal(await page.locator(`[data-id="${folder}"]`).textContent(), "/private/kite", "the row keeps the folder");
    peers[1].send(frame(4, [["set", folder, { name: null }]]));
    await page.waitForFunction(name => document.title === `${name} · collab`, renamed);
    await peers[1].close({ code: 4001 });
    await page.locator('#connection[data-state="ended"]').waitFor();
    assert.equal(await page.title(), `${renamed} · collab`, "the disconnected tab retains its known title");

    // On loopback the served title can be right already, but it must follow /rename as well.
    await page.goto(new URL("/live.html", base).href);
    await page.locator("#code").fill("123456");
    await message.waitFor();
    peers.at(-1).send(frame(2, [["set", folder, { project, name: given }]]));
    await page.waitForFunction(name => document.title === `${name} · collab`, given);

    // Collab Desktop ends the page's retries after its SSH connection ended, and the view stays to copy from.
    await page.goto(`${address}/live.html`);
    await page.locator("#code").fill("123456");
    await message.waitFor();
    await peers.at(-1).close({ code: 4002 });
    await page.locator("#reconnect").waitFor();
    await page.locator(".live-view[data-staging]").waitFor({ state: "attached" });
    await page.evaluate(() => dispatchEvent(new Event("collab-lost")));
    await page.locator("#reconnect").waitFor({ state: "hidden" });
    const tried = peers.length;
    assert.deepEqual(await page.evaluate(() => [document.querySelector("#surface").inert, document.querySelectorAll(".live-view").length]), [false, 1]);
    await page.evaluate(() => dispatchEvent(new PageTransitionEvent("pageshow")));
    await page.waitForTimeout(2500); // The longest pause between two retries is 2 s.
    assert.equal(peers.length, tried, "the page does not connect again");
    assert.ok(await message.isVisible());

    // The page's own question comes only with a real navigation after a real key or click: a test event has another listener order.
    const asked = [];
    page.on("dialog", dialog => { asked.push(dialog.type()); return dialog.dismiss(); });
    await page.evaluate(() => addEventListener("beforeunload", event => event.preventDefault()));
    await page.keyboard.press("a");
    const go = silent => page.evaluate(async silent => {
      const { withoutAsking } = await import("/src/pages/connection.ts");
      const open = () => { location.href = "collab-reconnect://group/"; };
      setTimeout(() => silent ? withoutAsking(open) : open());
    }, silent);
    await go(true);
    await page.waitForTimeout(500);
    assert.deepEqual(asked, [], "Reconnect beside unsaved text asks nothing");
    await Promise.all([page.waitForEvent("dialog"), go(false)]);
    assert.deepEqual(asked, ["beforeunload"], "a navigation right after it asks");
  } finally {
    await page.close();
  }
  console.log("Chromium: the HTTPS tab takes its project name only after pairing and keeps it across reconnect and close; every tab follows /rename");
  console.log("Chromium: Reconnect beside unsaved text opens no leave question, and the next navigation does");
}

/** The group opens every connection and closes it at once; the last one stays. */
async function verifyKeepsClosing(base, browser, recording, shots, colorScheme, width) {
  const page = await browser.newPage({ viewport: { width, height: 720 }, colorScheme, reducedMotion: "reduce" });
  const key = "a".repeat(64), nonce = "b".repeat(64), version = "c".repeat(64);
  const checkLost = width === 1000 && colorScheme === "light";
  let last, opened = 0, stays = false;
  try {
    page.setDefaultTimeout(8000);
    await page.clock.install();
    await page.routeWebSocket("**/live", socket => {
      last = socket;
      const reply = data => socket.send(JSON.stringify(data));
      socket.onMessage(data => {
        if (typeof data !== "string") return;
        const message = JSON.parse(data);
        if (message.t === "code") {
          reply({ t: "open", key, ...(checkLost && { latency: true }) });
          socket.send(recording);
        } else if (message.t === "resume") {
          const mac = createHmac("sha256", Buffer.from(key, "hex")).update("collab-web.1 server\0")
            .update(Buffer.from(message.c + nonce, "hex")).update(new URL(base).host).update(Buffer.from(version, "hex")).digest("hex");
          reply({ t: "proof", s: nonce, mac });
        } else if (message.t === "answer") {
          reply({ t: "open", ...(checkLost && { latency: true }) });
          opened++;
          if (!stays) void socket.close({ code: 4005 });
        }
      });
      reply({ t: "hello", page: version });
    });
    await page.goto(`${base}/live.html`);
    await page.locator("#code").fill("123456");
    await page.locator("#surface .cb-main-viewport").first().waitFor();
    const reconnect = page.locator("#reconnect"), title = page.locator("#reconnect-title"), notice = page.locator("#reconnect-notice");
    await last.close({ code: 4005 });
    await reconnect.waitFor();
    assert.equal(await title.innerText(), "Connection lost");
    assert.equal(await notice.isVisible(), false);
    await page.waitForFunction(() => getComputedStyle(document.querySelector("#reconnect")).opacity === "1");
    await page.screenshot({ path: join(shots, `connection-lost-${width}-${colorScheme}.png`) });
    await notice.waitFor();
    assert.equal(opened, 2, "the first connection and two retries were short");
    if (checkLost) await page.getByRole("button", { name: "Connection lost", exact: true }).waitFor();
    assert.equal(await notice.locator("b").innerText(), "The connection keeps closing.");
    assert.equal(await notice.locator("span").innerText(), "The group answers, but the connection closes again after a few seconds. A slow or unstable network can cause this.");
    const { left, right, clipped } = await reconnect.evaluate(el => {
      const { left, right } = el.getBoundingClientRect();
      return { left, right, clipped: el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight };
    });
    assert.ok(left >= 8 && right <= width - 8 && !clipped, `the message fits at ${width} px: ${left} to ${right}`);
    await page.screenshot({ path: join(shots, `connection-keeps-closing-${width}-${colorScheme}.png`) });
    stays = true;
    const before = opened;
    for (let tries = 0; opened === before && tries < 50; tries++) await page.waitForTimeout(100);
    assert.equal(opened, before + 1);
    await page.clock.runFor(10_000);
    // A connection that stays open takes the message away.
    await notice.waitFor({ state: "hidden" });
    last.send(recording);
    await reconnect.waitFor({ state: "hidden" });
  } finally {
    await page.close();
  }
}

async function verifyReconnect(base, browser, recording, shots, colorScheme) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 720 }, colorScheme, reducedMotion: "reduce" });
  const key = "a".repeat(64), nonce = "b".repeat(64), version = "c".repeat(64);
  const peers = [];
  const outgoing = [];
  let resumed = 0;
  try {
    page.setDefaultTimeout(5000);
    const faults = [];
    page.on("pageerror", error => faults.push(error.message));
    await page.addInitScript(() => {
      window.barEvents = [];
      window.addEventListener("member-bar", event => window.barEvents.push(event.detail));
      window.workingEvents = [];
      window.addEventListener("collab-working", event => window.workingEvents.push(event.detail));
    });
    const report = fields => `\x1b]7501;${fields}\x1b\\`;
    const workingEvents = () => page.evaluate(() => window.workingEvents);
    await page.routeWebSocket("**/live", socket => {
      peers.push(socket);
      const reply = data => socket.send(JSON.stringify(data));
      socket.onMessage(data => {
        if (typeof data !== "string") { outgoing.push(data.toString()); return; }
        const message = JSON.parse(data);
        if (message.t === "code") {
          reply({ t: "open", key });
          // An older group never has the field. Even its "working" state sends no event.
          socket.send(Buffer.from(report("state=working")));
          socket.send(recording);
        } else if (message.t === "resume") {
          if (peers.length > 3) return;
          const mac = createHmac("sha256", Buffer.from(key, "hex")).update("collab-web.1 server\0")
            .update(Buffer.from(message.c + nonce, "hex")).update(new URL(base).host).update(Buffer.from(version, "hex")).digest("hex");
          reply({ t: "proof", s: nonce, mac });
        } else if (message.t === "answer") {
          reply({ t: "open" });
          resumed++;
        }
      });
      reply({ t: "hello", page: version });
    });
    await page.goto(`${base}/live.html`);
    await page.locator("#code").fill("123456");
    const surface = page.locator("#surface");
    const reader = surface.locator(".cb-reader[data-mode=inline]");
    const viewport = reader.locator(".cb-main-viewport");
    const reconnect = page.locator("#reconnect");
    await viewport.waitFor();
    assert.deepEqual(await workingEvents(), []);
    peers[0].send(Buffer.from(report("state=idle:working=0") +
      report("state=idle:working=1").repeat(32) + report("state=done") + report("state=idle")));
    await page.waitForFunction(() => window.workingEvents.includes(true));
    if (colorScheme === "dark") await reader.locator('[data-id="layer.inbox"]').waitFor();
    const point = await viewport.boundingBox();
    await page.mouse.move(point.x + point.width / 2, point.y + 110);
    await page.mouse.wheel(0, -120);
    await reader.locator(".cb-main-viewport:not([data-following])").waitFor();
    const scroll = () => viewport.evaluate(pane => pane.scrollTop);
    // Rebuilt offscreen cards may use intrinsic placeholder heights. Measure the visible row, not the distance to the start.
    const readingPosition = () => viewport.evaluate(pane => {
      const bounds = pane.getBoundingClientRect();
      for (const row of pane.querySelectorAll(".cb-main > [data-id]")) {
        const rect = row.getBoundingClientRect();
        if (rect.height && rect.bottom > bounds.top && rect.top < bounds.bottom) {
          return { row: row.dataset.id, offset: rect.top - bounds.top };
        }
      }
      return null;
    });
    const reading = await scroll();
    assert.ok(reading > 0, "the scene can scroll in both directions");
    const anchor = await readingPosition();
    assert.ok(anchor, "the scene has a visible conversation row");
    const checkReadingPosition = async attempt => {
      const restored = await readingPosition();
      assert.equal(restored?.row, anchor.row, `${colorScheme}: retry ${attempt} restores the visible row`);
      assert.ok(Math.abs(restored.offset - anchor.offset) <= 1,
        `${colorScheme}: retry ${attempt} restores the row offset (${restored.offset}px, expected ${anchor.offset}px)`);
    };
    const old = await viewport.elementHandle();
    await reader.locator('[data-composer-part="composer"] .cb-editor').click();
    await page.keyboard.press("Shift");
    await reader.locator("textarea.cb-ime:focus-visible").waitFor({ state: "attached" });
    await peers[0].close({ code: 4002 });
    await reconnect.waitFor();
    assert.deepEqual(await workingEvents(), [false, true, false]);
    assert.ok(await reconnect.evaluate(el => el.matches(":focus-visible")), "the modal has keyboard-visible focus");
    assert.equal(await reconnect.getByRole("status").innerText(), "Connection lost");
    assert.equal(await surface.evaluate(el => el.inert), true);
    await page.locator("#reconnect-time").filter({ hasText: "0:01" }).waitFor();
    assert.equal(resumed, 1, "the retry has authenticated but has not yet sent its first frame");
    assert.equal(await old.evaluate(el => el.isConnected), true);
    assert.equal(await reconnect.locator("svg").evaluate(logo => getComputedStyle(logo).width), "20px");
    assert.equal(await reconnect.evaluate(el => getComputedStyle(el).width), "480px");
    assert.equal(await reconnect.locator(".connection-name").count(), 0);
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await reconnect.locator(".connection-logo").evaluate(logo => {
      for (const animation of logo.getAnimations({ subtree: true })) {
        animation.pause();
        animation.currentTime = 450;
      }
    });
    await page.screenshot({ path: join(shots, `connection-retrying-${colorScheme}.png`) });
    await page.emulateMedia({ reducedMotion: "reduce" });
    const outline = () => reconnect.evaluate(el => getComputedStyle(el).outlineStyle);
    assert.equal(await outline(), "none", "the status shows no keyboard focus outline");
    await viewport.evaluate(el => el.focus());
    await page.keyboard.press("Tab");
    await page.keyboard.press("Escape");
    await page.keyboard.press("a");
    await page.mouse.click(point.x + 20, point.y + 100);
    await page.mouse.wheel(0, -100);
    assert.equal(await outline(), "none", "the status shows no pointer focus outline");
    assert.equal(await old.evaluate(el => el.getRootNode().activeElement), null);
    assert.equal(await scroll(), reading);
    assert.equal(outgoing.some(packet => packet === "a"), false);
    assert.equal(await reconnect.isVisible(), true);

    peers[1].send(Buffer.concat([Buffer.from(report("state=idle:working=1")), recording]));
    await reconnect.waitFor({ state: "hidden" });
    assert.deepEqual(await workingEvents(), [false, true, false, true]);
    assert.equal(await surface.evaluate(el => el.inert), false);
    assert.equal(await old.evaluate(el => el.isConnected), false);
    await checkReadingPosition(1);
    // A local modal stays in its own top layer until the replacement frame arrives.
    await viewport.evaluate(el => {
      const modal = document.createElement("dialog");
      const button = document.createElement("button");
      button.textContent = "Local dialog action";
      el.getRootNode().append(modal);
      modal.append(button);
      modal.showModal();
    });
    const offer = page.locator("#offer");
    await offer.evaluate(el => { el.hidden = false; });
    await peers[1].close({ code: 4002 });
    await reconnect.waitFor();
    assert.equal(await offer.evaluate(el => el.inert), true);
    const localModal = page.locator(".live-view dialog");
    assert.equal(await localModal.evaluate(el => el.open), true);
    await localModal.getByText("Local dialog action").evaluate(el => el.focus());
    assert.equal(await localModal.evaluate(el => el.contains(el.getRootNode().activeElement)), false);
    assert.equal(await reconnect.evaluate(el => {
      const { x, y, width, height } = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(x + width / 2, y + height / 2));
    }), true, "the retry capsule is above the local modal");
    await page.locator(".live-view[data-staging]").waitFor({ state: "attached" });
    assert.equal(resumed, 2);
    peers[2].send(recording);
    await reconnect.waitFor({ state: "hidden" });
    assert.equal(await localModal.count(), 0);
    assert.equal(await surface.locator(".live-view").count(), 1, "each retry discards the prior view");
    await checkReadingPosition(2);
    // The view that closed had the focus in no field. The keys go to the message box, not to the page.
    assert.equal(await viewport.evaluate(el => el.getRootNode().activeElement?.className), "cb-ime",
      "the message box has the focus after a retry");
    await peers[2].close({ code: 4002 });
    await reconnect.waitFor();
    await page.waitForFunction(() => document.querySelector("#reconnect-time").textContent === "0:01");
    const rejected = colorScheme === "dark";
    await peers[3].close({ code: rejected ? 4004 : 4001 });
    await page.getByRole("heading", { name: rejected ? "Your group is not at this address" : "The group has ended" }).waitFor();
    assert.equal(await reconnect.isVisible(), false);
    assert.equal(await surface.isVisible(), false);
    assert.equal(await reader.count(), 0);
    assert.equal(await offer.isVisible(), false);
    // One change when each connection ends and one when the next view is there. A desktop window moves the page as often.
    assert.deepEqual(await page.evaluate(() => window.barEvents), [true, false, true, false, true, false]);
    assert.deepEqual(faults, []);
  } finally {
    await page.close();
  }
}
