import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";

const files = new URL("../../src/tui/", import.meta.url);
const out = (verb, body, params = {}) => ({ t: 0, dir: "out", verb, params, body });
const blob = (bytes, mime) => [createHash("sha256").update(bytes).digest("hex"), out("b", Buffer.from(bytes).toString("base64"), mime ? { mime } : {})];
const open = id => out("o", { id, mode: "screen" });
const frame = (id, children) => out("f", { sf: id, s: 1, ops: [["add", "main", id, null, { id: "main", k: "col", c: children }]] });
const image = (id, blob, p = {}) => ({ id, k: "image", p: { blob, alt: id, ...p } });

export function brandRecording() {
  const [logo, logoBytes] = blob(readFileSync(new URL("logo.svg", files)), "image/svg+xml");
  const [spin, spinBytes] = blob(readFileSync(new URL("spin.svg", files)), "image/svg+xml");
  const css = readFileSync(new URL("collab.css", files), "utf8");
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
  await imagesReady(evaluate, ".sf-img-frame,.sf-img-svg", 3);
  await evaluate(`void (window.stableImageLabel = document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id=label]'))`);
  await send([raster]);
  await imagesReady(evaluate, ".sf-img-frame,.sf-img-svg", 4);
  assert.deepEqual(await evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const a = root.querySelector('[data-id=early] .tile'), b = root.querySelector('[data-id=copy] .tile');
    const local = element => element.getAttribute('fill') === 'url(#' + element.closest('svg').querySelector('linearGradient').id + ')';
    return { local: local(a) && local(b) && a.getAttribute('fill') !== b.getAttribute('fill'),
      bad: !!root.querySelector('.sf-img-svg :is(script,image,foreignObject,use[href],[stroke]),.sf-img-svg[onload]'),
      stable: root.querySelector('[data-id=label]') === window.stableImageLabel,
      missing: [...root.querySelectorAll('.sf-image.missing')].map(node => node.dataset.id), ran: window.imageRan,
      raster: root.querySelector('[data-id=late] img').naturalWidth };
  })()`), { local: true, bad: false, stable: true, missing: ["large", "big-svg", "url"], ran: false, raster: 48 });
  await send([out("x", { id: "assets" }), open("again"), frame("again", [image("shared", checker)])]);
  await imagesReady(evaluate, ".sf-img-frame", 1);
  await draw([open("isolated"), frame("isolated", [image("not-shared", checker)])]);
  assert.equal(await evaluate("document.querySelector('.tsp-surface').shadowRoot.querySelectorAll('.sf-image.missing').length"), 1);
  await draw([vectorBytes, open("gallery"), frame("gallery", [image("first", live), image("second", checker)])]);
  await imagesReady(evaluate, "[data-id=first] .sf-img-open", 1);
  const gallery = selector => `document.querySelector('.tsp-surface').shadowRoot.querySelector(${JSON.stringify(selector)})`;
  await evaluate(`${gallery("[data-id=first] .sf-img-open")}.click()`);
  await imagesReady(evaluate, "dialog[open] .sf-img-svg", 1);
  assert.equal(await evaluate(`!!${gallery(".sf-img-next")}`), false, "the pending sibling is not yet in the gallery");
  await send([raster]);
  await imagesReady(evaluate, "[data-id=second] .sf-img-frame", 1);
  await imagesReady(evaluate, "dialog[open] .sf-img-next", 1);
  assert.equal(await evaluate(`${gallery(".sf-img-count")}.textContent`), "1 / 2");
  await evaluate(`${gallery(".sf-img-next")}.click()`);
  await imagesReady(evaluate, "dialog[open] img", 1);
  assert.equal(await evaluate(`${gallery(".sf-img-title")}.textContent`), "second");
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
  await imagesReady(evaluate, ".sf-img-frame", 3);
  // JPEG, WebP and GIF decode from blob: addresses under the live page's img-src.
  assert.deepEqual(await evaluate(`Array.from(document.querySelector('.tsp-surface').shadowRoot.querySelectorAll('img'),
    img => [img.src.startsWith('blob:'), img.naturalWidth])`), [[true, 12], [true, 12], [true, 1]]);
  assert.ok(!requests.some(request => request.startsWith(url)), "SVG must not request external resources");
  assert.ok(!requests.includes(localUrl), "Content images must not request same-origin resources");
  for (const dark of [false, true]) {
    await evaluate(`window.drawRecording(${JSON.stringify(brandRecording())}, null, ${dark})`);
    await imagesReady(evaluate, ".sf-img-svg", 2);
    const animated = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const logo = root.querySelector('[data-role="collab.logo"] circle');
      const spin = root.querySelector('[data-role="collab.spin"] rect');
      return [getComputedStyle(logo).animationName.includes('collab-bloom'), getComputedStyle(spin).animationName.includes('collab-pix')];
    })()`);
    assert.deepEqual(animated, [true, true]);
    await evaluate("new Promise(resolve => setTimeout(resolve, 1500))");
    await capture(dark ? "image-brand-dark" : "image-brand");
  }
  console.log("Chromium: raster, early and late blobs, isolation, SVG allowlist, live styles and gallery updates passed");
}
