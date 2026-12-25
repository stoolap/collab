import assert from "node:assert/strict";
import { installKindPage } from "./kind-browser.mjs";
import { corpusScene } from "./recording-browser.mjs";

/** Focus each control style of the drawn scene and return the rings that are not whole, not visible or not the theme's.
 * A `must` selector is checked even if its style was seen before, and is a fault if no control has it. */
export async function ringFaults(seen, must, inside) {
  const root = document.querySelector("main .tsp-surface").shadowRoot;
  const canvas = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
  const paint = (...colors) => {
    canvas.clearRect(0, 0, 1, 1);
    for (const color of colors) {
      canvas.fillStyle = color;
      canvas.fillRect(0, 0, 1, 1);
    }
    return [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3);
  };
  const luminance = color => color.map(part => part / 255).map(part => part <= .04045 ? part / 12.92 : ((part + .055) / 1.055) ** 2.4)
    .reduce((sum, part, index) => sum + part * [.2126, .7152, .0722][index], 0);
  const contrast = (a, b) => {
    const [dark, light] = [luminance(a), luminance(b)].sort((x, y) => x - y);
    return (light + .05) / (dark + .05);
  };
  const up = el => el.parentElement ?? (el.getRootNode() instanceof ShadowRoot ? el.getRootNode().host : null);
  const surface = el => {
    const layers = [];
    for (let part = el; part; part = up(part)) layers.unshift(getComputedStyle(part).backgroundColor);
    return paint("white", ...layers);
  };
  const name = el => [el.tagName.toLowerCase(), ...el.classList].join(".") + (el.dataset.variant ? `[${el.dataset.variant}]` : "");
  const filled = el => {
    canvas.clearRect(0, 0, 1, 1);
    canvas.fillStyle = getComputedStyle(el).backgroundColor;
    canvas.fillRect(0, 0, 1, 1);
    return canvas.getImageData(0, 0, 1, 1).data[3] > 0;
  };
  const frames = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
  const faults = [], checked = [], inner = [], probe = document.createElement("i"), missing = new Set(must);
  // A review card's head becomes a control when its note is measured.
  if (must.length) await frames();
  const modal = root.querySelector("dialog:modal");
  for (const el of root.querySelectorAll("button, a[href], input, select, textarea, summary, [tabindex]")) {
    if (el.tabIndex < 0 || el.matches(":disabled, .cb-ime") || modal && !modal.contains(el)) continue;
    // The areas around a control can cut its ring, so they are part of its style.
    const around = [];
    for (let part = up(el); part && around.length < 3; part = up(part)) around.unshift(name(part));
    const style = [...around, name(el)].join(" > ");
    const wanted = [...missing].filter(selector => el.matches(selector));
    if (!wanted.length && (seen.includes(style) || checked.includes(style)) || !el.checkVisibility({ visibilityProperty: true })) continue;
    const hasFill = filled(el), folded = el.closest(".cb-review-note[data-folded]");
    // A folded note opens for a link under its fold. The view must first get the scroll event of the control before it.
    if (folded) await frames();
    el.focus({ focusVisible: true });
    // The top edge of the scroll area is where a ring is cut first.
    el.scrollIntoView({ block: "start", inline: "nearest" });
    if (folded) await frames();
    if (root.activeElement !== el || !el.matches(":focus-visible")) continue;
    checked.push(style);
    for (const selector of wanted) missing.delete(selector);
    const label = `${style} "${(el.getAttribute("aria-label") ?? el.textContent).trim().slice(0, 40)}"`;
    if (!el.checkVisibility({ opacityProperty: true })) {
      faults.push(`${label}: stays transparent`);
      continue;
    }
    // A work row draws its ring on the mark that covers the row.
    const ring = getComputedStyle(el, el.matches(".cb-work-toggle") ? "::after" : undefined);
    probe.style.color = "var(--theme-focus-ring)";
    up(el).append(probe);
    const token = getComputedStyle(probe).color;
    probe.remove();
    if (ring.outlineStyle !== "solid" || ring.outlineWidth !== "2px" || String(paint(ring.outlineColor)) !== String(paint(token))) {
      faults.push(`${label}: ${ring.outlineStyle} ${ring.outlineWidth} ${ring.outlineColor}`);
      continue;
    }
    const offset = parseFloat(ring.outlineOffset);
    // A control whose neighbours cut an outside ring is named in `inside`. It has no fill of its own, except the tray's
    // `Main` tab: its fill is neutral, and the contrast below is measured on that fill.
    if (offset !== 2 && !(offset === -2 && inside.some(selector => el.matches(selector)) &&(!hasFill || el.matches(".cb-tray-main")))) {
      faults.push(`${label}: ${hasFill ? "filled" : "plain"} control with the ring at ${ring.outlineOffset}`);
    }
    const back = surface(offset < 0 ? el : up(el));
    // A dimmed control, or one in a dimmed area, dims its ring too.
    let opacity = 1;
    for (let part = el; part; part = up(part)) {
      part.getAnimations().forEach(motion => motion.effect.getComputedTiming().endTime < Infinity && motion.finish());
      opacity *= getComputedStyle(part).opacity;
    }
    const drawn = paint(ring.outlineColor).map((part, index) => part * opacity + back[index] * (1 - opacity));
    const ratio = contrast(drawn, back);
    if (ratio < 3) faults.push(`${label}: contrast ${ratio.toFixed(2)} on rgb(${back})`);
    const box = (el.matches(".cb-work-toggle") ? el.offsetParent : el).getBoundingClientRect();
    const cut = edge => {
      for (let part = up(el); part; part = up(part)) {
        const { overflowX, overflowY, overflowClipMargin, contain, contentVisibility } = getComputedStyle(part), clip = part.getBoundingClientRect();
        const paints = /paint|content|strict/.test(contain) || contentVisibility === "auto";
        const clipsX = paints || overflowX !== "visible", clipsY = paints || overflowY !== "visible";
        const room = .5 + (overflowX === "clip" ? parseFloat(overflowClipMargin) || 0 : 0);
        const sides = [
          clipsX && box.left - edge < clip.left - room && "left", clipsX && box.right + edge > clip.right + room && "right",
          clipsY && box.top - edge < clip.top - room && "top", clipsY && box.bottom + edge > clip.bottom + room && "bottom",
        ].filter(Boolean);
        if (sides.length) return `${name(part)} cuts the ring at the ${sides.join(" and ")}`;
        if (part === modal) return; // It is in the top layer, so no area around it clips it.
      }
    };
    const fault = cut(Math.max(0, offset + 2));
    if (fault) faults.push(`${label}: ${fault}`);
    if (offset < 0) inner.push(...inside.filter(selector => el.matches(selector)).map(selector => ({ selector, needed: !!cut(4) })));
  }
  root.activeElement?.blur();
  faults.push(...[...missing].map(selector => `${selector}: no such control took the focus`));
  return { faults, checked, inner };
}

