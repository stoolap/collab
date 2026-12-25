import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

/** collab's own files under src/tui, also from the copied workspace the checks run in. */
export const files = process.env.COLLAB_WEB_LOGO ? dirname(process.env.COLLAB_WEB_LOGO) : fileURLToPath(new URL("../../src/app/", import.meta.url));
const out = (verb, body, params = {}) => ({ t: 0, dir: "out", verb, params, body });
const blob = (bytes, mime) => [createHash("sha256").update(bytes).digest("hex"), out("b", Buffer.from(bytes).toString("base64"), mime ? { mime } : {})];
const open = id => out("o", { id, mode: "screen" });
const frame = (id, children) => out("f", { sf: id, s: 1, ops: [["add", "main", id, null, { id: "main", k: "col", c: children }]] });
const image = (id, blob, p = {}) => ({ id, k: "image", p: { blob, alt: id, ...p } });

export function brandRecording() {
  const [logo, logoBytes] = blob(readFileSync(join(files, "logo.svg")), "image/svg+xml");
  const [spin, spinBytes] = blob(readFileSync(join(files, "spin.svg")), "image/svg+xml");
  const css = readFileSync(join(files, "collab.css"), "utf8");
  return [logoBytes, spinBytes, open("brand"), out("s", { sf: "brand", name: "app", css }), frame("brand", [
    image("brand.logo", logo, { role: "collab.logo", w: 126, h: 119 }), image("brand.spin", spin, { role: "collab.spin", w: 18, h: 18 }),
  ])];
}

const ready = `(async (selector, count) => {
  const search = () => [...document.querySelectorAll('.tsp-surface')].flatMap(host => [...host.shadowRoot.querySelectorAll(selector)]);
  for (let i = 0; i < 120; i++) {
    const nodes = search();
    if (nodes.length === count && nodes.every(node => node.localName !== 'img' || node.complete && node.naturalWidth)) return;
    await new Promise(r => setTimeout(r, 20));
  }
  throw Error('Timed out waiting for ' + selector + ' (' + search().length + '/' + count + ')');
})`;

export const imagesReady = (evaluate, selector, count) => evaluate(`${ready}(${JSON.stringify(selector)}, ${count})`);

// A project path may hold `<…>` and `_`: the mention still links its whole path.
const attachedPath = "/home/member/project <not-html>/my_shots/attachments/Screenshot at 01.15.08.png";
const notePath = "~/shots/changes.webp";
const missingPath = "/tmp/missing.png";
const waitPath = "/tmp/wait.png";
const worktreePath = "/home/member/worktrees/review/shots/Connect screen.png";
const scratchPath = "/tmp/collab-scratch/connect.png";
const pathText = `[image: ${attachedPath} (open it with Read)] Screenshot from the review.\n\nAlso see \`${notePath}\`, ${missingPath}, and ${waitPath}.\n\nCompare [D–G](${encodeURI(worktreePath)}) with [A ve C](${scratchPath}).\n\nKeep src/web.rs, /tmp/vector.svg, and [/tmp/link.png](https://example.com).`;

export function pathRecording(panel) {
  const message = (id, who) => ({ id, k: "message", p: who ? { author: "@member" } : { side: "end", variant: "bubble" },
    c: [{ id: `${id}.body`, k: "md", p: { text: pathText } }] });
  const main = { id: "main", k: "col", c: [message("mine"), message("member", true)] };
  const layer = { id: "layer", k: "col", c: [{ id: "messages", k: "overlay", p: { side: "right", head: "Messages", size: "md" }, c: [message("reply", true)] }] };
  return [out("q", { q: "hello", v: [1], app: "test" }), out("o", { id: "paths", mode: "inline" }), out("f", { sf: "paths", s: 1,
    ops: (panel ? [main, layer] : [main]).map(node => ["add", node.id, "paths", null, node]) })];
}

