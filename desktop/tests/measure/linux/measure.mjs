import { join } from 'node:path';

const settle = page => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));

function geometry(node) {
  const rect = box => Object.fromEntries(['left', 'top', 'right', 'bottom'].map(key => [key, Math.round(box[key] * 100) / 100]));
  const box = node.getBoundingClientRect();
  const overlap = (a, b) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
  const px = (value, size = 0) => value.endsWith('%') ? Number.parseFloat(value) * size / 100 : Number.parseFloat(value);
  const describe = el => [el.localName, el.id ? `#${el.id}` : '', ...[...el.classList].map(c => `.${c}`)].join('');
  const css = el => {
    const style = getComputedStyle(el);
    const paint = s => [s.backgroundColor, s.backgroundImage, s.boxShadow];
    const own = { box: rect(el.getBoundingClientRect()), target: describe(el), paint: paint(style), line: style.textDecorationLine,
      color: style.color, opacity: style.opacity };
    own.pseudo = Object.fromEntries(['::before', '::after'].flatMap(name => {
      const s = getComputedStyle(el, name);
      if (s.content === 'none' || s.content === 'normal') return [];
      const { left, top, right, bottom } = own.box;
      const w = right - left, h = bottom - top;
      const l = px(s.left, w), t = px(s.top, h), r = px(s.right, w), b = px(s.bottom, h);
      const width = px(s.width, w), height = px(s.height, h);
      const positioned = s.position === 'absolute' && el === node && style.position !== 'static' && s.transform === 'none';
      const bounds = positioned && [l, t, width, height].every(Number.isFinite)
        ? rect({ left: left + l, right: left + l + width, top: top + t, bottom: top + t + height })
        : positioned && [l, t, r, b].every(Number.isFinite)
          ? rect({ left: left + l, right: right - r, top: top + t, bottom: bottom - b }) : null;
      return [[name, { paint: paint(s), box: bounds, target: own.target + name }]];
    }));
    return own;
  };
  const visible = el => {
    const style = getComputedStyle(el);
    return style.visibility === 'visible' && style.display !== 'none' && Number(style.opacity) > 0;
  };
  const textBoxes = (el, take) => {
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    const out = [];
    for (let part; (part = walker.nextNode());) {
      const parent = part.parentElement;
      if (!take(parent) || !part.data.trim() || parent.closest('svg, [role=tooltip], .sr-only') || !visible(parent)) continue;
      const range = document.createRange();
      range.setStart(part, part.data.search(/\S/));
      range.setEnd(part, part.data.trimEnd().length);
      const clippedBy = [];
      if (el === node) for (let current = parent; current !== node && current; current = current.parentElement) {
        const s = getComputedStyle(current);
        const x = /hidden|clip|auto|scroll/.test(s.overflowX), y = /hidden|clip|auto|scroll/.test(s.overflowY);
        if (x || y) clippedBy.push({ target: describe(current), x, y, box: rect(current.getBoundingClientRect()), ellipsis: s.textOverflow === 'ellipsis' });
      }
      for (const bounds of range.getClientRects()) if (bounds.width && bounds.height) out.push({ box: rect(bounds), label: part.data.trim().slice(0, 80), clippedBy });
    }
    return out;
  };
  const text = textBoxes(node, () => true);
  const icons = [...node.querySelectorAll('svg')].filter(visible).flatMap(icon => {
    const painted = [...icon.querySelectorAll('path, circle, line, polyline, polygon, rect, ellipse')];
    return (painted.length ? painted : [icon]).map(part => {
      const r = part.getBoundingClientRect(), s = getComputedStyle(part);
      // Same stroke allowance as the task-crumb geometry check.
      const stroke = s.stroke === 'none' ? 0 : (px(s.strokeWidth) || 0) * (part.getScreenCTM()?.a || 1) / 2;
      return { box: rect({ left: r.left - stroke, right: r.right + stroke, top: r.top - stroke, bottom: r.bottom + stroke }), label: '(icon)' };
    });
  });
  const neighbours = node.parentElement ? textBoxes(node.parentElement, part => !node.contains(part)) : [];
  const clips = [];
  for (let el = node; el; el = el.parentElement) {
    const s = getComputedStyle(el), bounds = el.getBoundingClientRect();
    const x = /hidden|clip|auto|scroll/.test(s.overflowX), y = /hidden|clip|auto|scroll/.test(s.overflowY);
    if (x || y) clips.push({ target: describe(el), own: el === node, x, y, box: rect(bounds) });
  }
  const paints = [];
  for (let el = node; el && paints.length < 3; el = el.parentElement) paints.push(css(el));
  const s = getComputedStyle(node);
  return {
    box: rect(box), paints, text, icons, neighbours, clips, hover: node.matches(':hover'),
    atCenter: overlap(box, { left: 0, right: innerWidth, top: 0, bottom: innerHeight }),
    focusVisible: node.matches(':focus-visible'), focused: node.getRootNode().activeElement === node,
    focus: { style: s.outlineStyle, width: px(s.outlineWidth), offset: px(s.outlineOffset), color: s.outlineColor, shadow: s.boxShadow },
    disabled: node.matches(':disabled, [aria-disabled=true], [aria-busy=true]'), nativeDisabled: node.matches(':disabled'), tabIndex: node.tabIndex,
  };
}

const hasFill = paint => paint[0] !== 'rgba(0, 0, 0, 0)' || paint[1] !== 'none';

