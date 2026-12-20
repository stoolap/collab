import assert from "node:assert/strict";
import { brandRecording, imagesReady } from "./image-browser.mjs";
import { corpusScene } from "./recording-browser.mjs";

// Measure the mark against its actual row and card fills, with the pointer in or out of the row.
export function choiceRing(row) {
  const canvas = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
  const luminance = (...colors) => {
    canvas.clearRect(0, 0, 1, 1);
    for (const color of colors) { canvas.fillStyle = color; canvas.fillRect(0, 0, 1, 1); }
    const rgb = canvas.getImageData(0, 0, 1, 1).data;
    return [.2126, .7152, .0722].reduce((sum, weight, i) => {
      const s = rgb[i] / 255;
      return sum + weight * (s <= .04045 ? s / 12.92 : ((s + .055) / 1.055) ** 2.4);
    }, .05);
  };
  const shadow = getComputedStyle(row.querySelector(".q-mark")).boxShadow;
  const color = shadow.match(/(?:rgba?|color)\([^)]*\)/)?.[0];
  const fills = [row.closest(".cb-decision-card"), row].map(el => getComputedStyle(el).backgroundColor);
  const background = luminance(...fills), ink = color ? luminance(...fills, color) : background;
  return { width: shadow.includes("1.5px inset"), contrast: Math.max(ink, background) / Math.min(ink, background), hover: row.matches(":hover") };
}

const panelFill = dark => dark ? "rgb(21, 27, 35)" : "rgb(255, 255, 255)";
const lifecycleText = {
  welcome: ["collab.version", "collab.tip"],
  setup: ["collab.version", "collab.setup.note"],
  closing: ["collab.version", "collab.close.pending"],
};

export async function verifyThemeMeasures(evaluate) {
  const result = await evaluate(`(async () => {
    await window.drawRecording([
      { dir: 'out', verb: 'o', body: { id: 'measures' } },
      { dir: 'out', verb: 'f', body: { sf: 'measures', s: 1, ops: [
        ['add', 'card', 'measures', null, { id: 'card', k: 'card', p: { head: 'Style measures' }, c: [
          { id: 'button', k: 'button', p: { text: 'Save' } },
        ] }],
        ['add', 'split', 'measures', null, { id: 'split', k: 'split', p: { active: 0 }, c: [
          { id: 'left', k: 'text', p: { text: 'Left' } }, { id: 'right', k: 'text', p: { text: 'Right' } },
        ] }],
      ] } },
    ], null);
    const host = document.querySelector('.tsp-surface');
    const root = host.shadowRoot;
    const measure = () => {
      const card = getComputedStyle(root.querySelector('.cb-card'));
      const head = getComputedStyle(root.querySelector('.cb-card-head'));
      const button = getComputedStyle(root.querySelector('.cb-button'));
      return [card.borderRadius, head.gap, button.borderRadius, button.gap];
    };
    const before = measure();
    host.style.setProperty('--theme-radius-card', '18px');
    host.style.setProperty('--theme-radius-small', '9px');
    host.style.setProperty('--theme-space-6', '10px');
    const after = measure();
    const fills = ['.cb-card', '.cb-split-tip'].map(selector => getComputedStyle(root.querySelector(selector)).backgroundColor);
    window.recording.dispose();
    return { before, after, fills };
  })()`);
  assert.deepEqual(result, { before: ["12px", "6px", "6px", "6px"], after: ["18px", "10px", "9px", "10px"],
    fills: [panelFill(false), panelFill(false)] }, "theme measures change; the card and floating tip match the light page fill");
  console.log("Chromium: changing theme measures resizes the card and button");
}