export async function verifyPathPreview({ evaluate, send, harness, capture }) {
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const query = selector => `${root}.querySelector(${JSON.stringify(selector)})`;
  const attachment = id => `[data-id=${id}] .cb-path-image`;
  const labelled = (id, path) => `${attachment(id)}[role="link"][title=${JSON.stringify(path)}]`;
  await evaluate(`(async () => {
    const { readImagePreview } = await import('/src/link/image-preview.ts');
    const fetchOriginal = window.fetch;
    window.pathRequests = [];
    const canvas = document.createElement('canvas');
    canvas.width = 860; canvas.height = 480;
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#142235'; ctx.fillRect(0, 0, 860, 480);
    ctx.fillStyle = '#e0e9f3'; ctx.font = '25px sans-serif';
    ctx.fillText('Review screenshot', 36, 64);
    ctx.fillStyle = '#0073a3'; ctx.fillRect(36, 120, 350, 20);
    ctx.fillStyle = '#99b1c9'; ctx.fillRect(36, 155, 450, 12);
    const png = await new Promise(resolve => canvas.toBlob(resolve));
    window.fetch = (url, init) => {
      if (url !== '/image-preview') return fetchOriginal(url, init);
      const { path } = JSON.parse(init.body);
      const call = { url, method: init.method, token: init.headers['X-Collab-Image-Preview'], path, aborted: false };
      window.pathRequests.push(call);
      if (path === ${JSON.stringify(missingPath)}) return Promise.resolve(Response.json({ error: 'unavailable' }, { status: 404 }));
      if (path === ${JSON.stringify(waitPath)}) return new Promise((resolve, reject) => {
        init.signal.addEventListener('abort', () => { call.aborted = true; reject(init.signal.reason); }, { once: true });
      });
      return Promise.resolve(new Response(png, { headers: { 'Content-Length': String(png.size), 'Content-Type': png.type } }));
    };
    window.loadExampleImage = (path, signal) => readImagePreview({ token: 'a'.repeat(64), max_bytes: 2097152 }, path, signal);
    window.resetPathFixture = () => { window.fetch = fetchOriginal; delete window.loadExampleImage; };
  })()`);
  const draw = (panel, dark, enabled = true) => evaluate(`drawKind(${JSON.stringify(pathRecording(panel))}, ${dark}, 0,
    { height: 715, reader: true, imagePath: ${enabled ? "window.loadExampleImage" : "undefined"} })`);
  const requestCount = () => evaluate("window.pathRequests.length");
  try {
    await draw(false, false, false);
    assert.equal(await evaluate(`${root}.querySelectorAll('.cb-path-image').length`), 0);
    for (const [width, dark] of [[1100, false], [360, true], ...(capture ? [[1000, false], [1000, true], [390, false], [390, true]] : [])]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 715, deviceScaleFactor: 1, mobile: false });
      const stem = `image-path-${width}-${dark ? "dark" : "light"}`;
      const requests = await requestCount();
      await draw(false, dark);
      assert.equal(await requestCount(), requests, "drawing the stream requests no image");
      const links = await evaluate(`Array.from(${root}.querySelectorAll('[data-id=mine] .cb-path-image'), node => node.textContent)`);
      assert.deepEqual(links, [attachedPath, notePath, missingPath, waitPath, "D–G", "A ve C"]);
      assert.equal(await evaluate(`${query("[data-id=member] a")}?.href`), "https://example.com/");
      const { x, y } = await evaluate(`(() => {
        const name = ${query(labelled("mine", worktreePath))};
        const root = name.getRootNode();
        name.scrollIntoView({ block: 'nearest' });
        for (const rect of name.getClientRects()) {
          const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2;
          if (name.contains(root.elementFromPoint(x, y))) return { x, y };
        }
        throw Error('The image path is not visible');
      })()`);
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
      assert.equal(await requestCount(), requests, "hover in the stream requests no image");
      if (capture) await capture(`${stem}-stream`);
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
      assert.equal(await requestCount(), requests + 1, `click requests the image at ${width}px`);
      await imagesReady(evaluate, "dialog[open] img", 1);
      assert.deepEqual(await evaluate(`(() => {
        const preview = ${query(".cb-img-preview")};
        return [Math.round(preview.getBoundingClientRect().width), preview.querySelector('button[aria-label="Close"]')?.dataset.tip];
      })()`), [Math.min(width, 960), "Close  Esc"]);
      assert.deepEqual(await evaluate("window.pathRequests.at(-1)"), { url: "/image-preview", method: "POST", token: "a".repeat(64), path: worktreePath, aborted: false });
      if (capture) await capture(`${stem}-open`);
      await harness("key", "Escape");
      await imagesReady(evaluate, "dialog[open]", 0);
      assert.ok(await evaluate(`${root}.activeElement?.matches('.cb-ime')`), "closing an image opened by pointer returns focus to the key field");
      const beforeReply = await requestCount();
      await draw(true, dark);
      await imagesReady(evaluate, "[data-id=reply] .cb-path-image", 6);
      assert.equal(await requestCount(), beforeReply, "drawing the reply panel requests no image");
      const replyPoint = await evaluate(`window.centerOf(${JSON.stringify("[data-id=reply] code .cb-path-image")})`);
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...replyPoint });
      assert.equal(await requestCount(), beforeReply, "hover in the reply panel requests no image");
      if (capture) await capture(`${stem}-reply`);
      await evaluate(`${query("[data-id=reply] code .cb-path-image")}.focus()`);
      await harness("key", "Enter");
      await imagesReady(evaluate, "dialog[open] img", 1);
      assert.equal(await evaluate("window.pathRequests.at(-1).path"), notePath);
      await harness("key", "Escape");
      await imagesReady(evaluate, "dialog[open]", 0);
      assert.equal(await evaluate(`${root}.activeElement?.textContent`), notePath);
      await evaluate(`${query(labelled("reply", scratchPath))}.focus()`);
      await harness("key", "Enter");
      await imagesReady(evaluate, "dialog[open] img", 1);
      assert.equal(await evaluate("window.pathRequests.at(-1).path"), scratchPath);
      await harness("key", "Escape");
      await imagesReady(evaluate, "dialog[open]", 0);
      assert.equal(await evaluate(`${root}.activeElement?.textContent`), "A ve C");
      assert.deepEqual(await evaluate("window.kindEvents"), [], "the image link sends nothing to the program");
    }
    for (const dark of [false, true]) {
      await draw(true, dark);
      await evaluate(`${query(`[title=${JSON.stringify(missingPath)}]`)}.focus()`);
      await harness("key", "Enter");
      await imagesReady(evaluate, 'dialog[open] [role="alert"]', 1);
      assert.equal(await evaluate(`${query('dialog[open] [role="alert"]')}.textContent`), "Not found or not readableCheck that it exists and that you may read it, then open it again.");
      await capture?.(`image-read-failed-${dark ? "dark" : "light"}`);
      await harness("key", "Escape");
      await imagesReady(evaluate, "dialog[open]", 0);
    }
    await evaluate(`${query(`[title=${JSON.stringify(waitPath)}]`)}.focus()`);
    await harness("key", "Enter");
    await imagesReady(evaluate, "dialog[open] .cb-img-status", 1);
    await harness("key", "Escape");
    await imagesReady(evaluate, "dialog[open]", 0);
    assert.equal(await evaluate("window.pathRequests.at(-1).aborted"), true);
    console.log("Chromium: local image paths in the stream and reply panel preserve their spelling; click, Enter, Esc, focus, error and cancellation passed");
  } finally {
    await evaluate("window.resetPathFixture()");
  }
}