/** Tab to a control at an edge of the scrolled conversation: the browser or the page must bring the whole ring into view. */
export async function verifyTabbedRing(base, engine, browser) {
  const page = await browser.newPage({ reducedMotion: "reduce" });
  const look = (act, value) => page.evaluate(async ({ act, value }) => {
    const root = document.querySelector(".tsp-surface").shadowRoot, view = root.querySelector(".cb-main-viewport");
    const el = id => root.querySelector(`[data-id="${id}"]`), box = id => el(id).getBoundingClientRect();
    const bottom = () => view.getBoundingClientRect().bottom - parseFloat(getComputedStyle(view).scrollPaddingBottom);
    const align = edge => { view.scrollTop += edge === "top" ? box("stop.30").top - view.getBoundingClientRect().top : box("stop.30").bottom - bottom(); };
    if (act === "from") el(value.id).focus({ preventScroll: true });
    if (act === "from" || act === "align") align(value.edge);
    if (act === "focus") el(value).focus({ preventScroll: true, focusVisible: true });
    if (act === "end") {
      view.scrollTop = view.scrollHeight;
      view.dispatchEvent(new Event("scroll")); // It follows the end from now on.
    }
    for (let i = 0; i < 3; i++) await new Promise(requestAnimationFrame);
    const focused = root.activeElement, at = box("stop.30");
    return { id: focused?.dataset.id, room: Math.min(at.top - view.getBoundingClientRect().top, bottom() - at.bottom), top: view.scrollTop,
      left: view.scrollHeight - view.clientHeight - view.scrollTop, following: view.hasAttribute("data-following"), center: [at.x + 10, at.y + at.height / 2] };
  }, { act, value });
  const text = (id, value) => ({ id, k: "text", p: { text: value } });
  const rows = Array.from({ length: 60 }, (_, i) => i % 20 === 10 ? { id: `stop.${i}`, k: "button", p: { text: `Open part ${i}`, actions: { click: "open" } } } : text(`line.${i}`, `Line ${i}`));
  const dock = { id: "dock", k: "col", c: [{ id: "ed", k: "editor", p: { text: "", cursor: 0, sendable: true } }] };
  const add = (node, parent) => ["add", node.id, parent, null, node], frame = (s, ops) => ({ dir: "out", verb: "f", body: { sf: "s1", s, ops } });
  try {
    await page.goto(`${base}/framework.html`);
    await installKindPage({ evaluate: expression => page.evaluate(expression) });
    for (const [width, height] of [[390, 844], [1440, 900]]) for (const dark of [false, true]) {
      const name = `${engine} ${width}px ${dark ? "dark" : "light"}`;
      await page.setViewportSize({ width, height });
      await page.evaluate(({ records, dark, height }) => window.drawKind(records, dark, 0, { reader: true, height }),
        { records: [{ dir: "out", verb: "o", body: { id: "s1", mode: "inline" } }, frame(1, [add({ id: "main", k: "col", c: rows }, "s1"), add(dock, "s1")])], dark, height });
      for (const [key, id] of [["Tab", "stop.10"], ["Shift+Tab", "stop.50"]]) for (const edge of ["top", "bottom"]) {
        const cut = await look("from", { id, edge });
        assert.ok(Math.abs(cut.room) < 1, `${name}: the control starts at the ${edge} edge: ${cut.room}`);
        await page.keyboard.press(key);
        const now = await look();
        assert.equal(now.id, "stop.30", `${name}: ${key} moves the focus to the control at the ${edge} edge`);
        assert.ok(now.room >= 3.5, `${name}: ${key} shows the whole ring at the ${edge} edge; ${now.room} px of its 4 px are in view`);
      }

      // Only the keyboard's own move makes room.
      const still = async (what, from, to, act) => {
        const before = await look("from", { id: from, edge: "top" });
        assert.equal(before.id, from, `${name}: the focus is at ${from} before ${what}`);
        await act(before);
        const after = await look();
        assert.equal(after.id, to, `${name}: the focus is at ${to} after ${what}`);
        assert.equal(after.top, before.top, `${name}: ${what} does not move the view`);
        return after.top;
      };
      await still("focus from the page's code", "stop.10", "stop.30", () => look("focus", "stop.30"));
      const pressed = await still("a pointer press", "stop.10", "stop.30", async ({ center }) => {
        await page.mouse.move(...center);
        await page.mouse.down();
      });
      await page.mouse.up(); // The page gives the keys back to the composer.
      assert.equal((await look()).top, pressed, `${name}: the end of a pointer press does not move the view`);
      await page.locator('[data-id="ed"]').click();
      const typing = await look("align", { edge: "top" });
      await page.keyboard.type("ab");
      assert.equal((await look()).top, typing.top, `${name}: typing in the composer does not move the view`);

      // A Tab to a whole control leaves a view that follows new output at its end.
      await look("focus", "stop.30");
      const end = await look("end");
      await page.keyboard.press("Tab");
      const tabbed = await look();
      assert.deepEqual([tabbed.id, tabbed.top, tabbed.following], ["stop.50", end.top, true], `${name}: Tab keeps the view at the end: ${JSON.stringify([end, tabbed])}`);
      await page.evaluate(record => window.kind.accept(record), frame(1000, Array.from({ length: 5 }, (_, i) => add(text(`more.${i}`, `More ${i}`), "main"))));
      const grown = await look();
      assert.ok(grown.top > end.top && grown.left <= 2 && grown.following, `${name}: the view follows new output after Tab: ${JSON.stringify(grown)}`);
    }
  } finally { await page.close(); }
}

