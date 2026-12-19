import assert from "node:assert/strict";
import { corpusScene } from "./recording-browser.mjs";

function measure(root) {
  const rows = [...root.querySelectorAll(".cb-main .cb-message")];
  const addressed = rows.filter(row => row.classList.contains("for-me"));
  const bubble = addressed[0].querySelector(".cb-msg-body");
  const q = bubble.querySelector(".cb-msg-quote");
  const long = addressed[1].querySelector(".cb-msg-quote span");
  const md = bubble.querySelector(".cb-md");
  const body = getComputedStyle(bubble);
  const quote = getComputedStyle(q);
  const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  const luminance = (ink, under) => {
    canvas.clearRect(0, 0, 1, 1);
    for (const color of [under, ink].filter(Boolean)) {
      canvas.fillStyle = color;
      canvas.fillRect(0, 0, 1, 1);
    }
    return [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3).reduce((sum, byte, i) => {
      const v = byte / 255;
      return sum + [0.2126, 0.7152, 0.0722][i] * (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    }, 0);
  };
  const fill = luminance(body.backgroundColor);
  const contrast = ink => {
    const lum = luminance(ink, body.backgroundColor);
    return (Math.max(lum, fill) + .05) / (Math.min(lum, fill) + .05);
  };
  const normal = rows.filter(row => !row.classList.contains("for-me"));
  const shapes = addressed.map(row => {
    const body = row.querySelector(".cb-msg-body");
    const style = getComputedStyle(body), tail = getComputedStyle(body, "::before");
    return { variant: row.dataset.variant, fill: style.backgroundColor, corner: style.borderTopLeftRadius,
      tail: tail.content, tailFill: tail.backgroundColor, pad: style.padding };
  });
  return { shapes, plain: addressed[2].querySelector(".cb-msg-quote") === null, table: !!addressed[3].querySelector("table"),
    ordinary: normal.map(row => getComputedStyle(row.querySelector(".cb-msg-body")).backgroundColor),
    quote: q.textContent, tooltip: q.title, accessible: q.getAttribute("aria-label"), type: [quote.fontSize, quote.lineHeight],
    gap: md.getBoundingClientRect().top - q.getBoundingClientRect().bottom, icon: q.querySelector("svg").getBoundingClientRect().width,
    ellipsis: getComputedStyle(long).textOverflow === "ellipsis" && long.scrollWidth > long.clientWidth,
    text: md.textContent, time: addressed[0].querySelector(".cb-msg-time").textContent,
    status: addressed[0].querySelector(".cb-msg-status")?.textContent,
    accentBar: getComputedStyle(md).borderLeftWidth, innerPad: getComputedStyle(md).paddingLeft,
    overflow: rows[0].closest(".cb-main-viewport").scrollWidth - rows[0].closest(".cb-main-viewport").clientWidth,
    contrast: [contrast(body.color), contrast(quote.color), contrast(getComputedStyle(md.querySelector("a")).color)],
    code: contrast(getComputedStyle(md.querySelector("code")).backgroundColor),
  };
}

export async function verifyAddressedPosts({ corpus, shots, send, capture, evaluate }) {
  if (!corpus) return;
  for (const width of [1100, 390]) for (const dark of [false, true]) {
    const name = `addressed-${width}-${dark ? "dark" : "light"}`;
    const scene = corpusScene(corpus, width === 390 ? "browser-addressed-phone" : "browser-addressed");
    await send("Emulation.setDeviceMetricsOverride", { width, height: 1000, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(scene)}, null, ${dark}, true)`);
    const root = `document.querySelector('.tsp-surface').shadowRoot`;
    const actual = await evaluate(`(${measure})(${root})`);
    const fill = actual.shapes[0].fill;
    assert.ok(actual.ordinary.every(color => color !== fill), `${name}: only addressed bubbles are blue (${actual.ordinary} vs ${fill})`);
    assert.ok(actual.shapes.every(body => body.fill === fill), name);
    assert.deepEqual(actual.shapes.map(({ variant, corner, tail }) => [variant, corner, tail]), Array.from({ length: 4 }, (_, i) =>
      width === 390 || i === 3 ? ["auto", "12px", "none"] : ["bubble", "0px", '\"\"']), name);
    if (width !== 390) assert.equal(actual.shapes[0].tailFill, fill, name);
    assert.equal(actual.overflow, 0, name);
    assert.ok(actual.plain && actual.table && actual.ellipsis, `${name}: plain post, table and clipped quote`);
    assert.deepEqual(actual.type, ["13px", "18px"], name);
    assert.deepEqual([actual.gap, actual.icon, actual.accentBar, actual.innerPad], [4, 14, "0px", "0px"], name);
    assert.equal(actual.quote, "Make the new bubble easier to read in both themes.");
    assert.equal(actual.tooltip, actual.quote);
    assert.equal(actual.accessible, "Answered message");
    assert.equal(actual.text, "The preview is ready. See the notes.");
    assert.match(actual.time, /23:41 · answer/);
    assert.equal(actual.status, "for you");
    assert.ok(actual.contrast.every((ratio, i) => ratio >= [7, 4.5, 4.5][i]), `${name}: body, quote and link contrast ${actual.contrast}`);
    assert.ok(actual.code > 1.1, `${name}: inline code has a visible fill`);
    console.log(`Chromium: ${name} body / quote / link ${actual.contrast.map(ratio => ratio.toFixed(2)).join(" / ")}:1`);

    const copy = `${root}.querySelector('.cb-message.for-me [data-act="copy"]')`;
    const { x, y } = await evaluate(`(() => {
      const box = ${copy}.getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    })()`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    if (shots) await capture(name);
    await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
      writeText: async text => { window.addressedCopy = text; },
    } });
    ${copy}.click()`);
    try {
      assert.equal(await evaluate(`window.addressedCopy`),
        '@robin re #10 ("Make the new bubble easier to read in both themes."): The `preview` is ready. See [the notes](https://example.test/notes).');
    } finally {
      await evaluate("delete navigator.clipboard; delete window.addressedCopy");
    }
  }
}