function differences(rest, hover, focus) {
  const paintDiff = (a, b) => a && hasFill(b.paint) && (a.paint[0] !== b.paint[0] || a.paint[1] !== b.paint[1]);
  const found = hover?.paints.flatMap((part, index) => {
    const before = rest.paints[index];
    if (!before) return [];
    return [
      ...Object.entries(part.pseudo).flatMap(([key, value]) => paintDiff(before.pseudo[key], value) ? [value] : []),
      ...(paintDiff(before, part) ? [part] : []),
    ];
  }) ?? [];
  const content = hover ? [...hover.text, ...hover.icons] : [];
  const fills = found.map(fill => {
    const { box } = fill;
    if (!box || !content.length) return { ...fill, gap: null, covers: [] };
    const left = Math.min(...content.map(r => r.box.left));
    const right = Math.max(...content.map(r => r.box.right));
    const covers = hover.neighbours.filter(({ box: b }) => box.right > b.left && box.left < b.right && box.top < b.bottom && box.bottom > b.top);
    return { ...fill, gap: [left - box.left, box.right - right].map(value => +value.toFixed(2)), covers };
  });
  const issue = [];
  if (fills.length && hover.paints.some(r => r.line.includes('underline'))) issue.push('a');
  if (fills.some(({ gap }) => gap && (Math.min(...gap) < 4 || Math.abs(gap[0] - gap[1]) > 2))) issue.push('b');
  if (fills.some(({ covers }) => covers.length)) issue.push('c');
  const r = focus?.focus;
  const edge = r && r.style !== 'none' ? Math.max(0, r.width + r.offset) : 0;
  const outside = (box, clip, tolerance) => (clip.x && (box.left < clip.box.left - tolerance || box.right > clip.box.right + tolerance)) ||
    (clip.y && (box.top < clip.box.top - tolerance || box.bottom > clip.box.bottom + tolerance));
  const ringClip = focus?.clips.filter(c => !c.own && outside({ left: focus.box.left - edge, right: focus.box.right + edge,
    top: focus.box.top - edge, bottom: focus.box.bottom + edge }, c, 0.5)) ?? [];
  if (focus?.focused && ringClip.length) issue.push('d');
  if (rest.disabled && hover && (fills.length || ['line', 'color', 'opacity'].some(key => hover.paints[0][key] !== rest.paints[0][key]))) issue.push('e');
  const textClip = hover?.text.flatMap(({ box, label, clippedBy }) => [...hover.clips, ...clippedBy]
    .filter(c => !c.ellipsis && outside(box, c, 1)).map(clip => ({ label, box, clip }))) ?? [];
  if (textClip.length) issue.push('f');
  return { fills, ringClip, textClip, issue };
}

export async function measure(page, target, dir, name) {
  const point = await target.boundingBox({ timeout: 1200 });
  if (!point) return { error: 'control not rendered' };
  await target.evaluate((el, retry) => { el.scrollIntoView({ block: retry ? 'center' : 'nearest', inline: 'nearest' }); el.blur?.(); }, !!process.env.AUDIT_IDS);
  await page.mouse.move(0, 0);
  await settle(page);
  const rest = await target.evaluate(geometry);
  const visible = page.viewportSize();
  const x = Math.max(0, Math.floor(rest.box.left - 22)), y = Math.max(0, Math.floor(rest.box.top - 12));
  const right = Math.min(visible.width, Math.ceil(rest.box.right + 22)), bottom = Math.min(visible.height, Math.ceil(rest.box.bottom + 24));
  if (right <= x || bottom <= y) return { rest, error: 'outside viewport after scrolling' };
  const clip = { x, y, width: right - x, height: bottom - y };
  const files = {};
  const snap = async state => {
    await settle(page);
    files[state] = `${name}-${state}.png`;
    await page.screenshot({ path: join(dir, files[state]), clip, timeout: 3000 });
  };
  await snap('rest');
  await page.mouse.move(Math.min(visible.width - 1, Math.max(0, (rest.box.left + rest.box.right) / 2)),
    Math.min(visible.height - 1, Math.max(0, (rest.box.top + rest.box.bottom) / 2)));
  await settle(page);
  let hover = await target.evaluate(geometry);
  if (!hover.hover && rest.paints[0].opacity === '0' && !rest.disabled && rest.tabIndex >= 0) {
    // Copy controls and tray arrows appear when their row is under the pointer.
    const parent = await target.evaluate(el => {
      const r = el.parentElement.getBoundingClientRect();
      return { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
    });
    if (parent.x >= 0 && parent.x < visible.width && parent.y >= 0 && parent.y < visible.height) {
      await page.mouse.move(parent.x, parent.y);
      await settle(page);
      const b = await target.boundingBox();
      if (b) await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
      await settle(page);
      hover = await target.evaluate(geometry);
    }
  }
  await snap('hover');
  await page.mouse.move(0, 0);
  let focus, focusGap;
  if (rest.nativeDisabled) focusGap = 'disabled';
  else if (rest.tabIndex < 0) focusGap = 'not directly tabbable; check roving focus or pointer-only source';
  else {
    await page.keyboard.press('Shift');
    await target.evaluate(el => el.focus({ preventScroll: true }));
    await settle(page);
    focus = await target.evaluate(geometry);
    if (focus.focused) await snap('focus');
    else focusGap = 'focus did not reach control';
    await target.evaluate(el => el.blur());
  }
  const suppressed = rest.disabled && !hover.hover;
  return { files, rest, hover, focus, focusGap, hoverGap: hover.hover || suppressed ? undefined : 'pointer did not reach control',
    pointerSuppressed: suppressed || undefined, ...differences(rest, hover, focus) };
}