// Scenes that together hold every control style of the recordings.
const wide = [
  "browser-spend", "browser-review-cards", "members", "member-work", "paper-kite", "browser-approval-inbox", "browser-mentions",
  "browser-question-multi", "steps", "tape", "browser-branch-paths", "browser-task-edited", "sign-in", "browser-addressed-phone",
  "browser-member-sheet-idle-1440", "browser-member-sheet-working-1440", "browser-work-thoughts", "group", "setup-api-key", "activity", "browser-activity-end-working",
  "browser-closing-notes-phone", "browser-filter", "browser-performance", "browser-plan-window", "browser-question-other",
  "browser-question-second", "browser-search-none", "browser-search-thread", "tern-search-thread", "close", "first-commit", "setup",
  "sign-in-form", "spend", "tasks", "trust-details",
];
const narrow = ["browser-review-cards-phone", "help-members", "members", "first-commit", "setup"];
const starts = new Set(["close", "first-commit", "setup", "setup-api-key", "sign-in", "sign-in-form", "trust-details"]);
const review = state => `.cb-review-card[data-role="collab.view.review.${state}"] > .cb-step-head`;
// Controls whose ring was cut or missing before. The check fails if a scene no longer has one.
const required = {
  "browser-review-cards": [review("handover"), review("sent-back")],
  "browser-review-cards-phone": [review("handover"), review("sent-back")],
  "member-work": [".cb-tray-main.live"], tape: [".cb-tape-open"], "browser-mentions": [".cb-tray-chev.next"],
  activity: ['[data-role="collab.view.fleet.receipt.acts"] > .cb-button', ".cb-tray-tape"],
  "browser-task-edited": [".cb-task-row"], tasks: [".cb-rail [data-project-door]", ".cb-rail-toggle", ".cb-theme-switch"],
  "help-members": [".cb-rail-head-item"], "browser-closing-notes-phone": [".cb-note-clip .cb-link", ".cb-note-clip + .cb-more"],
};

