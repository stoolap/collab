import assert from "node:assert/strict";
import { corpusScene } from "./recording-browser.mjs";

export async function verifySignalCards({ corpus, evaluate, send, shots, capture }, { clickKind, harness }) {
  if (!corpus) return;
  const records = corpusScene(corpus, "browser-notices");
  const { sf, s } = records.filter(record => record.verb === "f").at(-1).body;
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const stack = `${root}.querySelector('.cb-toast-layer')`;
  const tick = () => evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
  const move = (x, y) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const frame = (sequence, ops) => evaluate(`window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf, s: sequence, ops } })})`);
  const copy = ["add", "dock.local-copy", "dock", null, { id: "dock.local-copy", k: "toast", p: {
    text: "Copied", sub: "SavedHeaders.ts", signal: { kind: "copy" }, tone: "success",
  } }];
  const panel = ["add", "layer.notice-check", "layer", null, { id: "layer.notice-check", k: "overlay", p: { side: "right", head: "Spend" }, c: [
    { id: "layer.notice-check.row", k: "text", p: { text: "A panel docked beside the conversation." } },
  ] }];
  const inspect = () => evaluate(`(() => {
    const stack = ${stack}, root = stack.getRootNode(), cards = [...stack.querySelectorAll('.cb-notice')];
    const area = stack.parentElement.getBoundingClientRect(), bar = root.querySelector('.cb-member-bar').getBoundingClientRect();
    const card = cards[0]?.getBoundingClientRect();
    const style = css => getComputedStyle(cards[0].querySelector(css));
    return { captions: cards.map(el => el.querySelector('.cb-notice-caption').textContent),
      gap: cards.length < 2 ? null : cards[1].getBoundingClientRect().top - card.bottom,
      box: card && { width: card.width, top: card.top - bar.bottom, gutter: area.right - card.right }, area: area.width,
      captionSize: card && style('.cb-notice-caption').fontSize, previewSize: cards[0]?.querySelector('.cb-notice-preview') && style('.cb-notice-preview').fontSize,
      more: stack.querySelector('.cb-notice-more')?.textContent, action: cards[0]?.querySelector('.cb-notice-open')?.getAttribute('aria-label'),
      avatar: !!cards[0]?.querySelector('.cb-avatar .av-pixel'), covered: stack.hidden,
      paused: stack.hasAttribute('data-paused'), beside: root.querySelector('[data-id="layer.notice-check"]')?.hasAttribute('data-beside'),
    };
  })()`);
  async function draw(width, dark) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 850, deviceScaleFactor: 1, mobile: false });
    await move(0, 0);
    await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true, height: 850, liveMemberBar: true })`);
  }
  for (const dark of [false, true]) {
    const theme = dark ? "dark" : "light";
    await draw(1440, dark);
    const desktop = await inspect();
    assert.deepEqual(desktop.captions, ["pebble → you · answer", "Task 2650 · finished · finch", "Task 2651 · sent back · pebble"]);
    assert.deepEqual(desktop.box, { width: 312, top: 12, gutter: 12 });
    assert.ok(desktop.gap === 8 && desktop.action === "Open" && desktop.avatar);
    assert.equal(desktop.captionSize, "10.5px");
    assert.equal(desktop.previewSize, "12.5px");
    if (shots) await capture(`signal-stack-1440-${theme}`);

    const hover = await evaluate(`window.centerOf('.cb-notice-open')`);
    await move(hover.x, hover.y);
    await tick();
    const style = property => evaluate(`getComputedStyle(${stack}.querySelector('.cb-notice-life')).${property}`);
    assert.equal(await style("animationPlayState"), "paused");
    const transform = await style("transform");
    await tick();
    assert.equal(await style("transform"), transform);
    if (shots) await capture(`signal-stack-hover-1440-${theme}`);
    await clickKind(".cb-notice-dismiss");
    assert.deepEqual((await inspect()).captions, desktop.captions.slice(1));

    await draw(1440, dark);
    await frame(s + 1, [panel, copy]);
    await tick();
    await evaluate(`Promise.allSettled([...${root}.querySelectorAll('.cb-main-area, .cb-ov-card')].flatMap(el => el.getAnimations().map(a => a.finished)))`);
    const beside = await inspect();
    assert.ok(beside.beside && !beside.covered && Math.abs(beside.box.gutter - 12) < .1 && beside.box.top === 12, JSON.stringify(beside));
    assert.equal(beside.more, "1 more");
    assert.equal(beside.captions[0], "Copied · SavedHeaders.ts");
    assert.equal(await evaluate(`getComputedStyle(${stack}.querySelector('.cb-notice-copied-line')).textTransform`), "none");
    if (shots) await capture(`signal-stack-docked-copy-1440-${theme}`);

    await draw(390, dark);
    const narrow = await inspect();
    assert.deepEqual(narrow.box, { width: narrow.area - 24, top: 12, gutter: 12 });
    assert.deepEqual(narrow.captions, ["pebble → you · answer"]);
    assert.equal(narrow.more, "2 more");
    if (shots) await capture(`signal-stack-390-${theme}`);
    await evaluate(`${stack}.querySelector('.cb-notice-open').focus()`);
    await harness("key", "Enter");
    assert.match((await evaluate("window.kindEvents.at(-1)")).id, /^dock\.toast\d+$/);
    assert.equal((await evaluate("window.kindEvents.at(-1)")).act, "open");
    assert.deepEqual((await inspect()).captions, ["Task 2650 · finished · finch"]);
  }
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await draw(1440, true);
  assert.equal(await evaluate(`getComputedStyle(${stack}.querySelector('.cb-notice-life')).animationName`), "none");
  await send("Emulation.setEmulatedMedia", { features: [] });
  const longTitle = "Keep every saved export column in its original order when reopening a report";
  await frame(s + 1, [["add", "dock.long-task", "dock", null, { id: "dock.long-task", k: "toast", p: {
    text: "Finished", sub: longTitle, tone: "success",
    signal: { kind: "task", task: 2652, event: "finished", member: "finch" },
  } }]]);
  await tick();
  assert.equal((await inspect()).more, "1 more");
  const duration = 2000 + 55 * ("Task 2652".length + "finished · finch".length + longTitle.length);
  assert.equal(await evaluate(`${stack}.querySelector('.cb-notice-life').style.getPropertyValue('--notice-duration')`), `${duration}ms`);
  if (shots) await capture("signal-stack-long-task-1440-dark");
  const pwa = await evaluate(`(() => {
    const root = ${root}, stack = ${stack}, surface = root.querySelector('.cb-surface');
    const sheets = [...root.styleSheets, ...root.adoptedStyleSheets];
    const media = sheets.flatMap(sheet => [...sheet.cssRules]).find(rule =>
      rule.conditionText === '(display-mode: window-controls-overlay)' && rule.cssText.includes('--cb-title-width'));
    const before = stack.getBoundingClientRect().top;
    media.media.mediaText = 'all';
    surface.style.setProperty('--cb-title-y', '28px');
    const after = stack.getBoundingClientRect().top;
    const trim = parseFloat(getComputedStyle(surface, '::after').height);
    return { shift: after - before, belowDivider: after - surface.getBoundingClientRect().top - trim };
  })()`);
  assert.deepEqual(pwa, { shift: 28, belowDivider: 12 });
  if (shots) await capture("signal-stack-titlebar-1440-dark");
  await evaluate("window.kind.dispose(); document.querySelector('main').style.height = '700px'");
  console.log("Chromium: signal order, hover, dismiss, Enter, overflow, docked panel, emulated PWA titlebar and both themes passed");
}
