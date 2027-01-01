import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join } from "node:path";
import { gzipSync } from "node:zlib";
import { parse } from "parse5";
import { chromium } from "playwright-core";

const { sendTime } = JSON.parse(await readFile(new URL("../src/pages/site-steps.json", import.meta.url), "utf8"));
const [repo, trial, shots] = process.argv.slice(2);
const origin = new URL("https://site.test");
const files = new Map();
const types = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml", ".png": "image/png", ".ico": "image/x-icon", ".jsonl": "application/x-ndjson" };

function* nodes(node) {
  yield node;
  for (const child of node.childNodes ?? []) yield* nodes(child);
}
const attr = (node, name) => node.attrs?.find(a => a.name === name)?.value;
const text = node => [...nodes(node)].filter(n => n.nodeName === "#text").map(n => n.value).join("").trim();
function* prose(node) {
  if (["code", "pre", "script", "style", "template"].includes(node.tagName) || attr(node, "class") === "brand") return;
  if (node.nodeName === "#text") yield node.value;
  for (const child of node.childNodes ?? []) yield* prose(child);
}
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
assert.deepEqual([...files.keys()].filter(url => url.endsWith("site-replay.html")).sort(), ["/assets/session/site-replay.html", "/collab/assets/session/site-replay.html"]);
assert.deepEqual(files.get("/assets/session/site-replay.html").data, await readFile(join(trial, "replay/site-replay.html")));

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
      if (!value || attr(node, "rel") === "canonical") continue;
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

const icons = [
  ["icon", undefined, "/favicon.ico", 48],
  ["icon", "image/svg+xml", "/assets/logo.svg", 72],
  ["apple-touch-icon", undefined, "/assets/apple-touch-icon.png", 180],
];
for (const [file, html] of documents) {
  if (file.endsWith("/site-replay.html")) continue;
  const prefix = file.startsWith("/collab/") ? "/collab" : "";
  const links = html.filter(node => node.tagName === "link" && /icon/.test(attr(node, "rel")));
  assert.deepEqual(links.map(node => [attr(node, "rel"), attr(node, "type"), attr(node, "href")]),
    icons.map(([rel, type, path]) => [rel, type, `${prefix}${path}`]), `${file}: name the site icons.`);
  assert.equal(attr(links[0], "sizes"), "32x32", `${file}: a browser with SVG icons must not prefer the ICO.`);
}
for (const prefix of ["", "/collab"]) {
  for (const [path, title] of [["index", "Your own development team"], ["docker", "Projects in Docker"], ["404", "Page not found"]]) {
    assert.equal(text(documents.get(`${prefix}/${path}.html`).find(node => node.tagName === "title")), `${title} | Collab`);
  }
}
const ico = files.get("/favicon.ico").data;
assert.deepEqual([0, 2, 4].map(at => ico.readUInt16LE(at)), [0, 1, 3], "favicon.ico is an ICO file with three images.");
assert.deepEqual([6, 22, 38].map(at => [ico[at], ico[at + 1]]), [[16, 16], [32, 32], [48, 48]]);

const docGroups = {
  Start: ["desktop", "browser", "providers-and-sign-in"],
  Guides: ["roles-and-plans", "docker", "screens-and-shells", "repository-trust"],
  Reference: ["commands-and-keys", "member-tools", "browser-tool", "mcp-servers", "data-and-maintenance", "openai-usage", "verification"],
};
const version = text(documents.get("/index.html").find(node => attr(node, "class") === "version")).slice(1);
assert.match(version, /^\d+\.\d+\.\d+$/, "Set the published version in docs/_config.yml.");
const groupsClass = "docs-groups";
const docOrder = Object.values(docGroups).flat();