export async function verifyImages(evaluate, capture, requests) {
  assert.equal(await evaluate(`(async () => {
    const icon = document.querySelector('link[rel="icon"][type="image/svg+xml"]');
    if (!icon) return null;
    const image = new Image();
    image.src = icon.href;
    await image.decode();
    return new URL(image.src).pathname;
  })()`), "/assets/favicon.svg", "The framework page loads the same tab icon under its CSP");
  const fixture = readFileSync(new URL("../fixtures/kinds/image.jsonl", import.meta.url), "utf8").trim().split("\n").map(JSON.parse);
  const png = fixture.find(record => record.verb === "b");
  const [checker, raster] = blob(Buffer.from(png.body, "base64"));
  const large = Buffer.from(png.body, "base64");
  large.writeUInt32BE(4097, 16);
  const [oversize, largeRaster] = blob(large);
  const url = "https://tsp-test-load.invalid/image";
  const localUrl = `${await evaluate("location.origin")}/assets/favicon.svg?from-content`;
  const vector = (inside, attrs = "") => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20" ${attrs}>${inside}</svg>`;
  const script = "window.imageRan=true";
  const [live, vectorBytes] = blob(vector(`<defs><linearGradient id="paint"><stop stop-color="red"/></linearGradient></defs>
    <rect class="tile" width="20" height="20" fill="url(#paint)" stroke="url(${url}/paint)"/>
    <use href="${url}/use"/><image href="${url}/linked"/><foreignObject><img xmlns="http://www.w3.org/1999/xhtml" src="${url}/html"/></foreignObject>
    <script>${script}</script>`, `onload="${script}"`));
  const [styled, styledBytes] = blob(vector(`<style>@import url('${url}/style'); rect { fill: red }</style>
    <image href="${localUrl}"/><script>${script}</script><rect width="20" height="20"/>`, `onload="${script}"`));
  const [tooBig, tooBigBytes] = blob(vector(`<!--${" ".repeat(256 * 1024)}-->`));
  const draw = records => evaluate(`window.drawRecording(${JSON.stringify(records)}, null)`);
  const send = records => evaluate(`(${JSON.stringify(records)}).forEach(record => window.recording.accept(record))`);
  await evaluate("window.imageRan = false");
  await draw([vectorBytes, styledBytes, largeRaster, tooBigBytes, open("assets"), frame("assets", [
    image("early", live), image("copy", live), image("separate", styled), image("late", checker, { href: `${url}/node` }),
    image("large", oversize), image("big-svg", tooBig), image("url", localUrl),
    { id: "label", k: "text", p: { text: "stable" } },
  ])]);
  await imagesReady(evaluate, ".cb-img-frame,.cb-img-svg", 3);
  await evaluate(`void (window.stableImageLabel = document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id=label]'))`);
  await send([raster]);
  await imagesReady(evaluate, ".cb-img-frame,.cb-img-svg", 4);
  assert.deepEqual(await evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const a = root.querySelector('[data-id=early] .tile'), b = root.querySelector('[data-id=copy] .tile');
    const local = element => element.getAttribute('fill') === 'url(#' + element.closest('svg').querySelector('linearGradient').id + ')';
    return { local: local(a) && local(b) && a.getAttribute('fill') !== b.getAttribute('fill'),
      bad: !!root.querySelector('.cb-img-svg :is(script,image,foreignObject,use[href],[stroke]),.cb-img-svg[onload]'),
      stable: root.querySelector('[data-id=label]') === window.stableImageLabel,
      missing: [...root.querySelectorAll('.cb-image.missing')].map(node => node.dataset.id), ran: window.imageRan,
      raster: root.querySelector('[data-id=late] img').naturalWidth };
  })()`), { local: true, bad: false, stable: true, missing: ["large", "big-svg", "url"], ran: false, raster: 48 });
  await send([out("x", { id: "assets" }), open("again"), frame("again", [image("shared", checker)])]);
  await imagesReady(evaluate, ".cb-img-frame", 1);
  await draw([open("isolated"), frame("isolated", [image("not-shared", checker)])]);
  assert.equal(await evaluate("document.querySelector('.tsp-surface').shadowRoot.querySelectorAll('.cb-image.missing').length"), 1);
  await draw([vectorBytes, open("gallery"), frame("gallery", [image("first", live), image("second", checker)])]);
  await imagesReady(evaluate, "[data-id=first] .cb-img-open", 1);
  const gallery = selector => `document.querySelector('.tsp-surface').shadowRoot.querySelector(${JSON.stringify(selector)})`;
  await evaluate(`${gallery("[data-id=first] .cb-img-open")}.click()`);
  await imagesReady(evaluate, "dialog[open] .cb-img-svg", 1);
  assert.equal(await evaluate(`!!${gallery(".cb-img-next")}`), false, "the pending sibling is not yet in the gallery");
  await send([raster]);
  await imagesReady(evaluate, "[data-id=second] .cb-img-frame", 1);
  await imagesReady(evaluate, "dialog[open] .cb-img-next", 1);
  assert.equal(await evaluate(`${gallery(".cb-img-count")}.textContent`), "1 / 2");
  await evaluate(`${gallery(".cb-img-next")}.click()`);
  await imagesReady(evaluate, "dialog[open] img", 1);
  assert.equal(await evaluate(`${gallery(".cb-img-title")}.textContent`), "second");
  await send([out("f", { sf: "gallery", s: 2, ops: [["set", "second", { blob: null, alt: "Image gone" }]] })]);
  await imagesReady(evaluate, "dialog", 0);
  assert.equal(await evaluate(`!!${gallery("[data-id=second].missing")}`), true, "removing the selected blob closes the viewer, not the node");
  const encodings = await evaluate(`(() => {
    const canvas = document.createElement('canvas');
    canvas.width = 12;
    canvas.height = 9;
    canvas.getContext('2d').fillRect(0, 0, 12, 9);
    return ['image/jpeg', 'image/webp'].map(mime => canvas.toDataURL(mime));
  })()`);
  assert.ok(encodings[0].startsWith("data:image/jpeg;"));
  assert.ok(encodings[1].startsWith("data:image/webp;"));
  const formats = [...encodings.map(src => src.split(",")[1]), "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"];
  const extra = formats.map(data => blob(Buffer.from(data, "base64"), "image/png"));
  await draw([...extra.map(([, msg]) => msg), open("formats"), frame("formats", extra.map(([id], i) => image(`format-${i}`, id)))]);
  await imagesReady(evaluate, ".cb-img-frame", 3);
  // JPEG, WebP and GIF decode from blob: addresses under the live page's img-src.
  assert.deepEqual(await evaluate(`Array.from(document.querySelector('.tsp-surface').shadowRoot.querySelectorAll('img'),
    img => [img.src.startsWith('blob:'), img.naturalWidth])`), [[true, 12], [true, 12], [true, 1]]);
  assert.ok(!requests.some(request => request.startsWith(url)), "SVG must not request external resources");
  assert.ok(!requests.includes(localUrl), "Content images must not request same-origin resources");
  for (const dark of [false, true]) {
    await evaluate(`window.drawRecording(${JSON.stringify(brandRecording())}, null, ${dark})`);
    await imagesReady(evaluate, ".cb-img-svg", 2);
    const animated = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const logo = root.querySelector('[data-role="collab.logo"] svg');
      const spin = root.querySelector('[data-role="collab.spin"] rect');
      return {
        bloom: getComputedStyle(logo.querySelector('circle')).animationName.endsWith('collab-bloom'),
        gather: getComputedStyle(logo.querySelector('g')).animationName.endsWith('collab-gather'),
        finite: logo.getAnimations({ subtree: true }).every(animation => Number.isFinite(animation.effect.getTiming().iterations)),
        spinner: getComputedStyle(spin).animationName.endsWith('collab-pix'),
      };
    })()`);
    assert.deepEqual(animated, { bloom: true, gather: true, finite: true, spinner: true });
    await evaluate("new Promise(resolve => setTimeout(resolve, 1500))");
    await capture(dark ? "image-brand-dark" : "image-brand");
  }
  console.log("Chromium: raster, early and late blobs, isolation, SVG allowlist, live styles and gallery updates passed");
}