// Run in Chromium. Check text nodes, form text and placeholders, not just a sample of CSS variables.
export function visibleContrast(root, selector = "*", samples) {
  const context = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
  const rgba = color => {
    context.clearRect(0, 0, 1, 1);
    context.fillStyle = color;
    context.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = context.getImageData(0, 0, 1, 1).data;
    return [r, g, b, a / 255];
  };
  const over = (front, back) => back.map((channel, i) => front[i] * front[3] + channel * (1 - front[3]));
  const lum = color => color.reduce((sum, channel, i) => {
    const srgb = channel / 255;
    const linear = srgb <= .04045 ? srgb / 12.92 : ((srgb + .055) / 1.055) ** 2.4;
    return sum + linear * [.2126, .7152, .0722][i];
  }, 0);
  const ratio = (ink, background) => {
    const a = lum(over(ink, background)), b = lum(background);
    return (Math.max(a, b) + .05) / (Math.min(a, b) + .05);
  };
  const parent = element => element.parentElement ?? element.getRootNode().host;
  const disabled = ':disabled, [aria-disabled="true"], .cb-button.disabled, .cb-in-act.disabled, .cb-item.off, ' +
    '.cb-picker-hact.off, .cb-picker-row.off, .cb-picker-btn.off, .cb-picker-scope.dis, .cb-picker-level.dis';
  const range = document.createRange();
  const low = [];
  let checked = 0;
  for (const element of root.querySelectorAll(selector)) {
    const select = element instanceof HTMLSelectElement;
    const placeholder = element instanceof HTMLInputElement && !element.value && element.placeholder;
    if (element.closest(`${disabled}, option, .cb-ansi`) ||
        !element.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
    const text = [...element.childNodes].filter(node => node.nodeType === Node.TEXT_NODE && node.data.trim());
    const content = text.map(node => node.data.trim()).join(" ") || (select ? element.selectedOptions[0]?.text :
      element instanceof HTMLInputElement ? element.value || placeholder : "");
    if (!content) continue;
    const boxes = text.length ? text.flatMap(node => {
      range.selectNodeContents(node);
      return [...range.getClientRects()];
    }) : [element.getBoundingClientRect()];
    // Text outside a scroll pane or behind an open overlay is not visible.
    if (!boxes.some(box => {
      let left = Math.max(0, box.left), right = Math.min(innerWidth, box.right);
      let top = Math.max(0, box.top), bottom = Math.min(innerHeight, box.bottom);
      for (let node = parent(element); node; node = parent(node)) {
        const style = getComputedStyle(node), bounds = node.getBoundingClientRect();
        if (style.overflowX !== "visible") [left, right] = [Math.max(left, bounds.left), Math.min(right, bounds.right)];
        if (style.overflowY !== "visible") [top, bottom] = [Math.max(top, bounds.top), Math.min(bottom, bounds.bottom)];
      }
      if (left >= right || top >= bottom) return false;
      const hit = root.elementFromPoint((left + right) / 2, (top + bottom) / 2);
      return !!hit && (element.contains(hit) || hit.contains(element));
    })) continue;
    const stack = [];
    let alpha = 1;
    for (let node = element; node; node = parent(node)) {
      const style = getComputedStyle(node);
      alpha *= Number(style.opacity);
      const stops = style.backgroundImage.match(/(?:rgba?|oklch|oklab|color)\([^()]*\)/g) ?? [];
      // Text clipped against its own gradient uses the stops as ink, not as background.
      const gradient = style.backgroundClip === "text" ? [] : stops.map(rgba);
      stack.unshift([rgba(style.backgroundColor), gradient]);
    }
    const ui = getComputedStyle(element, placeholder ? "::placeholder" : null);
    const inks = ui.backgroundClip === "text" ? ui.backgroundImage.match(/(?:rgba?|oklch|oklab|color)\([^()]*\)/g) ?? [] : [];
    const backgrounds = stack.reduce((back, [base, gradient]) => back.flatMap(color => {
      const layered = over(base, color);
      return gradient.length ? gradient.map(stop => over(stop, layered)) : [layered];
    }), [rgba(getComputedStyle(root.host ?? document.documentElement).colorScheme === "dark" ? "#0d1117" : "#fff").slice(0, 3)]);
    const contrast = Math.min(...backgrounds.flatMap(background => (inks.length ? inks : [ui.color]).map(value => {
      const ink = rgba(value);
      ink[3] *= alpha * (placeholder ? Number(ui.opacity) : 1);
      return ratio(ink, background);
    })));
    checked++;
    samples?.push([content, Number(contrast.toFixed(2))]);
    if (contrast < 4.5) low.push([element.dataset.id ?? element.className?.baseVal ?? element.className ?? element.tagName,
      content.slice(0, 40), Number(contrast.toFixed(2))]);
  }
  const slot = root.querySelector('.code-entry:focus-within [data-current]');
  const focus = slot && (() => {
    const style = getComputedStyle(slot), panel = getComputedStyle(slot.closest('.connection-card'));
    return style.outlineStyle === 'none' ? 0 : Math.min(...[style, panel].map(back => ratio(rgba(style.outlineColor), rgba(back.backgroundColor).slice(0, 3))));
  })();
  return { checked, low, focus };
}

export async function verifyPairingContrast(evaluate) {
  const result = await evaluate(`(${visibleContrast})(document)`);
  assert.ok(result.focus >= 3, `Focused slot must have 3:1 outline contrast, got ${result.focus}`);
  assert.deepEqual(result.low, [], "Pairing text must have 4.5:1 contrast");
}

export async function verifyPalette({ corpus, base, capture, evaluate, send }) {
  const contrast = `(${visibleContrast})`;
  const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const motion = value => send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value }] });
  await motion("reduce");
  await resize(1100);
  const cases = [];
  for (const [scene, floating] of [
    ["help", ".cb-ov-card"], ["members", ".cb-picker-sheet"], ["member", ".cb-ov-card"],
    ["tasks", ".cb-ov-card"], ["spend", ".cb-ov-card"], ["plan", ".cb-ov-card"],
    ["model", ".cb-picker-sheet"], ["group", ".cb-tray"], ["welcome"], ["setup"], ["closing"],
    ["paper-kite-permission"], ["diff"],
  ]) {
    const records = corpusScene(corpus, scene);
    const side = scene === "member";
    if (side) {
      // Exercise the undimmed side panel beside the Reader, not over the transcript.
      for (const record of records) if (record.verb === "o") record.body.mode = "inline";
      await resize(1440);
    }
    for (const dark of [false, true]) {
      const name = `${scene}-${dark ? "dark" : "light"}`;
      await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
      const root = "document.querySelector('.tsp-surface').shadowRoot";
      if (floating || scene === "setup") {
        const style = await evaluate(`(() => {
          const root = ${root};
          const surface = root.querySelector('.cb-surface');
          const fill = getComputedStyle(root.querySelector(${JSON.stringify(floating ?? ".cb-surface")}));
          return { fill: fill.backgroundColor, edge: fill.boxShadow,
            beside: surface.dataset.sheet === 'beside', dimmed: !!root.querySelector('.cb-ov-dim') };
        })()`);
        assert.equal(style.fill, scene === "setup" && dark ? "rgb(13, 17, 23)" : panelFill(dark), `${name}: surface fill`);
        if (floating) assert.match(style.edge, /1px/, `${name}: a visible edge separates the surface from the page`);
        if (side) {
          assert.ok(style.beside && !style.dimmed, `${name}: a side panel without dimming`);
          if (!dark) assert.equal(await evaluate(`getComputedStyle(${root}.querySelector('.cb-dock > .cb-tray')).backgroundColor`),
            panelFill(false), "the light reader tray uses the same white fill");
        }
      }
      if (lifecycleText[scene]) {
        const selector = lifecycleText[scene].map(role => `[data-role="${role}"]`).join(",");
        const result = await evaluate(`(${contrast})(${root}, ${JSON.stringify(selector)})`);
        assert.equal(result.checked, lifecycleText[scene].length, `${name}: each lifecycle label is visible`);
      }
      const result = await evaluate(`(${contrast})(${root})`);
      assert.ok(result.checked > 0, `${name}: no visible text checked`);
      cases.push({ name, ...result });
      await capture(`palette-${name}`);
      if (scene === "welcome") {
        const selector = lifecycleText.welcome.map(role => `[data-role="${role}"]`).join(",");
        const labels = `[...${root}.querySelectorAll(${JSON.stringify(selector)})]`;
        const resting = await evaluate(`${labels}.map(node => Number(getComputedStyle(node).opacity))`);
        await motion("no-preference");
        const rises = await evaluate(`${labels}.map(node => {
          const [rise] = node.getAnimations();
          const { delay, duration } = rise.effect.getTiming();
          rise.pause();
          rise.currentTime = delay + duration / 2;
          const middle = Number(getComputedStyle(node).opacity);
          rise.finish();
          return { middle, end: Number(getComputedStyle(node).opacity) };
        })`);
        assert.deepEqual(rises.map(rise => rise.end), resting, `${name}: fade ends at the same opacity as reduced motion`);
        assert.ok(rises.every(({ middle, end }) => 0 < middle && middle < end), `${name}: labels fade in before settling`);
        await motion("reduce");
      }
      if (scene === "members") {
        await resize(680);
        const menu = await evaluate(`(async () => {
          const root = ${root};
          const trigger = root.querySelector('.cb-picker-scopebtn');
          for (let i = 0; i < 60 && !trigger.checkVisibility(); i++) await new Promise(requestAnimationFrame);
          trigger.click();
          await new Promise(requestAnimationFrame);
          const menu = root.querySelector('.cb-picker-scopemenu'), selected = getComputedStyle(menu.querySelector('[aria-selected=true]'));
          // Resolve the theme's selected fill and edge in the menu's own scope.
          const probe = menu.appendChild(document.createElement('i'));
          probe.style.cssText = 'background: var(--theme-picker-scope-selected); color: var(--theme-picker-scope-edge)';
          const theme = getComputedStyle(probe), fill = theme.backgroundColor, edge = theme.color;
          probe.remove();
          return { menu: getComputedStyle(menu).backgroundColor, selected: selected.backgroundColor, ring: selected.boxShadow, fill, edge };
        })()`);
        // As in Tern, the selected row may share the menu's fill; its inset edge ring keeps it visible.
        const width = menu.ring.startsWith(`${menu.edge} 0px 0px 0px `) && parseFloat(menu.ring.slice(menu.edge.length + 13));
        assert.ok(menu.menu === panelFill(dark) && menu.selected === menu.fill && /px inset$/.test(menu.ring) && width > 0
          && !/(, | \/ )0\)$/.test(menu.edge) && menu.edge !== menu.menu,
          `${name}: scope menu uses the floating fill and its selected row has the theme's fill and a visible edge ring: ${JSON.stringify(menu)}`);
        await resize(1100);
      }
    }
    if (side) await resize(1100);
  }
  const accents = [
    { dir: 'out', verb: 'o', body: { id: 'accent' } },
    { dir: 'out', verb: 'f', body: { sf: 'accent', s: 1, ops: [['add', 'main', 'accent', null, { id: 'main', k: 'col', c: [
      { id: 'primary', k: 'button', p: { text: 'Primary', variant: 'primary' } },
      { id: 'toolbar', k: 'buttons', p: { variant: 'toolbar' }, c: [{ id: 'selected', k: 'button', p: { text: 'Selected', on: true } }] },
    ] }]] } },
  ];
  for (const dark of [false, true]) {
    const name = `accent-${dark ? 'dark' : 'light'}`;
    await evaluate(`window.drawRecording(${JSON.stringify(accents)}, null, ${dark})`);
    const result = await evaluate(`(${contrast})(document.querySelector('.tsp-surface').shadowRoot)`);
    assert.equal(result.checked, 2, `${name}: primary and selected toolbar buttons`);
    cases.push({ name, ...result });
  }
  const changed = await evaluate(`(async () => {
    const id = 'palette-probe';
    await window.drawRecording([
      { dir: 'out', verb: 'o', body: { id } },
      { dir: 'out', verb: 'f', body: { sf: id, s: 1, ops: [['add', 'main', id, null, { id: 'main', k: 'col', c: [
        { id: 'text', k: 'text', p: { text: 'Text' } },
        { id: 'button', k: 'button', p: { label: 'Button' } },
      ] }]] } },
    ], null);
    const host = document.querySelector('.tsp-surface');
    const surface = host.shadowRoot.querySelector('.cb-surface');
    const nodes = ['text', 'button'].map(id => host.shadowRoot.querySelector('[data-id="' + id + '"]'));
    const before = nodes.map(node => getComputedStyle(node).color);
    const outside = getComputedStyle(document.body).color;
    surface.style.setProperty('--theme-text', '#102030');
    return {
      changed: nodes.filter((node, index) => before[index] !== getComputedStyle(node).color && getComputedStyle(node).color === 'rgb(16, 32, 48)').length,
      outside: outside === getComputedStyle(document.body).color,
    };
  })()`);
  for (const dark of [false, true]) {
    const scheme = dark ? "dark" : "light";
    await evaluate(`window.drawRecording(${JSON.stringify(brandRecording())}, null, ${dark})`);
    await imagesReady(evaluate, '.cb-img-svg', 2);
    const mark = await evaluate(`(() => {
      const host = document.querySelector('.tsp-surface');
      host.style.setProperty('--collab-brand', 'var(--theme-brand)');
      const logo = host.shadowRoot.querySelector('[data-role="collab.logo"] circle');
      return getComputedStyle(logo).fill;
    })()`);
    assert.equal(mark, 'rgb(0, 180, 255)', `TSP ${scheme}: the Collab sheet honors the live page's mark color`);
    await evaluate("new Promise(resolve => setTimeout(resolve, 1500))");
    await capture(`palette-mark-${scheme}`);
  }
  for (const scheme of ["light", "dark"]) {
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    await send("Page.navigate", { url: `${base}/live.html` });
    const result = await evaluate(`(async () => {
      await document.fonts.ready;
      // Vite has no live transport; expose the pairing form without a real connection code.
      const form = document.querySelector('#pair');
      form.hidden = false;
      form.style.setProperty('display', 'grid', 'important');
      const logo = document.querySelector('.connection-logo circle');
      const mark = document.querySelector('#surface');
      return { ...(${contrast})(document), logoFill: getComputedStyle(logo).fill,
        fills: [...document.querySelectorAll('.connection-card, #notice')].map(el => getComputedStyle(el).backgroundColor),
        brand: getComputedStyle(mark).getPropertyValue('--collab-brand').trim() };
    })()`);
    assert.ok(result.checked >= 4, `connection-${scheme}: expected the pairing form and connection status`);
    assert.deepEqual(result.fills, Array(2).fill(panelFill(scheme === "dark")), `connection-${scheme}: panel and notice fill`);
    assert.equal(result.logoFill, "rgb(0, 180, 255)", `connection-${scheme}: mark uses the brand blue`);
    assert.equal(result.brand, '#00b4ff', `connection-${scheme}: the live surface inherits the mark color`);
    cases.push({ name: `connection-${scheme}`, ...result });
    await capture(`palette-connection-${scheme}`);
  }
  // The logo is 120px wide, smaller in a narrow or short window, and the card stays in view.
  for (const [width, height, logo] of [[1000, 700, 120], [320, 640, 96], [1000, 560, 101], [320, 560, 96]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    const fit = await evaluate(`(() => ({ logo: Math.round(document.querySelector('.connection-logo svg').getBoundingClientRect().width),
      button: document.querySelector('#pair button').getBoundingClientRect().bottom <= innerHeight,
      scroll: document.documentElement.scrollHeight > innerHeight }))()`);
    assert.deepEqual(fit, { logo, button: true, scroll: false }, `connection ${width}x${height}`);
  }
  await resize(1000);
  for (const { name, checked, low } of cases) console.log(`${name}: ${checked} text samples, ${low.length} below 4.5:1`);
  assert.deepEqual(cases.filter(result => result.low.length), [], "visible text must have 4.5:1 contrast");
  assert.deepEqual(changed, { changed: 2, outside: true });
}
