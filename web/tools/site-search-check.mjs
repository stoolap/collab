// Check the documentation search on the root build, the /collab build and the plain Jekyll build.
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join } from "node:path";
import { chromium } from "playwright-core";

const [trial, shots] = process.argv.slice(2);
const types = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png" };
const indexPath = "/assets/search-index.json";
let requests = [];
let fail = false;

async function serve(name, prefix) {
  const server = createServer(async (req, res) => {
    const { pathname } = new URL(req.url, "http://site.test");
    requests.push(req.url);
    const path = pathname.endsWith("/") ? `${pathname}index.html` : pathname;
    const read = file => readFile(join(trial, name, file));
    if (path.startsWith(`${prefix}/`) && !(fail && path.endsWith(indexPath))) {
      const data = await read(path.slice(prefix.length)).catch(() => undefined);
      if (data) return res.writeHead(200, { "Content-Type": types[extname(path)] ?? "application/octet-stream" }).end(data);
    }
    res.writeHead(404, { "Content-Type": "text/html" }).end(await read("404.html"));
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  return { server, origin: `http://127.0.0.1:${server.address().port}`, prefix, name };
}

const sites = [await serve("root", ""), await serve("sub", "/collab"), await serve("static", "")];
let browser;
try {
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM });

  // The desktop app's Help topics name the same guides and sections at the same addresses.
  const topics = (await readFile(join(trial, "help-topics.tsv"), "utf8")).trimEnd().split("\n");
  const site = JSON.parse(await readFile(join(trial, "root", indexPath), "utf8"));
  assert.deepEqual(topics, site.map(({ page, heading, url, id }) =>
    `${url.slice(1)}${id && `#${id}`}\t${page}${heading && `: ${heading}`}`), "Make the topics of desktop/src/help.rs equal to the site's index.");

  // The index has the text of each guide as the browser shows it, and no other page.
  for (const { name, origin, prefix } of sites) {
    const index = JSON.parse(await readFile(join(trial, name, indexPath), "utf8"));
    const guides = (await readdir(join(trial, name))).filter(file => file.endsWith(".html") && !["index.html", "404.html"].includes(file));
    assert.deepEqual([...new Set(index.map(entry => entry.url))].sort(), guides.map(file => `${prefix}/${file}`).sort());
    const page = await browser.newPage({ javaScriptEnabled: true });
    for (const url of new Set(index.map(entry => entry.url))) {
      await page.goto(`${origin}${url}`);
      const shown = await page.locator(".document article").evaluate(article => {
        const squeeze = text => text.replace(/\s+/g, " ").trim();
        const sections = [{ id: "", heading: "", text: "" }];
        for (const node of article.childNodes) {
          if (node.nodeName === "H2") sections.push({ id: node.id, heading: squeeze(node.textContent), text: "" });
          else if (node.nodeName !== "H1" && !node.classList?.contains("doc-turn")) sections.at(-1).text += node.textContent;
        }
        return { page: squeeze(article.querySelector("h1").textContent), sections: sections.map(s => ({ ...s, text: squeeze(s.text) })) };
      });
      const entries = index.filter(entry => entry.url === url);
      assert.deepEqual(entries.map(({ id, heading }) => [id, heading]), shown.sections.map(({ id, heading }) => [id, heading]), `${name}: sections of ${url}`);
      for (const [i, { page, id, text }] of entries.entries()) {
        assert.equal(page, shown.page);
        // JavaScript's \s also has the no-break space of an empty table cell.
        assert(text.replace(/\s+/g, " ").trim() === shown.sections[i].text, `${name}: the index of ${url}#${id} is not the text of the page.`);
      }
    }
    await page.close();
  }

  const off = await browser.newPage({ javaScriptEnabled: false });
  for (const path of ["/", "/docker.html", "/404.html"]) {
    await off.goto(`${sites[0].origin}${path}`);
    assert(await off.locator(".search-open").isHidden(), "Without scripts there is no search button.");
    assert(await off.locator(".search").isHidden());
  }
  await off.close();

  for (const { name, origin, prefix } of sites) {
    for (const [width, colorScheme] of [[1440, "light"], [390, "dark"], [1440, "dark"], [390, "light"]]) {
      const page = await browser.newPage({ viewport: { width, height: 900 }, colorScheme, reducedMotion: "reduce" });
      const errors = [];
      const outside = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("request", request => { if (!request.url().startsWith(origin)) outside.push(request.url()); });
      const dialog = page.getByRole("dialog", { name: "Search documentation" });
      const button = page.locator(".search-open");
      const input = page.getByRole("combobox");
      const options = page.getByRole("option");
      const status = page.locator(".search-status");
      const pressShortcut = async () => page.keyboard.press({ "⌘K": "Meta+k", "Ctrl K": "Control+k" }[await button.locator("kbd").textContent()]);
      const shot = async kind => { if (shots && name === "root") await page.screenshot({ path: join(shots, `search-${kind}-${width}-${colorScheme}.png`) }); };

      for (const path of ["/", "/docker.html", "/no/such/page.html"]) {
        requests = [];
        await page.goto(`${origin}${prefix}${path}`);
        await button.waitFor();
        assert(!requests.some(url => url.endsWith(indexPath)), "Load the index only when the search opens.");
        assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth), `${path}: the header fits ${width} px.`);
        const header = await page.locator(".site-header nav").evaluate(nav => [...nav.children].filter(n => n.offsetWidth).map(n => n.getBoundingClientRect()).map(r => [r.top, r.bottom]));
        assert(Math.max(...header.map(([top]) => top)) < Math.min(...header.map(([, bottom]) => bottom)), `${path}: the header stays on one line at ${width} px.`);

        await button.focus();
        await page.keyboard.press("Enter");
        await status.getByText("Type a word from a guide.").waitFor();
        assert(await input.evaluate(node => node === document.activeElement));
        if (path === "/docker.html") await shot("open");
        await page.keyboard.press("Escape");
        await dialog.waitFor({ state: "hidden" });
        assert(await button.evaluate(node => node === document.activeElement), "Escape gives the focus back.");
        await pressShortcut();
        await dialog.waitFor();
        await pressShortcut();
        await dialog.waitFor({ state: "hidden" });
        assert.equal(requests.filter(url => url.endsWith(indexPath)).length, 1, "Load the index one time.");
      }

      await page.goto(`${origin}${prefix}/`);
      if (name !== "static") {
        const frame = page.locator("[data-session-frame] iframe[data-ready]");
        const approve = frame.contentFrame().getByRole("button", { name: /^Approve\b/ });
        await approve.focus();
        assert(await frame.evaluate(node => node === document.activeElement));
        await pressShortcut();
        await status.getByText("Type a word from a guide.").waitFor();
        assert(await input.evaluate(node => node === document.activeElement));
        await input.fill("docker");
        assert.equal(await options.first().getAttribute("href"), `${prefix}/docker.html`);
        await shot("from-demo");
        await page.keyboard.press("Escape");
        await dialog.waitFor({ state: "hidden" });
        await frame.contentFrame().locator('[data-id$=".plan.actions.approve"]:focus').waitFor();
        assert(await frame.evaluate(node => node === document.activeElement), "Escape returns focus to the demo frame.");
        // A plan button leaves with its plan. The focus then stays with the frame.
        await approve.press("Enter");
        await approve.waitFor({ state: "detached" });
        await pressShortcut();
        await dialog.waitFor();
        await page.keyboard.press("Escape");
        await dialog.waitFor({ state: "hidden" });
        await page.waitForFunction(() => document.activeElement === document.querySelector("[data-session-frame] iframe"));
        await page.reload();
        // The requests counted below must not be the demo's.
        await frame.waitFor();
      }
      await button.click();
      await status.getByText("Type a word from a guide.").waitFor();
      requests = [];

      // A heading comes before the same word in a text.
      await input.fill("start in DOCKER");
      assert.equal(await options.first().locator("strong").textContent(), "Start in Docker");
      assert.equal(await options.first().getAttribute("href"), `${prefix}/desktop.html#start-in-docker`);
      // The text only: no title has this word.
      await input.fill("seccomp");
      assert(await options.count() > 0);
      assert.equal(await options.first().locator("strong mark").count(), 0);
      assert.equal((await options.first().locator("span mark").first().textContent()).toLowerCase(), "seccomp");
      await input.fill("docker");
      const count = await options.count();
      assert(count > 2);
      await shot("results");
      assert(await dialog.evaluate(node => { const r = node.getBoundingClientRect(); return r.left >= 0 && r.right <= innerWidth && r.bottom <= innerHeight; }));

      const active = () => input.getAttribute("aria-activedescendant");
      assert.equal(await active(), "search-result-0");
      await page.keyboard.press("ArrowUp");
      assert.equal(await active(), `search-result-${count - 1}`);
      assert(await options.last().evaluate(node => {
        const [box, list] = [node, node.parentElement].map(n => n.getBoundingClientRect());
        return box.bottom <= list.bottom + 1 && box.top >= list.top - 1;
      }), "Scroll to the selected result.");
      await page.keyboard.press("ArrowDown");
      assert.equal(await active(), "search-result-0");

      await input.fill("<b>zzqx</b>");
      await page.getByText("No results for “<b>zzqx</b>”.", { exact: true }).waitFor();
      assert.equal(await options.count(), 0);
      await page.keyboard.press("Enter");
      assert(await dialog.isVisible());
      await shot("none");
      assert.deepEqual(requests, [], "A query sends no request.");
      assert.equal(page.url(), `${origin}${prefix}/`, "A query does not change the address.");

      await input.fill("start in docker");
      await page.keyboard.press("Enter");
      await page.waitForURL(`${origin}${prefix}/desktop.html#start-in-docker`);
      await page.locator("#start-in-docker").waitFor();
      // The same page: the dialog closes and the heading comes into view.
      await pressShortcut();
      await input.fill("tabs");
      await options.filter({ has: page.locator("strong", { hasText: /^Tabs$/ }) }).first().click();
      await dialog.waitFor({ state: "hidden" });
      assert.equal(new URL(page.url()).hash, "#tabs");
      await page.waitForFunction(() => { const { top } = document.querySelector("#tabs").getBoundingClientRect(); return top >= -1 && top < innerHeight; });

      await button.click();
      await page.mouse.click(4, 890);
      await dialog.waitFor({ state: "hidden" });
      assert.deepEqual(outside, []);
      assert.deepEqual(errors, []);
      await page.close();
    }
  }

  // A failed load says so, and the next opening tries again.
  fail = true;
  const page = await browser.newPage();
  await page.goto(`${sites[1].origin}/collab/docker.html`);
  await page.locator(".search-open").click();
  await page.getByText("Search did not load. Close it and try again.").waitFor();
  fail = false;
  await page.getByRole("button", { name: "Close" }).click();
  await page.locator(".search-open").click();
  await page.getByText("Type a word from a guide.").waitFor();
  await page.close();
} finally {
  await browser?.close();
  for (const { server } of sites) server.close();
}
console.log("site search: all cases pass");
