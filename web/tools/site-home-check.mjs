import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join } from "node:path";
import { gzipSync } from "node:zlib";
import { parse } from "parse5";
import { chromium } from "playwright-core";

const [repo, trial, shots] = process.argv.slice(2);
const origin = new URL("https://site.test");
const files = new Map();
const types = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml", ".png": "image/png", ".jsonl": "application/x-ndjson" };

function* nodes(node) {
  yield node;
  for (const child of node.childNodes ?? []) yield* nodes(child);
}
const attr = (node, name) => node.attrs?.find(a => a.name === name)?.value;
const text = node => [...nodes(node)].filter(n => n.nodeName === "#text").map(n => n.value).join("").trim();
const scripts = html => html.filter(node => node.tagName === "script").map(node => attr(node, "src"));
const documents = new Map();

async function site(name, prefix) {
  const dir = join(trial, name);
  for (const path of await readdir(dir, { recursive: true })) {
    if (!types[extname(path)]) continue;
    const data = await readFile(join(dir, path));
    const url = `${prefix}/${path}`;
    files.set(url, { data, gzip: gzipSync(data), type: types[extname(path)] });
    if (path.endsWith(".html")) documents.set(url, [...nodes(parse(data.toString()))]);
  }
}
await site("root", "");
await site("sub", "/collab");
await site("static", "/static");
assert.deepEqual(files.get("/assets/logo.svg").data, await readFile(join(repo, "assets/logo.svg")));
assert.equal([...files.keys()].filter(url => url.endsWith("site-replay.html")).length, 0);

