import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { readKind } from "./kind-browser.mjs";
import { corpusScene } from "./recording-browser.mjs";

// Run in Chromium. Measure the ink, not the icon's SVG viewport or the text wrapper.
function hoverGeometry(el) {
  const box = node => {
    const { x, y, width, height } = node.getBoundingClientRect();
    return { x, y, width, height };
  };
  const ink = [];
  const visible = node => node.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  const text = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  for (let node; (node = text.nextNode());) {
    if (!node.data.trim() || !visible(node.parentElement) || node.parentElement.closest('svg, [role=tooltip], .sr-only')) continue;
    const range = document.createRange();
    range.setStart(node, node.data.search(/\S/));
    range.setEnd(node, node.data.trimEnd().length);
    for (const rect of range.getClientRects()) if (rect.width) ink.push([rect.left, rect.right]);
  }
  for (const icon of el.querySelectorAll('svg path, svg circle, svg line, svg polyline, svg polygon, svg rect, svg ellipse')) {
    if (!visible(icon) || icon.closest('[role=tooltip]')) continue;
    const rect = icon.getBoundingClientRect(), style = getComputedStyle(icon);
    const edge = style.stroke === 'none' ? 0 : (parseFloat(style.strokeWidth) || 0) * (icon.getScreenCTM()?.a || 1) / 2;
    ink.push([rect.left - edge, rect.right + edge]);
  }
  const rect = box(el), style = getComputedStyle(el);
  const gaps = [Math.min(...ink.map(([left]) => left)) - rect.x, rect.x + rect.width - Math.max(...ink.map(([, right]) => right))];
  return { rect, gaps, hover: el.matches(':hover'), fill: style.backgroundColor,
    row: box(el.parentElement), neighbors: [...el.parentElement.children].filter(node => node !== el && visible(node)).map(box) };
}

export async function verifyHoverGeometry({ corpus, evaluate, send, shots, capture }, { harness }) {
  if (!corpus) return;
  const cases = [
    ["tray-card", "member-work", '[data-id="dock.tray.cedar"]'],
    ["rail-unread", "browser-addressed", '.cb-rail-item[data-id$=".unread"]:has(.cb-rail-count)'],
    ["filter-close", "browser-filter", '[data-id="dock.line.filters.watch.exit"]'],
    ["tray-main", "member-work", '.cb-tray-main.live'],
    ["empty-task", "browser-background", '.cb-member-task[data-task-entry]'],
    ["more-lines", "browser-closing-notes", '.cb-more[aria-expanded="false"]'],
  ];
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const rail = { extras: "dock.line.bar.extras", name: "Collab", logo: "/assets/icon-192.png", storageKey: "hover-geometry-rail" };
  const move = (x, y) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const tick = "await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))";
  const results = [];
  const failures = [];
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  for (const dark of [false, true]) for (const [name, scene, selector] of cases) {
    const label = `hover-${name}-${dark ? "dark" : "light"}`;
    const target = `${root}.querySelector(${JSON.stringify(selector)})`;
    const sample = () => evaluate(`(async () => { ${tick}; return (${hoverGeometry})(${target}); })()`);
    await evaluate(`window.drawKind(${JSON.stringify(corpusScene(corpus, scene))}, ${dark}, 0, { reader: true, rail: ${JSON.stringify(rail)}, liveMemberBar: true, height: 900 })`);
    await evaluate(`(() => {
      const el = ${target};
      if (!el) throw new Error(${JSON.stringify(`${label}: missing ${selector}`)});
      el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    })()`);
    await move(0, 0);
    const rest = await sample();
    const { x, y, width, height } = rest.rect;
    const clip = { x: Math.max(0, Math.floor(x - 8)), y: Math.max(0, Math.floor(y - 5)), scale: 1 };
    clip.width = Math.min(1440, Math.ceil(x + width + 8)) - clip.x;
    clip.height = Math.min(900, Math.ceil(y + height + 5)) - clip.y;
    if (shots) await capture(`${label}-rest`, clip);
    await move(x + width / 2, y + height / 2);
    const hover = await sample();
    if (shots) await capture(`${label}-over`, clip);
    await move(0, 0);
    let focusTarget = target;
    if (name === "tray-card") {
      // This recording has the blank, focused composer needed for tray navigation.
      await evaluate(`window.drawKind(${JSON.stringify(readKind("tray-keyboard"))}, ${dark}, 0, { height: 900 })`);
      await harness("key", "ArrowLeft");
      await harness("key", "ArrowLeft");
      focusTarget = `${root}.querySelector('[data-keyboard] .cb-tray-card[aria-selected="true"]')`;
    } else await harness("key", "Tab");
    const focus = await evaluate(`(async () => {
      const el = ${focusTarget};
      if (!el) throw new Error('Missing keyboard-selected tray card');
      if (!el.matches('.cb-tray-card')) el.focus({ preventScroll: true });
      ${tick};
      const { outlineWidth, outlineOffset, outlineStyle } = getComputedStyle(el);
      const visible = el.matches(':focus-visible, [data-keyboard] .cb-tray-card[aria-selected="true"]');
      return { visible, outlineWidth, outlineOffset, outlineStyle, rect: el.getBoundingClientRect().toJSON() };
    })()`);
    const offset = name === "rail-unread" || name === "filter-close" ? "2px" : "-2px";
    assert.deepEqual([focus.visible, focus.outlineWidth, focus.outlineOffset, focus.outlineStyle],
      [true, "2px", offset, "solid"], `${label}: keyboard focus shows the expected ring`);
    if (shots) {
      const { x, y, width, height } = focus.rect;
      const focusClip = name === "tray-card" ? { x: x - 3, y: y - 3, width: width + 6, height: height + 6, scale: 1 } : clip;
      await capture(`${label}-focus`, focusClip);
    }
    results.push({ label, rest, hover, focus });
    const [left, right] = hover.gaps;
    if (rest.hover || !hover.hover || rest.fill === hover.fill || Math.min(left, right) < 4 || Math.abs(left - right) > 2)
      failures.push({ label, reached: hover.hover, fillChanged: rest.fill !== hover.fill, gaps: hover.gaps });
    assert.deepEqual([hover.rect, hover.row, hover.neighbors], [rest.rect, rest.row, rest.neighbors], `${label}: hover keeps the row and its neighbors in place`);
  }
  await evaluate(`window.drawKind(${JSON.stringify(corpusScene(corpus, "browser-reply"))}, false, 0, { reader: true, liveMemberBar: true, height: 900 })`);
  const activeTask = await evaluate(`(() => {
    const bars = ${root}.querySelector('.cb-checklist.topbar .cb-member-task-bars');
    if (!bars) throw new Error('Missing task status bars');
    const box = el => el.getBoundingClientRect().toJSON();
    return { capsule: box(bars.closest('.cb-member-task')), bars: box(bars) };
  })()`);
  await move(0, 0);
  await evaluate("document.querySelector('main').style.height = '700px'");
  await send("Emulation.clearDeviceMetricsOverride");
  if (shots) writeFileSync(join(shots, "hover-geometry.json"), JSON.stringify({ results, activeTask }, null, 2));
  assert.deepEqual(failures, [], "hover fills leave at least 4px on both sides and differ by at most 2px");
  console.log("Chromium: six hover fills leave even room around the label and icon in both themes");
}