const extras = "dock.line.bar.extras";
// Parts that a click opens. `needs` are the controls that the opened part must have.
const opens = {
  "member-work": [{ on: ".cb-tray-card", type: "contextmenu", needs: [".cb-tray-menu > .mi"] }],
  "browser-member-sheet-working-1440": [{ on: ".cb-member-task", needs: [".cb-member-checklist .cb-ck-item"] }],
  tasks: [
    { on: ".cb-rail-toggle", needs: [".cb-rail[data-expanded] .cb-rail-toggle", ".cb-rail[data-expanded] [data-project-door]"] },
    { on: "[data-project-door]", needs: [".cb-file-card .cb-file-row", ".cb-file-card .cb-ov-end button"] },
  ],
  tape: [{ on: ".cb-changes-stat", needs: [".cb-changes-close", ".cb-changes-diff", ".cb-changes-file"] }],
};
const taskList = { selected: null, detail: null, rows: [{ id: 1, title: "Fold the kite", state: "open" }, { id: 2, title: "Fly the kite", state: "work" }] };

// The controls that have the ring inside. Any other inside ring is a fault, and so is one here that an outside ring would fit.
const inside = [
  ".cb-card-head", ".cb-tool-head", ".cb-work-toggle", ".cb-icon-action", '[data-role="collab.view.closing-note"] .cb-more',
  ".cb-scroll-view", ".cb-notice-open", ".cb-tray-main", ".cb-tray-tape", ".cb-member-bar button", ".cb-ck-pill",
  '[data-role="collab.view.queue.item"] .cb-button', ".cb-usage-body", ".cb-tool-target .cb-link", ".cb-note-clip .cb-link", ".cb-st-row .cb-seg",
  ".cb-changes-open-file", ".cb-changes-diff",
];