const colors = css => new Set(css.match(/#[a-f\d]{3,8}\b|(?:rgba?|hsla?|oklch)\([^()]*\)/gi));
const theme = await readFile(join(repo, "web/src/tsp/theme.css"), "utf8");
const palette = colors(theme);
const connectionDot = theme.match(/--theme-connection-dot: ([^;]+);/)[1]
  .replace("--theme-text", "--text").replace("--theme-page", "--background");
assert(files.get("/assets/site.css").data.toString().includes(`.missing circle { fill: ${connectionDot}; }`));
for (const prefix of ["", "/collab"]) {
  const path = `${prefix}/404.html`;
  assert(files.get(path).data.toString().includes(files.get("/assets/logo.svg").data.toString().trim()));
  assert.deepEqual(scripts(documents.get(path)), [`${prefix}/assets/search.js`]);
}
for (const path of ["/assets/site.css", "/assets/home.css", "/assets/search.css"]) {
  const css = files.get(path).data.toString();
  for (const color of colors(css)) assert(palette.has(color), `${path}: ${color} is not in the Web palette.`);
  assert(!/@font-face\b/i.test(css), `${path}: do not load font files.`);
  for (const [, value] of css.matchAll(/\bfont(?:-family)?:\s*([^;}]+)/g)) {
    assert(/(?:^inherit$|var\(--(?:sans|mono)\)$)/.test(value.trim()), `${path}: use a Web font stack.`);
  }
}
for (const font of ["sans", "mono"]) {
  const [, stack] = theme.match(new RegExp(`--theme-${font}: var\\(--tsp-${font}, (.*)\\);`));
  assert(files.get("/assets/site.css").data.toString().includes(`--${font}: ${stack};`), `Use the Web ${font} stack.`);
}

function pathFor(url) {
  return url.endsWith("/") ? `${url}index.html` : url;
}

for (const [file, html] of documents) {
  if (file.startsWith("/static/")) continue;
  for (const node of html) {
    for (const name of ["href", "src"]) {
      const value = attr(node, name);
      if (!value) continue;
      const url = new URL(value, new URL(file, origin));
      if (url.origin !== origin.origin) {
        assert(node.tagName === "a", `${file}: external resource ${value}`);
        continue;
      }
      const path = pathFor(url.pathname);
      assert(files.has(path), `${file}: missing ${value}`);
      if (url.hash && documents.has(path)) {
        assert(documents.get(path).some(n => attr(n, "id") === decodeURIComponent(url.hash.slice(1))), `${file}: missing anchor ${value}`);
      }
    }
  }
}

const docGroups = {
  Start: ["desktop", "browser", "providers-and-sign-in"],
  Guides: ["roles-and-plans", "docker", "screens-and-shells", "repository-trust"],
  Reference: ["commands-and-keys", "member-tools", "mcp-servers", "data-and-maintenance", "openai-usage", "verification"],
};
const version = text(documents.get("/index.html").find(node => attr(node, "class") === "version")).slice(1);
assert.match(version, /^\d+\.\d+\.\d+$/, "Set the published version in docs/_config.yml.");
const groupsClass = "docs-groups";
const docOrder = Object.values(docGroups).flat();
for (const prefix of ["", "/collab", "/static"]) {
  const basePath = prefix === "/static" ? "" : prefix;
  const html = documents.get(`${prefix}/index.html`);
  const groups = html.find(node => attr(node, "class") === groupsClass);
  const columns = groups.childNodes.filter(node => node.tagName === "div");
  assert.deepEqual(columns.map(column => text(column.childNodes.find(node => node.tagName === "h3"))), Object.keys(docGroups));
  const listed = [];
  for (const [i, [group, names]] of Object.entries(docGroups).entries()) {
    const list = [...nodes(columns[i])];
    const links = list.filter(node => node.tagName === "a");
    assert.deepEqual(links.map(link => attr(link, "href")), names.map(name => `${basePath}/${name}.html`), group);
    assert.equal(list.filter(node => node.tagName === "small" && attr(node, "class") !== "docs-release").length, group === "Reference" ? 0 : names.length);
    for (const [j, name] of names.entries()) {
      const path = `${prefix}/${name}.html`;
      const doc = documents.get(path);
      assert(doc, `Missing documentation page ${path}.`);
      const title = text(doc.find(node => node.tagName === "h1"));
      assert.equal(text(links[j].childNodes.find(node => node.tagName === "strong")), title, `Use the page title for ${path}.`);
      assert.equal([...nodes(links[j])].filter(node => node.tagName === "small" && attr(node, "class") !== "docs-release").length,
        group === "Reference" ? 0 : 1, "Keep the description in the same link as the title.");
      assert.deepEqual(scripts(doc), [`${basePath}/assets/search.js`], `Load only the search on ${path}.`);
      for (const className of ["doc-groups", "mobile-nav"]) {
        const nav = [...nodes(doc.find(node => attr(node, "class") === className))];
        assert.deepEqual(nav.filter(node => attr(node, "href")?.endsWith(".html")).map(node => attr(node, "href")), docOrder.map(page => `${basePath}/${page}.html`));
        assert.deepEqual(nav.filter(node => attr(node, "aria-current") === "page").map(node => attr(node, "href")), [`${basePath}/${name}.html`]);
      }
      assert.equal(text(doc.find(node => attr(node, "class") === "doc-crumb")), `${group} / ${title}`);
      for (const [rel, step] of [["prev", -1], ["next", 1]]) {
        const neighbor = docOrder[docOrder.indexOf(name) + step];
        assert.equal(attr(doc.find(node => attr(node, "rel") === rel) ?? {}, "href"), neighbor && `${basePath}/${neighbor}.html`);
      }
      const headings = doc.filter(node => node.tagName === "h2" && attr(node, "id")).map(node => [`#${attr(node, "id")}`, text(node)]);
      for (const className of ["doc-toc", "doc-toc-mobile"]) {
        const toc = doc.find(node => attr(node, "class") === className);
        if (!headings.length) {
          assert.equal(toc, undefined, `Omit an empty heading list on ${path}.`);
          continue;
        }
        const links = [...nodes(toc)].filter(node => node.tagName === "a");
        assert.deepEqual(links.map(node => [attr(node, "href"), text(node)]), headings);
        assert(links.every(node => attr(node, "aria-current") === undefined));
        assert.equal(attr(toc, "open"), undefined);
      }
      listed.push(path);
    }
  }
  const pages = [...documents.keys()].filter(path => path.startsWith(`${prefix}/`) &&
    !(prefix === "" && /^\/(collab|static)\//.test(path)) && ![`${prefix}/index.html`, `${prefix}/404.html`].includes(path));
  assert.deepEqual(listed.sort(), pages.sort(), "List every documentation page exactly once.");
}

for (const name of docOrder) {
  const path = `${name}.md`;
  const source = await readFile(join(repo, "docs", path), "utf8");
  const markers = [...source.matchAll(/^after:\s*'([^']+)'|{% include release-note\.html after="([^"]+)" %}/gm)];
  for (const [, pageAfter, sectionAfter] of markers) {
    assert.equal(pageAfter ?? sectionAfter, version, `Remove the stale release marker in ${path}.`);
  }
  for (const prefix of ["", "/collab", "/static"]) {
    const notes = documents.get(`${prefix}/${name}.html`).filter(node => attr(node, "data-release-after") !== undefined);
    assert.equal(notes.length, markers.length, `Render each release marker in ${path}.`);
    for (const note of notes) assert.equal(text(note), `Not in ${version}. This comes with the next release.`);
    const listing = documents.get(`${prefix}/index.html`).find(node => node.tagName === "li" &&
      node.childNodes.some(child => attr(child, "href") === `${prefix === "/static" ? "" : prefix}/${name}.html`));
    assert.equal([...nodes(listing)].some(node => attr(node, "class") === "docs-release" && text(node) === "next release"),
      markers.some(([, pageAfter]) => pageAfter), `Mark the link only when all of ${path} is new.`);
  }
}

const primary = files.get("/assets/session/approve.jsonl").data.toString().trim().split("\n").map(line => JSON.parse(line));
const rendered = documents.get("/index.html");
const field = name => rendered.find(n => attr(n, name) !== undefined);
const stillText = text(rendered.find(n => attr(n, "id") === "site-still"));
assert(!/\/(?:home|Users)\/|\/tmp\/collab-|[\w.%+-]+@[\w.-]+\.[a-z]+|\b[\w-]+\.(?:local|lan|internal|corp)\b/i.test(stillText), "The HTML still contains a path or address.");
const chapters = rendered.filter(n => attr(n, "data-at") !== undefined);
function* additions(node) {
  yield node;
  for (const child of node.c ?? []) yield* additions(child);
}
const frames = primary.filter(({ verb }) => verb === "f");
const added = frames.flatMap(({ t, body }) => body.ops.flatMap(op => op[0] === "add" ? [...additions(op[4])].map(n => ({ t, n })) : []));
const titles = expression => added.filter(({ n }) => expression.test(n.p?.title ?? ""));
const review = titles(/approved task \d+/);
const merge = titles(/^merged collab\//);
const counts = {
  requests: added.filter(({ n, t }) => t === 0 && n.k === "message" && n.p?.chatPart === "prompt" && n.p.author === "@robin").length,
  plans: added.filter(({ n }) => n.k === "button" && n.id.endsWith(".plan.actions.approve")).length,
  "early-merges": merge.filter(({ t }) => t < review[0].t).length,
  reviews: review.length,
  merges: merge.length,
};
for (const [key, count] of Object.entries(counts)) assert.equal(text(rendered.find(n => attr(n, "data-count") === key)), String(count), key);
assert.equal(chapters.length, 6);
assert.deepEqual(chapters.map(node => attr(node, "data-label")), ["Ask", "Plan", "You approve", "Members work", "Review", "Merged"]);
assert.equal(attr(chapters.find(node => attr(node, "aria-current") === "step"), "data-at"), "31000");
for (const chapter of chapters) {
  const time = Number(attr(chapter, "data-at"));
  assert(frames.some(frame => frame.t === time), `No sample frame at ${time}`);
  assert.equal(attr(chapter, "data-time"), `${Math.floor(time / 60000)}:${String(time / 1000 % 60).padStart(2, "0")}`);
}
assert.equal(attr(field("data-session-duration"), "data-session-duration"), String(frames.at(-1).t));
assert.equal(text(field("data-session-duration")), `${Math.floor(frames.at(-1).t / 60000)} min ${frames.at(-1).t / 1000 % 60} s`);
const waiting = primary.filter(({ t }) => t <= 31000).map(item => JSON.stringify(item)).join("\n");
for (const value of [field("data-sample-request"), field("data-sample-plan"), ...[...nodes(field("data-sample-steps"))].filter(n => n.tagName === "li")]) {
  assert(waiting.includes(text(value)), "The HTML still must use the waiting frame's sample text.");
}

const requests = [];
let block = "";
const server = createServer((req, res) => {
  const url = new URL(req.url, origin);
  const path = pathFor(url.pathname);
  const file = files.get(path);
  requests.push({ path, size: file?.gzip.length ?? 0 });
  if (req.method !== "GET" || path === block) return res.writeHead(404).end();
  if (!file) {
    const prefix = url.pathname.startsWith("/collab/") ? "/collab" : "";
    const page = req.headers.accept?.includes("text/html") && files.get(`${prefix}/404.html`);
    return page ? res.writeHead(404, { "Content-Type": page.type }).end(page.data) : res.writeHead(404).end();
  }
  res.writeHead(200, { "Content-Type": file.type, "Content-Encoding": "gzip", "Content-Length": file.gzip.length }).end(file.gzip);
});

const chapterLayout = page => page.locator("#site-chapters :is(.chapter-label, small):visible, .chapter-nav :is(output, #site-chapter-count):visible").evaluateAll(nodes => nodes.filter(node => node.offsetWidth > 1).map(node => {
  const range = document.createRange();
  range.selectNodeContents(node);
  return [...range.getClientRects()].map(rect => [rect.x + scrollX, rect.y + scrollY, rect.width, rect.height]);
}));

async function checkCommand(page) {
  const code = page.locator(".command code:visible").first();
  assert(await code.evaluate(node => {
    const style = getComputedStyle(node);
    node.scrollLeft = node.scrollWidth;
    return style.overflowX === "auto" && style.whiteSpace === "nowrap" && style.textOverflow === "clip" && node.scrollLeft > 0;
  }), "The whole install command must be available on one scrollable line.");
  await code.evaluate(node => { node.scrollLeft = 0; });
}
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  const base = `http://127.0.0.1:${server.address().port}`;
  const noScript = await browser.newPage({ javaScriptEnabled: false, viewport: { width: 390, height: 844 } });
  await noScript.goto(`${base}/`);
  assert.equal(await noScript.getByRole("button", { name: "Approve", exact: false }).count(), 0);
  assert.equal(await noScript.locator("#site-chapters [data-session-static]:visible").count(), 6);
  await noScript.locator(".night details summary").first().click();
  assert(await noScript.getByText("Publishing is outside the rules.", { exact: false }).isVisible());
  await noScript.getByText("Windows", { exact: true }).click();
  assert(await noScript.getByRole("link", { name: "Download for Windows" }).isVisible());
  assert(await noScript.getByText("install.ps1", { exact: false }).isVisible());
  await noScript.close();

  const plain = await browser.newPage();
  await plain.goto(`${base}/static/index.html`);
  assert.equal(await plain.locator("script:not([src$='/assets/search.js']), [data-session-module], [data-drawn-copy], [data-session-action], [data-approve], [data-send-back]").count(), 0);
  await plain.close();

  for (const [prefix, width, colorScheme] of [["", 1440, "light"], ["", 1440, "dark"], ["/collab", 390, "light"], ["/collab", 390, "dark"]]) {
    const viewport = { width, height: 900 };
    const fallback = await browser.newPage({ viewport, colorScheme, javaScriptEnabled: false });
    await fallback.goto(`${base}/static/index.html`);
    await checkCommand(fallback);
    if (shots) await fallback.screenshot({ path: join(shots, `homepage-static-${width}-${colorScheme}.png`), fullPage: true });
    const groups = fallback.locator(`#documentation .${groupsClass}`);
    assert.equal(await groups.evaluate(node => getComputedStyle(node).gridTemplateColumns.split(" ").length), width === 390 ? 1 : 3);
    const groupHeading = groups.locator("h3").first();
    assert.deepEqual(await groupHeading.evaluate(node => {
      const style = getComputedStyle(node);
      return [style.fontSize, style.textTransform, style.letterSpacing, style.fontFamily.split(",")[0]];
    }), ["11px", "uppercase", "1.32px", "ui-monospace"]);
    const firstDoc = groups.getByRole("link").first();
    const firstName = firstDoc.locator("strong");
    assert.deepEqual(await firstName.evaluate(node => [getComputedStyle(node).fontWeight, getComputedStyle(node).fontSize]), ["600", "15px"]);
    const resting = await firstName.evaluate(node => getComputedStyle(node).color);
    const original = await Promise.all(["#site-surface", "#downloads", ".away"].map(selector => fallback.locator(selector).boundingBox()));
    const originalChapters = await chapterLayout(fallback);
    if (shots) await fallback.locator("#documentation").screenshot({ path: join(shots, `documentation-${width}-${colorScheme}.png`) });
    await firstDoc.focus();
    assert(await firstName.evaluate((node, color) => {
      const style = getComputedStyle(node);
      return style.color !== color && style.textDecorationLine === "underline";
    }, resting));
    await fallback.close();
    const reducedMotion = prefix && colorScheme === "dark" ? "reduce" : "no-preference";
    const page = await browser.newPage({ viewport, colorScheme, reducedMotion });
    const outside = [];
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/*", route => {
      if (route.request().url().startsWith(`${base}/`)) return route.continue();
      outside.push(route.request().url());
      return route.abort();
    });
    const mark = requests.length;
    await page.goto(`${base}${prefix}/`);
    assert(await page.locator(".site-header .version").isVisible());
    await page.locator(".session.is-enabled").waitFor();
    assert.deepEqual(await Promise.all(["#site-surface", "#downloads", ".away"].map(selector => page.locator(selector).boundingBox())), original,
      "Showing the player controls must not move the window or the sections below it.");
    assert.deepEqual(await chapterLayout(page), originalChapters, "The chapter labels, times and initial status must not move.");
    await checkCommand(page);
    await page.locator("#downloads").scrollIntoViewIfNeeded();
    await page.locator("#site-playback [data-play]").scrollIntoViewIfNeeded();
    assert(!requests.slice(mark).some(r => r.path.includes("/assets/session/")), "No player assets before interaction.");
    assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
    if (shots) await page.screenshot({ path: join(shots, `homepage-${width}-${colorScheme}.png`), fullPage: true });

    const pane = page.locator("#site-surface");
    const height = (await pane.boundingBox()).height;
    const below = () => page.locator("#downloads").evaluate(node => node.getBoundingClientRect().top + scrollY);
    const initialTop = await below();
    const action = page.locator('[data-session-action="approve"]');
    const begin = requests.length;
    if (prefix && colorScheme === "dark") {
      block = await page.locator("[data-session-module]").getAttribute("data-session-module");
      await action.press("Enter");
      await page.getByText("The player did not load.").waitFor();
      assert(await page.locator("#site-still").isVisible());
      assert.equal((await pane.boundingBox()).height, height);
      block = "";
      await page.getByRole("button", { name: "Try again" }).press("Enter");
    } else {
      await action.evaluate(button => button.addEventListener("click", () => {
        performance.mark("player-click");
        const loader = document.querySelector(".session-loading");
        const observer = new MutationObserver(() => {
          if (!loader.hidden) return;
          performance.measure("first-sample-frame", "player-click");
          observer.disconnect();
        });
        observer.observe(loader, { attributes: true, attributeFilter: ["hidden"] });
      }, { once: true }));
      // Hold the response so the busy state is observable before the first draw.
      await page.route("**/assets/session/approve.jsonl", async route => {
        assert.equal(await action.getAttribute("aria-busy"), "true");
        assert(await page.getByRole("status", { name: "Loading the sample session" }).isVisible());
        assert(await page.locator("#site-still").isHidden());
        await route.continue();
      });
      await action.press("Enter");
      const loader = page.locator(".session-loading");
      await loader.waitFor();
      assert.equal((await loader.locator("svg").boundingBox()).width, width === 390 ? 80 : 96);
      if (shots) {
        await loader.evaluate(node => {
          for (const animation of node.getAnimations({ subtree: true })) {
            animation.pause();
            animation.currentTime = 450;
          }
        });
        assert(await loader.locator("circle").evaluateAll(dots => new Set(dots.map(dot => getComputedStyle(dot).fill)).size > 1), "The bloom must color some of the dots at 450 ms.");
        await loader.screenshot({ path: join(shots, `homepage-loading-${width}-${colorScheme}.png`) });
      }
    }
    await page.locator('#site-chapters [aria-current="step"][data-label="Members work"]').waitFor();
    await page.locator("#site-still").waitFor({ state: "hidden" });
    await page.locator(".session-loading").waitFor({ state: "hidden" });
    assert.equal((await pane.boundingBox()).height, height);
    assert.equal(await below(), initialTop);
    const loaded = requests.slice(begin).filter(r => r.path.includes("/assets/session/"));
    assert(!loaded.some(r => /send-back|markdown-html|source-color-worker/.test(r.path)));
    const ms = await page.evaluate(() => performance.getEntriesByName("first-sample-frame").map(mark => Math.round(mark.duration))[0]);
    if (ms !== undefined) {
      assert(ms >= 900, "The connection mark gets its initial half-cycle.");
      console.log(`${width}px ${colorScheme}: click → first frame ${ms} ms; player transferred ${loaded.reduce((sum, r) => sum + r.size, 0)} gzip bytes`);
    }
    if (shots) await page.screenshot({ path: join(shots, `homepage-members-work-${width}-${colorScheme}.png`), fullPage: true });
    const chapterButtons = page.locator("#site-chapters button");
    for (const button of await chapterButtons.all()) {
      await button.press("Enter");
      assert(await button.evaluate(node => node === document.activeElement), "Keep focus on the selected chapter.");
      const layout = await chapterLayout(page);
      assert.deepEqual(layout.slice(0, -1), originalChapters.slice(0, -1), "The active chapter must not change label or time geometry.");
      const labels = layout.filter((_, i) => i % 2 === 0 && i < 12);
      for (const [i, label] of labels.entries()) {
        assert(label.length <= (width === 1440 ? 1 : 2));
        if (labels[i + 1]) {
          const gap = labels[i + 1][0][0] - Math.max(...label.map(([x, , w]) => x + w));
          assert(gap >= 8, `${width}px: leave 8 px between chapters ${i + 1} and ${i + 2}; found ${gap}.`);
        }
      }
      assert.equal(await below(), initialTop, "Changing the active chapter must not move the next section.");
    }
    for (const [start, action, end] of [[4, "next", "Merged"], [1, "previous", "Ask"]]) {
      await chapterButtons.nth(start).press("Enter");
      const arrow = page.locator(`[data-${action}]`);
      await arrow.press("Enter");
      assert(await arrow.evaluate(node => node === document.activeElement), "Keep focus on the arrow at the end of its range.");
      assert.equal(await arrow.getAttribute("aria-disabled"), "true");
      await arrow.press("Enter");
      assert.equal(await page.locator("#site-chapters [aria-current]").getAttribute("data-label"), end);
    }
    assert.deepEqual(outside, []);
    assert.deepEqual(errors, []);

    const docs = requests.length;
    await page.goto(`${base}${prefix}/docker.html`);
    const mobile = width === 390;
    const article = page.locator(".document article");
    const toc = page.locator(".doc-toc");
    const disclosure = page.locator(".doc-toc-mobile");
    const sidebar = page.locator(".doc-groups");
    assert(await page.locator(".site-header .version").isVisible());
    assert((await article.boundingBox()).width <= 720);
    assert.equal(await sidebar.isVisible(), !mobile);
    assert.equal(await toc.isVisible(), !mobile);
    assert.equal(await disclosure.isVisible(), mobile);
    assert.equal(await page.locator(".doc-crumb").isVisible(), mobile);
    assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
    const terminal = article.locator("pre").first();
    assert(await terminal.evaluate(node => ["auto", "scroll"].includes(getComputedStyle(node).overflowX) && getComputedStyle(node).whiteSpace === "pre"));
    assert.equal(await article.getByRole("button", { name: "Copy" }).count(), 0);
    if (shots) await page.screenshot({ path: join(shots, `doc-docker-${width}-${colorScheme}.png`) });
    if (mobile) {
      const summary = disclosure.locator("summary");
      const headings = await toc.locator("a").count();
      assert.equal(await summary.locator("span").textContent(), String(headings));
      assert(await disclosure.getByRole("link").first().isHidden());
      await summary.press("Enter");
      assert(await disclosure.getByRole("link").first().isVisible());
      await summary.press("Enter");
      const menu = page.locator(".mobile-nav");
      assert(await menu.locator('[aria-current="page"]').isHidden());
      await menu.locator("summary").press("Enter");
      assert(await menu.locator('[aria-current="page"]').isVisible());
      assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
      if (shots) await page.screenshot({ path: join(shots, `doc-menu-${width}-${colorScheme}.png`) });
      await menu.locator("summary").press("Enter");
    } else {
      const [left, middle, right] = await Promise.all([sidebar, article, toc].map(node => node.boundingBox()));
      assert(left.x + left.width <= middle.x && middle.x + middle.width <= right.x);
    }
    if (shots) {
      await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
      await page.screenshot({ path: join(shots, `doc-end-${width}-${colorScheme}.png`) });
    }

    const missing = await page.goto(`${base}${prefix}/nested/old/page.html`);
    assert.equal(missing.status(), 404);
    assert(await page.getByRole("heading", { name: "This page is not here." }).isVisible());
    assert(await page.locator(".site-header .version").isVisible());
    assert.equal(await page.locator(".missing-actions a").first().getAttribute("href"), `${prefix}/`);
    assert.equal(await page.locator(".missing-actions a").last().getAttribute("href"), `${prefix}/#documentation`);
    const logo = page.locator(".missing svg");
    assert.equal((await logo.boundingBox()).width, mobile ? 132 : 200);
    const [markBox, copyBox] = await Promise.all([logo.boundingBox(), page.locator(".missing h1").boundingBox()]);
    assert(mobile ? markBox.y + markBox.height < copyBox.y : markBox.x + markBox.width < copyBox.x);
    if (mobile) {
      assert.equal(markBox.x + markBox.width / 2, width / 2, "Center the 404 logo on phones.");
      assert.equal(await page.locator(".missing h1").evaluate(node => getComputedStyle(node).textAlign), "start");
      assert.equal((await page.locator(".missing-actions a").first().boundingBox()).x, copyBox.x);
    }
    assert(await logo.evaluate(node => node.getAnimations({ subtree: true }).length === 0));
    assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
    if (shots) await page.screenshot({ path: join(shots, `404-${width}-${colorScheme}.png`) });
    assert(requests.slice(docs).some(r => r.path === `${prefix}/assets/site.css` && r.size > 0));
    assert(!requests.slice(docs).some(r => r.path.endsWith(".js") && r.path !== `${prefix}/assets/search.js`));
    assert.deepEqual(outside, []);
    await page.close();
  }

  for (const [action, current, result] of [
    ["send-back", "You approve", "The revised plan waits for approval."],
    ["play", "You approve", "Pause"],
    ["previous", "Plan", "Plan · 2 of 6"],
    ["next", "Members work", "Members work · 4 of 6"],
    ["chapter-4", "Review", "Review · 5 of 6"],
  ]) {
    const page = await browser.newPage();
    await page.goto(`${base}/collab/`);
    await page.locator(`[data-session-action="${action}"]`).press("Enter");
    await page.locator("#site-still").waitFor({ state: "hidden" });
    await page.getByText(result, { exact: true }).waitFor();
    if (action === "play") await page.locator("#site-working svg").waitFor();
    assert.equal(await page.locator("#site-chapters [aria-current]").getAttribute("data-label"), current);
    await page.close();
  }
} finally {
  await browser?.close();
  server.close();
}