const intro = "Your coding agents plan, write and review as one working group in your repository.";
const descriptions = {
  "desktop": "Open a folder, connect over SSH, or update the app.",
  "browser": "Open your group in a browser or on a phone.",
  "providers-and-sign-in": "Set up Claude Code, OpenAI, Antigravity, or a compatible endpoint.",
  "roles-and-plans": "See who plans, who writes, and who reviews.",
  "docker": "See what the container limits and what it shares.",
  "screens-and-shells": "Use the terminal, Tern, and your own commands.",
  "repository-trust": "Decide whether to trust a repository before members start.",
  "commands-and-keys": "Look up Collab's commands and keys, and run a personal command.",
  "member-tools": "See the tools that members use to post, take tasks, review work and ask you questions.",
  "browser-tool": "Let members inspect local pages and open public sites with approval.",
  "mcp-servers": "Add an MCP server for all members, and approve the tools it offers.",
  "data-and-maintenance": "See where Collab keeps a project's data, and update or check the standalone CLI.",
  "openai-usage": "Read the token counts that Collab keeps for OpenAI requests, and remove old request detail.",
  "verification": "See which provider versions and environments were tested, and what the tests showed.",
};
const previewImage = "/assets/og-image.png";
const installers = [
  ["install.sh", "curl -fsSL https://cllb.sh/install.sh | sh"],
  ["install.ps1", "irm https://cllb.sh/install.ps1 | iex"],
];
for (const [file] of installers) {
  const source = await readFile(join(repo, file));
  assert(source.every(byte => byte < 128), `${file}: use ASCII without a BOM.`);
  for (const build of ["root", "sub", "static"]) {
    assert.deepEqual(await readFile(join(trial, build, file)), source, `${build}/${file}: serve the source unchanged.`);
  }
}
for (const [name, prefix, address] of [["root", "", "https://cllb.sh"], ["sub", "/collab", "https://cllb.sh/collab"], ["static", "/static", "https://cllb.sh"]]) {
  const tags = path => documents.get(`${prefix}/${path}`).flatMap(node => {
    if (node.tagName === "link" && attr(node, "rel") === "canonical") return [["canonical", attr(node, "href")]];
    if (node.tagName !== "meta" || attr(node, "charset")) return [];
    return [[attr(node, "name") ?? attr(node, "property"), attr(node, "content")]];
  }).filter(([key]) => !["viewport", "color-scheme"].includes(key));
  const indexed = (url, title, description) => [
    ["description", description],
    ["canonical", url],
    ["og:type", "website"],
    ["og:site_name", "Collab"],
    ["og:title", title],
    ["og:description", description],
    ["og:url", url],
    ["og:image", `${address}${previewImage}`],
    ["og:image:width", "1200"],
    ["og:image:height", "630"],
    ["og:image:alt", "Collab: Your own development team. You decide what merges."],
    ["twitter:card", "summary_large_image"],
  ];
  assert.equal(text(documents.get(`${prefix}/index.html`).find(node => attr(node, "class") === "intro")), intro);
  const cli = documents.get(`${prefix}/index.html`).find(node => attr(node, "id") === "standalone-cli");
  assert.deepEqual([...nodes(cli)].filter(node => node.tagName === "code").map(text).slice(0, installers.length),
    installers.map(([, command]) => command), `${name}: use the canonical install URLs.`);
  assert.deepEqual(tags("index.html"), indexed(`${address}/`, "Your own development team", `${intro} You approve the plan and decide what merges.`));
  for (const page of docOrder) {
    assert(descriptions[page].length <= 160, `Shorten the description of ${page}.`);
    const title = text(documents.get(`${prefix}/${page}.html`).find(node => node.tagName === "h1"));
    assert.deepEqual(tags(`${page}.html`), indexed(`${address}/${page}.html`, title, descriptions[page]), page);
  }
  assert.deepEqual(tags("404.html"), [["robots", "noindex"]]);
  if (name !== "static") assert.deepEqual(tags("assets/session/site-replay.html"), [["robots", "noindex"]]);

  const data = [...documents].filter(([path]) => path.startsWith(`${prefix}/`) && (prefix || !/^\/(collab|static)\//.test(path)))
    .flatMap(([path, html]) => html.filter(node => attr(node, "type") === "application/ld+json").map(node => [path, JSON.parse(text(node))]));
  assert.deepEqual(data, [[`${prefix}/index.html`, { "@context": "https://schema.org", "@type": "WebSite", name: "Collab", url: `${address}/` }]]);

  const sitemap = await readFile(join(trial, name, "sitemap.xml"), "utf8");
  assert(sitemap.startsWith("<?xml "), "The XML declaration comes first in the sitemap.");
  assert.deepEqual([...sitemap.matchAll(/<loc>(.*?)<\/loc>/g)].map(([, url]) => url),
    [`${address}/`, ...docOrder.map(page => `${address}/${page}.html`)]);
  assert.equal(await readFile(join(trial, name, "robots.txt"), "utf8"), `User-agent: *\nAllow: /\n\nSitemap: ${address}/sitemap.xml\n`);
  for (const page of ["index", ...docOrder, "404"]) {
    const path = `${prefix}/${page}.html`;
    const html = documents.get(path);
    assert.equal(text(html.find(node => attr(node, "class") === "brand")), "collab", `Wordmark in ${path}.`);
    for (const line of prose(html.find(node => node.tagName === "body"))) {
      assert.doesNotMatch(line, /\bcollab\b/, `Product name in ${path}: ${line.trim()}`);
    }
    const links = html.filter(node => node.tagName === "a");
    assert(links.every(node => text(node) !== "Source"), `Name the repository link GitHub in ${path}.`);
    for (const className of ["nav-links", "mobile-nav", ...(page === "index" ? ["actions"] : [])]) {
      const repository = [...nodes(html.find(node => attr(node, "class") === className))]
        .filter(node => attr(node, "href") === "https://github.com/stoolap/collab");
      assert.deepEqual(repository.map(node => [text(node), [...nodes(node)].filter(n => n.tagName === "svg").length]),
        [["GitHub", 1]], `${className} in ${path}.`);
    }
  }
}
assert(files.get(previewImage).data.length < 300 * 1024, "Keep the preview image under 300 KB.");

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
    !(prefix === "" && /^\/(collab|static)\//.test(path)) && !path.endsWith("/site-replay.html") &&
    ![`${prefix}/index.html`, `${prefix}/404.html`].includes(path));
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

const primary = ["opening", "approve"].flatMap(name => files.get(`/assets/session/${name}.jsonl`).data.toString().trim().split("\n").map(line => JSON.parse(line)));
const rendered = documents.get("/index.html");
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
  requests: added.filter(({ n, t }) => t === sendTime && n.k === "message" && n.p?.chatPart === "prompt" && n.p.author === "@robin").length,
  plans: added.filter(({ n }) => n.k === "button" && n.id.endsWith(".plan.actions.approve")).length,
  "early-merges": merge.filter(({ t }) => t < review[0].t).length,
  reviews: review.length,
  merges: merge.length,
};
for (const [key, count] of Object.entries(counts)) assert.equal(text(rendered.find(n => attr(n, "data-count") === key)), String(count), key);
const steps = [
  ["Ask", "Write what you want in plain words."],
  ["Plan", "A member reads the code and writes a plan."],
  ["You approve", "Nothing starts before you say so. Press Approve in the window."],
  ["Members work", "Each member works in its own worktree."],
  ["Review", "Another member reads the change."],
  ["Merged", "The approved work is on your branch."],
];
for (const path of ["/index.html", "/collab/index.html", "/static/index.html"]) {
  const page = documents.get(path);
  assert.equal(text(page.find(node => node.tagName === "h1")), "Your own development team. You decide what merges.");
  const list = page.find(node => attr(node, "class") === "steps");
  assert.equal(list.tagName, "ol");
  assert.deepEqual(list.childNodes.filter(node => node.tagName === "li").map(row => row.childNodes.filter(node => node.tagName).map(text)), steps);
  assert(!/\b\d+:\d\d\b/.test(text(page.find(node => node.tagName === "main"))), "The page shows no time of the recording.");
}
assert(!documents.get("/assets/session/site-replay.html").some(node => node.tagName === "button"), "The page around the frame has the controls.");

/** Without a player, the steps are plain text and no control waits for it. */
async function plainSteps(page) {
  assert.equal(await page.locator(".steps p").filter({ visible: true }).count(), steps.length);
  assert.equal(await page.locator(".hero button:not([data-session-retry])").filter({ visible: true }).count(), 0);
  assert.equal(await page.locator(".steps [aria-current]").count(), 0);
}

const requests = [];
const server = createServer((req, res) => {
  const url = new URL(req.url, origin);
  const path = pathFor(url.pathname);
  const file = files.get(path);
  requests.push({ path, size: file?.gzip.length ?? 0 });
  if (req.method !== "GET") return res.writeHead(404).end();
  if (!file) {
    const prefix = url.pathname.startsWith("/collab/") ? "/collab" : "";
    const page = req.headers.accept?.includes("text/html") && files.get(`${prefix}/404.html`);
    return page ? res.writeHead(404, { "Content-Type": page.type }).end(page.data) : res.writeHead(404).end();
  }
  res.writeHead(200, { "Content-Type": file.type, "Content-Encoding": "gzip", "Content-Length": file.gzip.length }).end(file.gzip);
});

async function checkCommand(page) {
  const code = page.locator(".command code:visible").first();
  assert(await code.evaluate(node => {
    const style = getComputedStyle(node);
    node.scrollLeft = node.scrollWidth;
    return style.overflowX === "auto" && style.whiteSpace === "nowrap" && style.textOverflow === "clip" &&
      (node.scrollWidth <= node.clientWidth || node.scrollLeft > 0);
  }), "The install command must fit on one line or scroll without truncation.");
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
  assert.equal(await noScript.locator("iframe, .session:visible, .night, #site-still").count(), 0);
  await plainSteps(noScript);
  if (shots) {
    for (const width of [390, 1440]) {
      await noScript.setViewportSize({ width, height: 900 });
      await noScript.screenshot({ path: join(shots, `homepage-no-script-${width}.png`) });
    }
    await noScript.setViewportSize({ width: 390, height: 844 });
  }
  await noScript.getByText("Windows", { exact: true }).click();
  assert(await noScript.getByRole("link", { name: "Download for Windows" }).isVisible());
  assert(await noScript.getByText(installers[1][1], { exact: true }).isVisible());
  await noScript.close();

  const plain = await browser.newPage();
  await plain.goto(`${base}/static/index.html`);
  assert.equal(await plain.locator("script:not([src$='/assets/search.js'], [type='application/ld+json']),[data-session-frame], [data-drawn-copy], iframe, .night, #site-still").count(), 0);
  await plainSteps(plain);
  const decoded = src => plain.evaluate(async src => {
    const image = new Image();
    image.src = src;
    await image.decode();
    return [image.naturalWidth, image.naturalHeight];
  }, src);
  for (const prefix of ["", "/collab", "/static"]) {
    for (const [, , path, width] of icons) {
      assert.equal((await decoded(`${prefix}${path}`))[0], width, `Chromium decodes ${prefix}${path}.`);
    }
    assert.deepEqual(await decoded(`${prefix}${previewImage}`), [1200, 630], `Chromium decodes ${prefix}${previewImage}.`);
  }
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
    if (shots) await fallback.locator("#documentation").screenshot({ path: join(shots, `documentation-${width}-${colorScheme}.png`) });
    await firstDoc.focus();
    assert(await firstName.evaluate((node, color) => {
      const style = getComputedStyle(node);
      return style.color !== color && style.textDecorationLine === "underline";
    }, resting));
    await fallback.close();
    const page = await browser.newPage({ viewport, colorScheme, reducedMotion: "reduce", hasTouch: width === 390 });
    const outside = [];
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/*", route => {
      if (route.request().url().startsWith(`${base}/`)) return route.continue();
      outside.push(route.request().url());
      return route.abort();
    });
    const begin = requests.length;
    let release;
    const holding = new Promise(resolve => { release = resolve; });
    await page.route("**/assets/session/opening.jsonl", async route => {
      await holding;
      await route.continue();
    });
    // The part after the approval loads by itself when the plan waits. It counts for the first view.
    const next = page.waitForResponse("**/assets/session/approve.jsonl");
    await page.goto(`${base}${prefix}/`, { waitUntil: "domcontentloaded" });
    assert(await page.locator(".site-header .version").isVisible());
    const below = () => page.locator("#downloads").evaluate(node => node.getBoundingClientRect().top + scrollY);
    const initialTop = await below();
    const beside = () => page.locator(".hero h1, .step, .hero .actions, .session").evaluateAll(all => all.map(node => {
      const box = node.getBoundingClientRect();
      return [box.left, box.top + scrollY, box.width, box.height];
    }));
    const initialBoxes = await beside();
    const loader = page.getByRole("status", { name: "Loading the sample session" });
    await loader.waitFor();
    assert.equal((await loader.locator("svg").boundingBox()).width, width === 390 ? 80 : 96);
    if (shots) await loader.screenshot({ path: join(shots, `homepage-loading-${width}-${colorScheme}.png`) });
    const frame = page.frameLocator(".session iframe");
    assert.match(await frame.owner().getAttribute("title"), /Collab/);
    release();
    await frame.getByRole("button", { name: /^Approve\b/ }).waitFor();
    assert.equal(await page.locator(".steps [aria-current=step] .step").textContent(), "You approve");
    assert(await loader.isHidden());
    assert.equal(await below(), initialTop);
    assert.deepEqual(await beside(), initialBoxes, "The loaded frame moves nothing.");
    assert(await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
    assert.equal(await frame.locator("body").evaluate(node => node.ownerDocument.documentElement.scrollWidth), (await frame.owner().boundingBox()).width);
    await next;
    const loaded = requests.slice(begin);
    assert(!loaded.some(r => /send-back|markdown-html|source-color-worker/.test(r.path)));
    const size = list => list.reduce((sum, r) => sum + r.size, 0);
    console.log(`${width}px ${colorScheme}: first view transferred ${size(loaded)} gzip bytes, the player ${size(loaded.filter(r => r.path.includes("/assets/session/")))}`);
    if (shots) await page.screenshot({ path: join(shots, `homepage-${width}-${colorScheme}.png`), fullPage: true });
    await frame.locator(".cb-member-capsule[data-waiting]").filter({ hasText: "moss" }).waitFor();
    const plan = frame.locator('[data-id$=".plan.actions.approve"]');
    const surface = frame.locator(".cb-main-viewport");
    const heading = frame.getByText("Keep the preview header", { exact: true }).first();
    assert((await heading.boundingBox()).y >= (await surface.boundingBox()).y, "The plan title fits above its actions.");
    assert(await plan.evaluate(node => !node.closest("[inert]")));
    assert(await frame.locator(".cb-dock").evaluate(node => node.inert));
    await frame.owner().evaluate(node => node.scrollIntoView({ block: "start" }));
    const y = await page.evaluate(() => scrollY);
    const bounds = await frame.owner().boundingBox();
    const x = Math.floor(bounds.x + bounds.width / 2);
    const touchY = Math.floor(bounds.y + bounds.height / 2);
    if (width === 390) {
      const cdp = await page.context().newCDPSession(page);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y: touchY }] });
      for (let dy = 30; dy <= 180; dy += 30) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x, y: touchY - dy }] });
      }
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    } else {
      await page.mouse.move(x, touchY);
      await page.mouse.wheel(0, 220);
    }
    await page.waitForFunction(y => scrollY > y + 60, y, { timeout: 4000 });
    const rows = await page.locator(".steps button").all();
    assert.equal(rows.length, steps.length);
    for (const [i, button] of rows.entries()) {
      await button.press("Enter");
      assert(await button.evaluate(node => node === document.activeElement), "Keep focus on the selected step.");
      const box = await button.boundingBox();
      assert(box.width >= 24 && box.height >= 24, "A step is large enough to touch.");
      await frame.locator(".cb-dock").waitFor();
      assert.equal(await frame.locator(".cb-rail").count(), width === 390 ? 0 : 1);
      assert.equal(await frame.locator(".cb-surface").getAttribute("data-theme"), colorScheme);
      if (shots) {
        await page.evaluate(() => scrollTo(0, 0));
        await page.screenshot({ path: join(shots, `step-${i + 1}-${width}-${colorScheme}.png`), animations: "disabled" });
      }
      assert.equal(await below(), initialTop, "Changing the step must not move the next section.");
      assert.deepEqual((await beside()).at(-1), initialBoxes.at(-1), "Changing the step must not move the window.");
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

  const header = await browser.newPage({ colorScheme: "dark", reducedMotion: "reduce" });
  for (const width of [1440, 1280, 1024]) {
    await header.setViewportSize({ width, height: 900 });
    const edges = [];
    for (const [scene, path] of [["home", "/"], ["doc", "/docker.html"], ["404", "/404.html"]]) {
      await header.goto(`${base}${path}`);
      edges.push(await header.locator(".site-header").evaluate(node => [...node.querySelectorAll(".brand img, .nav-links a, .search-open, .version")].map(control => {
        const { left, right } = control.getBoundingClientRect();
        return [left, right];
      })));
      if (shots && width === 1440 && scene !== "404") {
        await header.locator(".site-header").screenshot({ path: join(shots, `header-${scene}-1440-dark.png`) });
      }
    }
    assert.deepEqual(edges.slice(1), [edges[0], edges[0]], `Header edges at ${width} px.`);
  }
  await header.close();

  for (const [width, height] of [[1440, 900], [1280, 800], [390, 844], [360, 800]]) {
    for (const colorScheme of ["light", "dark"]) {
      const page = await browser.newPage({ viewport: { width, height }, colorScheme, reducedMotion: "reduce" });
      await page.goto(`${base}/`);
      const frame = page.frameLocator(".session iframe");
      await page.locator("[data-play]").waitFor();
      if (shots && (width === 1440 || width === 390)) {
        await page.locator(".site-header").screenshot({ path: join(shots, `wordmark-${width}-${colorScheme}.png`) });
      }
      const inView = async (part, node) => {
        const box = await node.boundingBox();
        assert(box.y >= 0 && box.y + box.height <= height, `${part} fits in the first screen at ${width}×${height}.`);
      };
      await inView("The step list", page.locator(".steps"));
      await inView("The play control", page.locator("[data-play]"));
      for (const link of await page.locator(".hero .actions a").all()) await inView("Each link", link);
      if (width >= 390) {
        const rows = await page.locator(".hero .actions a").evaluateAll(all => new Set(all.map(node => node.getBoundingClientRect().top)).size);
        assert.equal(rows, 1, `The hero links are on one row at ${width} px.`);
      }
      const top = await page.locator(".session").evaluate(node => node.getBoundingClientRect().top);
      if (width >= 1264) {
        assert(top < 80, "The window starts under the site header.");
        assert.equal(await frame.locator(".cb-rail").count(), 1);
        for (const name of [/^Approve\b/, /^Send back\b/]) {
          const button = frame.getByRole("button", { name });
          const action = await button.boundingBox({ timeout: 5000 });
          assert(action.y + action.height <= height, `${name} fits in the first screen at ${width}×${height}.`);
          await button.click({ trial: true, timeout: 5000 });
        }
      } else {
        assert(top < height / 2, "The top of the window is in the first screen.");
        const lines = await page.locator(".hero h1").evaluate(node => {
          const text = node.firstChild;
          const range = document.createRange();
          const counts = new Map();
          for (const word of text.textContent.matchAll(/\S+/g)) {
            range.setStart(text, word.index);
            range.setEnd(text, word.index + word[0].length);
            const { top } = range.getBoundingClientRect();
            counts.set(top, (counts.get(top) ?? 0) + 1);
          }
          return [...counts.values()];
        });
        assert(lines.every(count => count > 1), `No word stands alone in the headline at ${width} px: ${lines}.`);
      }
      if (shots) await page.screenshot({ path: join(shots, `first-screen-${width}-${height}-${colorScheme}.png`) });
      if (width === 390) {
        await page.locator(".session").evaluate(node => window.scrollBy(0, node.getBoundingClientRect().top - document.querySelector(".site-header").offsetHeight));
      }
      if (width === 1440 || width === 390) {
        const composer = await frame.locator(".cb-editor").boundingBox();
        assert(composer.y + composer.height <= height, `The composer fits at ${width}×${height}.`);
      }
      await page.close();
    }
  }

  // The narrowest side by side view, with the room of a 17 px scrollbar, still shows the product's rail.
  const narrowest = await browser.newPage({ viewport: { width: 1264, height: 800 } });
  await narrowest.goto(`${base}/`);
  await narrowest.locator("[data-play]").waitFor();
  await narrowest.locator("main").evaluate(node => { node.style.paddingInlineEnd = "57px"; });
  await narrowest.waitForFunction(() => document.querySelector(".session").offsetWidth === 791);
  await narrowest.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  assert.equal(await narrowest.frameLocator(".session iframe").locator(".cb-rail").count(), 1);
  await narrowest.close();

  for (const path of ["**/opening.jsonl","**/assets/session/assets/site-replay-*.js"]) {
    for (const width of [1440, 390]) {
      const failed = await browser.newPage({ viewport: { width, height: 900 } });
      await failed.route(path, route => route.fulfill({ status: 404 }), { times: 1 });
      await failed.goto(`${base}/collab/`);
      const retry = failed.getByRole("button", { name: "Try again" });
      await retry.waitFor({ timeout: 5000 });
      await plainSteps(failed);
      if (shots) await failed.screenshot({ path: join(shots, `homepage-failed-${width}.png`) });
      await retry.press("Enter");
      await failed.locator("[data-play]:focus").waitFor();
      assert.equal(await failed.locator(".steps button").count(), steps.length);
      await failed.close();
    }
  }
  const noModule = await browser.newPage();
  await noModule.route("**/assets/home.js", route => route.fulfill({ status: 404 }));
  await noModule.goto(`${base}/`);
  await noModule.locator(".session").waitFor({ state: "hidden" });
  await plainSteps(noModule);
  await noModule.close();
} finally {
  await browser?.close();
  server.close();
}