export async function verifyFocusRings({ corpus, evaluate, send }) {
  if (!corpus) return;
  const faults = [], styles = {}, inner = {};
  for (const dark of [false, true]) {
    for (const [width, scenes] of [[1200, wide], [390, narrow]]) for (const scene of scenes) {
      const seen = styles[`${width}${dark}`] ??= [];
      // The review cards must scroll, so that a card's head meets the top edge.
      const height = scene.startsWith("browser-review-cards") ? 500 : 900;
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      // The Web draws a group's own screen as a Reader, also when the recording is of a terminal.
      // With a project, the names of its files are links.
      const drawing = corpusScene(corpus, scene), { sf, s } = drawing.findLast(record => record.verb === "f").body;
      const drawn = JSON.stringify(drawing), bar = drawn.includes(`"id":"${extras}"`);
      const folder = bar ? { id: `${extras}.folder`, k: "seg", p: { text: "/project", project: "project", role: "ring.folder", icon: "folder", actions: { click: "copy" } } }
        : { id: "project.folder", k: "text", p: { text: "/project" } };
      const ops = [["add", folder.id, bar ? extras : "main", null, folder]];
      if (scene === "browser-task-edited") ops.push(["set", "layer.board.tasks", taskList]);
      const records = JSON.stringify([...drawing, { dir: "out", verb: "f", body: { sf, s: s + 1, ops } }]);
      await evaluate(`(async () => {
        const [{ projectFolder }, { ThemeSwitch }] = await Promise.all([import('/src/tsp/kinds/files.tsx'), import('/src/pages/theme-switch.tsx')]);
        const provider = { list: async () => ({ entries: [{ name: 'src', dir: true }, { name: 'kite.md' }], more: 0 }) }, choice = { choice: 'system', next: 'light' };
        window.collabTheme = { subscribe: () => () => {}, snapshot: () => choice, advance() {} };
        for (const key of ['ring rail', 'ring files:/project']) localStorage.removeItem(key);
        document.querySelector('main').style.width = '${width}px';
        await window.drawKind(${starts.has(scene) ? records : records.replaceAll('"mode":"screen"', '"mode":"inline"')},${dark}, 0, { reader: true, liveMemberBar: true, height: ${height},
          rail: { extras: '${extras}', name: 'paper-kite', logo: '/assets/favicon.svg', storageKey: 'ring rail', themeSwitch: ThemeSwitch },
          roles: { 'ring.folder': projectFolder(provider, 'ring files') }, fileView: { folder: '${folder.id}', provider } });
      })()`);
      for (const { on, type = "click", needs } of [{ needs: required[scene] ?? [] }, ...opens[scene] ?? []]) {
        if (on) await evaluate(`(async () => {
          const el = document.querySelector('main .tsp-surface').shadowRoot.querySelector(${JSON.stringify(on)}), { x, y } = el.getBoundingClientRect();
          el.dispatchEvent(new MouseEvent('${type}', { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y }));
          for (let i = 0; i < 4; i++) await new Promise(requestAnimationFrame);
        })()`);
        const found = await evaluate(`(${ringFaults})(${JSON.stringify(seen)}, ${JSON.stringify(needs)}, ${JSON.stringify(inside)})`);
        seen.push(...found.checked);
        for (const { selector, needed } of found.inner) inner[selector] ||= needed;
        faults.push(...found.faults.map(fault => `${scene}${on ? ` after ${on}` : ""} ${width}px ${dark ? "dark" : "light"}: ${fault}`));
      }
    }
  }
  // The next checks draw in the usual window. In the narrow one, the status bar drops the parts that do not fit.
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  await evaluate("Object.assign(document.querySelector('main').style, { width: '', height: '700px' }); delete window.collabTheme");
  for (const selector of inside) if (!inner[selector]) faults.push(`${selector}: ${selector in inner ? "an outside ring fits, so the inside ring must go" : "no scene shows its inside ring"}`);
  assert.deepEqual(faults, [], "every control shows the theme's whole focus ring");
  console.log(`Chromium: ${new Set(Object.values(styles).flat()).size} control styles show one whole focus ring in both themes`);
}