export async function verifyPreview({ evaluate, send, click, harness, capture }) {
  // Make a decoded image much larger than either viewport or its thumbnail.
  const png = await evaluate(`(() => {
    const canvas = document.createElement('canvas');
    canvas.width = 1600; canvas.height = 900;
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#182537'; ctx.fillRect(0, 0, 1600, 900);
    ctx.fillStyle = '#e8edf4'; ctx.font = '20px monospace';
    for (let y = 40; y < 900; y += 40) ctx.fillText('Review log · Check ' + y + ' passed', 32, y);
    return canvas.toDataURL().split(',')[1];
  })()`);
  const [asset, bytes] = blob(Buffer.from(png, "base64"), "image/png");
  const thumb = (id, p) => image(id, asset, { w: 250, ...p });
  const add = node => ["add", node.id, "preview", null, node];
  const update = (s, ops) => out("f", { sf: "preview", s, ops });
  const panel = add({ id: "layer", k: "col", c: [{ id: "messages", k: "overlay",
    p: { side: "right", head: "Messages", size: "md", actions: { outside: "close-messages" } },
    c: [thumb("message-image")] }] });
  const review = { id: "review", k: "card", p: { head: "Review: finished task", collapsible: true, actions: { click: "toggle" } }, c: [
    { ...thumb("first"), c: [{ id: "child", k: "button", p: { text: "Details", actions: { click: "details" } } }] },
    thumb("second", { actions: { click: "zoom" } }), thumb("custom", { actions: { click: "custom" } }),
  ] };
  const conversation = [
    add({ id: "main", k: "col", c: [
      ...Array.from({ length: 46 }, (_, i) => ({ id: `line-${i}`, k: "text", p: { text: `Conversation line ${i}` } })),
      thumb("conversation-image"), { id: "destination", k: "col" }, review,
    ] }),
    add({ id: "dock", k: "col", c: [{ id: "draft", k: "editor", p: { text: "unsent draft", cursor: 12, sendable: true } }] }),
    ["focus", "draft"],
  ];
  const draw = (ops, dark = false) => evaluate(`window.drawKind(${JSON.stringify([
    out("q", { q: "hello", v: [1], app: "tests", features: ["edit", "send"] }), bytes,
    out("o", { id: "preview", mode: "inline" }), update(1, ops),
  ])}, ${dark}, 0, { height: 740, reader: true })`);
  const accept = record => evaluate(`window.kind.accept(${JSON.stringify(record)})`);
  const query = selector => `document.querySelector('.tsp-surface').shadowRoot.querySelector(${JSON.stringify(selector)})`;
  const focusedLabel = () => evaluate("document.querySelector('.tsp-surface').shadowRoot.activeElement?.getAttribute('aria-label')");
  const events = () => evaluate("window.kindEvents");
  const key = name => harness("key", name);
  const trigger = id => `[data-id="${id}"] .cb-img-open`;
  const control = name => `[aria-label="${name}"]`;
  const openImage = async title => {
    await imagesReady(evaluate, "dialog[open] img", 1);
    assert.equal(await evaluate(`${query(".cb-img-title")}.textContent`), title);
  };
  const closed = () => imagesReady(evaluate, "dialog[open]", 0);
  const width = () => evaluate(`${query(".cb-img-photo")}.getBoundingClientRect().width`);
  const setViewport = width => send("Emulation.setDeviceMetricsOverride", { width, height: 740, deviceScaleFactor: 1, mobile: false });

  await setViewport(1100);
  await draw(conversation);
  await imagesReady(evaluate, ".cb-main img", 4);
  await send("Page.bringToFront");
  await send("Browser.grantPermissions", { origin: await evaluate("location.origin"),
    permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"] });
  await evaluate("navigator.clipboard.writeText('clipboard text')");
  const photo = trigger("conversation-image");
  await evaluate(`(() => { ${query(photo)}.scrollIntoView({ block: 'center' }); ${query(photo)}.focus({ preventScroll: true }); })()`);
  const readerState = () => evaluate(`[${query(".cb-main-viewport")}.scrollTop, ${query('[data-id="draft"]')}.textContent]`);
  const state = await readerState();
  assert.ok(state[0] > 0);
  assert.match(state[1], /unsent draft/);
  assert.equal(await focusedLabel(), "conversation-image");
  for (const opener of ["Enter", " "]) {
    await key(opener);
    await openImage("conversation-image");
    assert.equal(await focusedLabel(), "Close");
    await key("Tab");
    assert.equal(await focusedLabel(), "Zoom out");
    await key("Shift+Tab");
    assert.equal(await focusedLabel(), "Close");
    await harness("type", "x");
    await evaluate(`(${query("dialog[open]")}).addEventListener('paste', event => { window.previewPasted = event.clipboardData.getData('text'); }, { once: true })`);
    await key("Meta+v");
    assert.equal(await evaluate("window.previewPasted"), "clipboard text");
    await evaluate("delete window.previewPasted");
    await key("Escape");
    await closed();
    assert.equal(await focusedLabel(), "conversation-image");
    assert.deepEqual(await readerState(), state);
  }
  assert.deepEqual(await events(), [], "local keyboard input does not edit, submit or stop the program");
  await click("draft");
  await evaluate(`void (window.draftFocus = document.querySelector('.tsp-surface').shadowRoot.activeElement)`);
  const beforeMouse = await readerState();
  await click(photo);
  await openImage("conversation-image");
  await click(control("Close"));
  await closed();
  assert.equal(await evaluate("document.querySelector('.tsp-surface').shadowRoot.activeElement === window.draftFocus"), true);
  assert.deepEqual(await readerState(), beforeMouse);
  await click(photo);
  await openImage("conversation-image");
  await accept(update(2, [["move", "conversation-image", "destination", null]]));
  await openImage("conversation-image");
  await accept(update(3, [["del", "conversation-image"]]));
  await closed();

  for (const viewport of [1100, 360]) for (const dark of [false, true]) {
    await setViewport(viewport);
    await draw([add({ id: "main", k: "col", c: [review] })], dark);
    await imagesReady(evaluate, ".cb-main img", 3);
    const tag = `${viewport}-${dark ? "dark" : "light"}`;
    await capture(`preview-closed-${tag}`);
    await click("child");
    await click('[data-id="custom"] img');
    await closed();
    assert.deepEqual(await events(), [
      { ev: "action", act: "details", id: "child", sf: "preview" },
      { ev: "action", act: "custom", id: "custom", sf: "preview" },
    ], "the child and custom image actions do not also activate the review card");
    await click(trigger("second"));
    await openImage("second");
    assert.equal(await evaluate(`getComputedStyle(${query(".cb-img-preview button")}).backgroundColor`),
      dark ? "rgb(21, 27, 35)" : "rgb(255, 255, 255)", "image controls use the floating surface fill");
    await click(".cb-img-prev");
    await openImage("first");
    await click(".cb-img-next");
    await openImage("second");
    await key("ArrowLeft");
    await openImage("first");
    const fitted = await width();
    assert.ok(fitted > 250 && fitted <= viewport);
    await capture(`preview-fit-${tag}`);
    await click(control("Actual size"));
    assert.equal(await width(), 1600);
    await capture(`preview-actual-${tag}`);
    for (const [type, x, y, buttons] of [["mousePressed", 150, 300, 1], ["mouseMoved", 70, 210, 1], ["mouseReleased", 70, 210, 0]]) {
      await send("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons, clickCount: 1 });
    }
    assert.deepEqual(await evaluate(`[${query(".cb-img-stage")}.scrollLeft, ${query(".cb-img-stage")}.scrollTop]`), [80, 90]);
    await click(control("Fit to window"));
    assert.equal(await width(), fitted);
    await key("ArrowRight");
    await openImage("second");
    // This point is in the dialog padding, outside both the image and the controls.
    for (const type of ["mousePressed", "mouseReleased"]) {
      await send("Input.dispatchMouseEvent", { type, x: 2, y: 2, button: "left", clickCount: 1 });
    }
    await closed();
    assert.equal((await events()).length, 2, "preview controls and backdrop do not activate the review card");
    await click(".cb-card-head");
    assert.equal((await events()).at(-1)?.ev, "toggle", "the review card itself can still fold");
  }

  for (const viewport of [360, 1440]) {
    await setViewport(viewport);
    await draw([...conversation, panel]);
    await imagesReady(evaluate, '[data-id="message-image"] img', 1);
    await click(trigger("message-image"));
    await openImage("message-image");
    const fitted = await width();
    await click(control("Zoom in"));
    assert.ok(await width() > fitted);
    await click(control("Close"));
    await closed();
    assert.equal(await evaluate(`${query(".cb-ov-title")}.textContent`), "Messages");
    assert.deepEqual(await events(), [], `preview does not dismiss Messages at ${viewport}px`);
    await click(trigger("message-image"));
    await openImage("message-image");
    await evaluate("window.kind.dispose()");
    await closed();
  }
  console.log("Chromium: real preview input works in the conversation, a review card and Messages");
}
