import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { verifyAccentFills } from "./accent-browser.mjs";
import { readJsonl, readKind } from "./kind-browser.mjs";
import { corpusScene } from "./recording-browser.mjs";
import { verifyPalette, visibleContrast } from "./theme-browser.mjs";
import { verifyTypography } from "./type-browser.mjs";

/** A main action button has the weight and side padding of the button beside it: its fill marks it, not its text. */
export async function verifyDecisionButtons({ corpus, evaluate, shots, capture }) {
  if (!corpus) return;
  const band = ".cb-decision-band", plan = '[data-id^="layer.plan.body.acts.', task = '[data-id="layer.diff.body.acts.';
  const cases = [
    ["permission", "browser-permission-command", `${band} [data-tip^="Allow once"]`, `${band} [data-tip^="Deny"]`],
    ["ask", "browser-question-single", `${band} [data-variant="primary"]`, `${band} button:not([data-variant="primary"])`],
    ["poll", null, `${band} [data-variant="primary"]`, `${band} button:not([data-variant="primary"])`],
    ["plan-approval", "browser-approval", '[data-role="collab.view.plan.approval"] [data-variant="primary"]',
      '[data-role="collab.view.plan.approval"] button:not([data-variant="primary"])'],
    ["plan-panel", "browser-plan-window", `${plan}ok"]`, `${plan}back"]`],
    ["plan-panel-whole-note", "browser-plan-window", `${plan}back"]`, `${plan}ok"]`],
    ["task-panel", "browser-task-diff", `${task}ok"]`, `${task}back"]`],
  ];
  const failures = [];
  for (const dark of [false, true]) for (const [name, scene, main, beside] of cases) {
    const records = scene ? corpusScene(corpus, scene) : readKind("poll");
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
    const weights = await evaluate(`(() => {
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      // The band fill needs the reviewer's own turn, which the task scene does not have.
      const panel = root.querySelector('[data-role="collab.view.review.plan"], [data-role="collab.view.review.task"]');
      if (panel) panel.dataset.reviewState = 'yours';
      if (${JSON.stringify(name)} === 'plan-panel-whole-note') root.querySelector('.cb-review-target').dataset.target = 'Whole plan';
      const styles = ${JSON.stringify([main, beside])}.map(selector => getComputedStyle(root.querySelector(selector)));
      return { weights: styles.map(style => style.fontWeight), insets: styles.map(style => style.paddingInline), marked: styles[0].backgroundColor !== styles[1].backgroundColor || styles[0].boxShadow !== styles[1].boxShadow };
    })()`);
    const label = `button-weight-${name}-${dark ? "dark" : "light"}`;
    if (shots) await capture(label);
    if (!weights.marked || weights.weights.join() !== "500,500" || weights.insets.join() !== "12px,12px") failures.push({ label, ...weights });
  }
  const projects = await projectsWeights(evaluate);
  if (projects.join() !== "400,400") failures.push({ label: "button-weight-projects", weights: projects });
  assert.deepEqual(failures, [], "a main action button has the weight and the 12 px side padding of the button beside it");
  console.log("Chromium: seven main action buttons have the weight and side padding of the button beside them in both themes, and Open Folder on the desktop's Projects page");
}

/** The computed weights of Open Folder and Open Address, on the desktop's page with its own styles and no scripts. */
function projectsWeights(evaluate) {
  const desktop = file => readFileSync(join(process.env.COLLAB_WEB_BROWSER_REPO || resolve(".."), "desktop", "pages", file), "utf8");
  const html = desktop("projects.html").replace(/<script\b[^>]*><\/script>/g, "")
    .replace("<!-- live-styles -->", '<link rel="stylesheet" href="/src/pages/live.css">')
    .replace(/<link rel="stylesheet" href="\/(shell|projects)\.css">/g, (_, name) => `<style>${desktop(`${name}.css`)}</style>`);
  return evaluate(`(async () => {
    const frame = document.createElement('iframe');
    frame.srcdoc = ${JSON.stringify(html)};
    const loaded = new Promise(resolve => { frame.onload = resolve; });
    document.body.append(frame);
    await loaded;
    const page = frame.contentDocument;
    const weights = ['button.open-folder', '#open-address'].map(selector => frame.contentWindow.getComputedStyle(page.querySelector(selector)).fontWeight);
    // Without its own styles the page would pass with the browser's defaults.
    const sheets = [...page.styleSheets].filter(sheet => sheet.cssRules.length).length;
    if (sheets !== 3) throw new Error("The Projects page has " + sheets + " of its 3 style sheets");
    frame.remove();
    return weights;
  })()`);
}

export async function verifyDisabledHover({ corpus, evaluate, send, shots, capture }) {
  if (!corpus) return;
  const cases = [
    ["next-question", "browser-question-first",'.cb-decision-actions button[data-variant="primary"]'],
    ["vote", null, '[data-id="dock.ballot.foot.vote1"]'],
    ["question-choice", "browser-question-other", ".q-choice:disabled"],
    ["modal-save-key", "sign-in-form", '[data-id="layer.sign-in.setup.step.actions.submit"]'],
    ["setup-save-key", "setup-api-key", '[data-id="main.setup.step.actions.submit"]'],
    ["task-save", "browser-task-edited", ".cb-task-form button[type=submit]"],
  ];
  const find = (selector, text) => `Array.from(document.querySelector('main .tsp-surface').shadowRoot.querySelectorAll(${JSON.stringify(selector)}))
    .find(el => ${text === undefined ? "true" : `el.textContent.trim() === ${JSON.stringify(text)}`})`;
  const move = point => send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
  const box = (selector, text) => evaluate(`(() => {
    const el = ${find(selector, text)};
    if (!el) throw new Error(${JSON.stringify(`Missing ${selector}${text ? ` (${text})` : ""}`)});
    el.scrollIntoView({block: 'nearest'});
    const { x, y, width, height } = el.getBoundingClientRect();
    return { x, y, width, height };
  })()`);
  const center = ({ x, y, width, height }) => ({ x: x + width / 2, y: y + height / 2 });
  const click = async (selector, text) => {
    const point = center(await box(selector, text));
    for (const type of ["mousePressed", "mouseReleased"])
      await send("Input.dispatchMouseEvent", { type, ...point, button: "left", clickCount: 1 });
  };
  const sample = selector => evaluate(`(async () => {
    const el = ${find(selector)};
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    await Promise.allSettled(el.getAnimations().map(a => a.finished));
    const { backgroundColor, backgroundImage, color, cursor } = getComputedStyle(el);
    return { disabled: el.matches(':disabled, [aria-disabled="true"]'), hover: el.matches(':hover'),
      paint: { backgroundColor, backgroundImage, color, cursor } };
  })()`);
  const failures = [];
  for (const dark of [false, true]) for (const [name, scene, selector] of cases) {
    const label = `disabled-${name}-${dark ? "dark" : "light"}`;
    const records = scene ? corpusScene(corpus, scene) : readKind("poll");
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
    if (name === "task-save") await click(".cb-task-head-actions button", "Edit");
    const rect = await box(selector);
    const clip = { ...rect, scale: 1 };
    await move({ x: 0, y: 0 });
    const rest = await sample(selector);
    assert.ok(rest.disabled && !rest.hover, `${label}: disabled at rest`);
    if (shots) await capture(`${label}-rest`, clip);
    await move(center(rect));
    const hover = await sample(selector);
    assert.ok(hover.disabled && hover.hover, `${label}: pointer reaches the disabled control`);
    if (shots) await capture(`${label}-hover`, clip);
    if (JSON.stringify(rest.paint) !== JSON.stringify(hover.paint)) failures.push({ label, rest: rest.paint, hover: hover.paint });
  }
  await move({ x: 0, y: 0 });
  assert.deepEqual(failures, [], "disabled controls keep the same paint and cursor under the pointer");
  console.log("Chromium: six disabled controls keep the same paint and cursor in both themes");
}

async function verifyThoughtTitles({ evaluate, shots, capture }, { clickKind }) {
  const records = [
    { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
    { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, { id: "main", k: "col", c: [
      { id: "reply", k: "col", p: { chatPart: "reply" }, c: [
        { id: "thought", k: "section", p: { chatPart: "thought", collapsed: true, collapsible: true }, c: [
          { id: "reason", k: "md", p: { text: "**@lark · Updating browser smoke flow**\n\nKeep **bold words** and `tern shot` in the body.\n\n**@lark · Extending visible-body check**" } },
        ] },
      ] },
      { id: "answer", k: "md", p: { text: "## Normal message heading\n\n**Normal bold paragraph** with *italic text and `inline code`*." } },
    ] }]] } },
  ];
  for (const dark of [false, true]) {
    await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true })`);
    await clickKind(".cb-section-head");
    await clickKind(".cb-section-head");
    const styles = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const style = el => {
        const { color, fontSize, fontWeight } = getComputedStyle(el);
        return { color, fontSize, fontWeight };
      };
      const reason = root.querySelector('[data-id="reason"]');
      const heads = [...reason.querySelectorAll('.cb-thought-step > .cb-section-head')];
      const titles = heads.map(head => head.querySelector('.cb-head strong'));
      const bodyBold = [...reason.querySelectorAll('.cb-section-body strong')];
      const [inline] = bodyBold;
      const answer = root.querySelector('[data-id="answer"]');
      const code = getComputedStyle(reason.querySelector('.cb-section-body code'));
      const muted = document.createElement('span');
      muted.style.color = 'var(--theme-muted)';
      reason.append(muted);
      const color = style(muted).color;
      muted.style.color = 'var(--t1)';
      const ink = style(muted).color;
      muted.remove();
      return { expanded: heads.map(head => head.getAttribute('aria-expanded')), titles: titles.map(style),
        visible: titles.map(el => el.checkVisibility()), titleText: titles.map(el => el.textContent), bodyBold: bodyBold.map(el => el.textContent),
        inline: style(inline), body: style(inline.parentElement),
        thoughtCode: { style: code.fontStyle, family: code.fontFamily },
        thoughtBodyStyle: getComputedStyle(inline.parentElement).fontStyle,
        answerCodeStyle: getComputedStyle(answer.querySelector('code')).fontStyle,
        heading: style(answer.querySelector('h2')), normalBold: style(answer.querySelector('strong')), color, ink };
    })()`);
    assert.deepEqual(styles.expanded, ["true", "true"]);
    assert.deepEqual(styles.visible, [true, true]);
    assert.deepEqual(styles.titleText, ["@lark · Updating browser smoke flow", "@lark · Extending visible-body check"]);
    assert.deepEqual(styles.bodyBold, ["bold words"]);
    // A2: an opened thought's step titles read as headings, in ink and semibold.
    assert.deepEqual(styles.titles, Array(2).fill({ color: styles.ink, fontSize: "14px", fontWeight: "600" }));
    assert.equal(styles.body.fontSize, "14px");
    assert.equal(styles.inline.fontSize, styles.body.fontSize);
    assert.equal(styles.inline.color, styles.body.color);
    assert.ok(+styles.inline.fontWeight > +styles.body.fontWeight);
    assert.equal(styles.thoughtCode.style, "normal", "inline code in a thought is upright");
    assert.match(styles.thoughtCode.family, /monospace/);
    assert.equal(styles.thoughtBodyStyle, "normal", "A2 draws a thought's body upright");
    assert.equal(styles.answerCodeStyle, "italic", "inline code in an emphasized message keeps its style");
    assert.equal(styles.normalBold.fontSize, "16px");
    assert.equal(styles.normalBold.fontWeight, styles.inline.fontWeight);
    assert.notEqual(styles.normalBold.color, styles.color);
    assert.equal(styles.heading.fontWeight, "600");
    assert.equal(styles.heading.fontSize, "19px");
    if (shots) await capture(`thought-titles-${dark ? "dark" : "light"}`);
  }
  console.log("Chromium: opened thought titles are ink and semibold; body and reply styles are unchanged");
}

async function verifyInteractionFills({ evaluate, send }, { harness }) {
  const records = readKind("work-fold");
  records.find(record => record.verb === "o").body.mode = "inline";
  const dock = readJsonl(new URL("../fixtures/dock.jsonl", import.meta.url))
    .find(record => record.verb === "f").body.ops.find(op => op[1] === "dock");
  const bar = dock[4].c.find(node => node.id === "dock.line").c
    .find(node => node.id === "dock.line.bar").c.find(node => node.id === "dock.line.bar.extras");
  const unread = bar.c.find(node => node.id.endsWith(".unread"));
  Object.assign(unread.p, { tone: "warning", text: undefined });
  unread.c = [{ id: `${unread.id}.label`, k: "text", p: { spans: [{ t: "messages · 1 new", s: "warning" }] } }];
  const branch = { id: `${bar.id}.head`, k: "seg", p: { text: "main", icon: "branch", actions: { click: "branch" } } };
  bar.c.splice(1, 0, branch);
  const frame = records.find(record => record.verb === "f");
  const rows = frame.body.ops[0][4].c;
  const older = i => ({ id: `old-${i}`, k: "tool", p: { name: "read", status: "done", target: `sample-${i}.txt` } });
  rows.splice(1, 0, ...Array.from({ length: 5 }, (_, i) => older(i)));
  rows.find(row => row.id === "answer").c[0].c[0].p.text = "**Check the edge case**\n\nThe input can be empty.";
  frame.body.ops.push(dock);

  const neutral = `[data-id="${branch.id}"]`;
  const warning = '[data-id="dock.line.bar.extras.unread"]';
  const sample = selector => evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const selector = ${JSON.stringify(selector)};
    const el = root.querySelector(selector);
    const style = getComputedStyle(el);
    const canvas = new OffscreenCanvas(1, 1).getContext('2d');
    canvas.fillStyle = style.backgroundColor;
    canvas.fillRect(0, 0, 1, 1);
    return { alpha: canvas.getImageData(0, 0, 1, 1).data[3], background: style.backgroundColor,
      ink: getComputedStyle(el.querySelector('.cb-t-warning, .cb-fold-label') ?? el).color,
      text: getComputedStyle(root.querySelector('.cb-surface')).color,
      outline: [style.outlineWidth, style.outlineStyle], contrast: (${visibleContrast})(root, selector + ', ' + selector + ' *') };
  })()`);
  const away = () => send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 0, y: 0 });
  const hover = async selector => {
    const point = await evaluate(`window.centerOf(${JSON.stringify(selector)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
    return point;
  };
  const contrast = ({ contrast }, label) => {
    assert.ok(contrast.checked > 0, `${label}: visible text`);
    assert.deepEqual(contrast.low, [], `${label}: 4.5:1 contrast`);
  };
  const mouse = (type, point, buttons) => send("Input.dispatchMouseEvent", { type, ...point, button: "left", buttons, clickCount: 1 });

  for (const dark of [false, true]) {
    await away();
    await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true })`);
    for (const selector of [neutral, warning]) {
      const rest = await sample(selector);
      const point = await hover(selector);
      const hovered = await sample(selector);
      assert.equal(rest.alpha, 0);
      assert.equal(hovered.alpha, Math.round(255 * .06));
      if (selector === neutral) {
        assert.notEqual(rest.ink, hovered.ink);
        assert.equal(hovered.ink, hovered.text);
      } else assert.notEqual(hovered.ink, hovered.text, "the warning keeps its meaning color");
      contrast(hovered, selector);
      await mouse("mousePressed", point, 1);
      const pressed = await sample(selector);
      assert.equal(pressed.alpha, Math.round(255 * .10));
      contrast(pressed, selector);
      await mouse("mouseReleased", point, 0);
    }
    for (const selector of [".cb-work-head.cb-work-toggles", ".cb-work-line", ".cb-thought-step > .cb-section-head"]) {
      await hover(selector);
      const row = await sample(selector);
      assert.equal(row.alpha, 0, `${selector} does not paint a hover background`);
      if (selector === ".cb-work-line") assert.equal(row.ink, row.text);
    }
  }
  await away();
  await send("Emulation.setEmulatedMedia", { features: [{ name: "forced-colors", value: "active" }] });
  try {
    const rest = await sample(neutral);
    await hover(neutral);
    const hovered = await sample(neutral);
    assert.equal(hovered.background.match(/\d+/g).slice(0, 3).join(),
      rest.background.match(/\d+/g).slice(0, 3).join(), "hover uses the system background in forced colors");
    await harness("key", "Tab");
    await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-work-line').focus()`);
    assert.deepEqual((await sample(".cb-work-line")).outline, ["2px", "solid"]);
  } finally {
    await send("Emulation.setEmulatedMedia", { features: [] });
  }
  console.log("Chromium: status hover and press use 6% and 10%; work rows stay clear, and warnings and focus remain readable");
}

async function verifyFenceControls({ evaluate, send, shots, capture }, { harness }) {
  const line = "$ printf 'one\\n'";
  const records = readKind("md").filter(({ verb }) => verb === "o" || verb === "f").slice(0, 2);
  records[0].body.mode = "inline";
  const draw = (dark, code = line) => {
    records[1].body.ops[0][4].c = [{ id: "fence", k: "md", p: { text: `\`\`\`sh\n${code}\n\`\`\`` } }];
    return evaluate(`drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true })`);
  };
  const move = point => send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
  const mouse = (type, point) => send("Input.dispatchMouseEvent", { type, ...point, button: "left", buttons: type === "mousePressed" ? 1 : 0, clickCount: 1 });
  const size = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  await evaluate(`window.fence = () => document.querySelector('.tsp-surface').shadowRoot;
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
      writeText: async text => { window.fenceClipboard = text; },
    } });`);
  try {
    for (const width of [1100, 390]) {
      await size(width);
      for (const dark of [false, true]) {
        await move({ x: width - 1, y: 699 });
        await draw(dark);
        const code = () => evaluate(`fence().querySelector('.code pre').getBoundingClientRect().toJSON()`);
        const rest = await code();
        const button = await evaluate(`centerOf('.code-copy')`);
        await move(button);
        assert.equal(await evaluate(`getComputedStyle(fence().querySelector('.code-head')).opacity`), "1");
        assert.ok(await evaluate(`fence().querySelector('.code-head').getBoundingClientRect().bottom <= ${rest.top}`),
          "the control row ends before the selectable code starts");
        assert.deepEqual(await code(), rest, "hover does not move the code");
        await evaluate(`window.fenceClipboard = null`);
        await mouse("mousePressed", button);
        await mouse("mouseReleased", button);
        assert.equal(await evaluate(`fenceClipboard`), line);
        if (shots) await capture(`fence-copy-${width}-${dark ? "dark" : "light"}`);
      }
    }
    await move({ x: 389, y: 699 });
    await draw(false);
    await evaluate(`fence().querySelector('.cb-main-viewport').focus()`);
    await harness("key", "Tab");
    assert.equal(await evaluate(`fence().activeElement?.matches('.code-copy:focus-visible')`), true, "Tab reaches Copy");
    assert.equal(await evaluate(`getComputedStyle(fence().querySelector('.code-head')).opacity`), "1");
    await evaluate(`window.fenceClipboard = null`);
    await harness("key", "Enter");
    assert.equal(await evaluate(`fenceClipboard`), line);

    await send("Emulation.setTouchEmulationEnabled", { enabled: true });
    const long = `${line} ${"argument ".repeat(10)}last`;
    await draw(true, long);
    assert.equal(await evaluate(`getComputedStyle(fence().querySelector('.code-head')).opacity`), "1");
    await evaluate(`window.fenceClipboard = null`);
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [await evaluate(`centerOf('.code-copy')`)] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    assert.equal(await evaluate(`fenceClipboard`), long);
    if (shots) await capture("fence-copy-390-touch-dark");
  } finally {
    await evaluate(`delete navigator.clipboard`);
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
    await size(1000);
  }
  console.log("Chromium: Markdown copy controls leave the code clear and work by mouse, keyboard and touch");
}

async function verifyMemberBarWidths({ evaluate, send, shots, capture }, { clickKind }) {
  const records = [...readKind("checklist"), { dir: "out", verb: "f", body: { sf: "s1", s: 2, ops: [
    ["add", "layer", "s1", null, { id: "layer", k: "col", c: [
      { id: "activity", k: "col", p: { role: "collab.member-bar" }, c: [
        { id: "member", k: "col", p: { role: "collab.view.tray.card", ref: "cedar", item: "agent", status: "running" } },
      ] },
    ] }], ["move", "dock.hud", "activity", null], ["set", "dock.hud", { mode: "topbar" }],
  ] } }];
  const size = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  try {
    for (const dark of [false, true]) {
      await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true, liveMemberBar: true })`);
      for (const width of [390, 480, 1440]) {
        await size(width);
        assert.ok(await evaluate(`(() => {
          const bar = document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-member-bar'), rect = el => el.getBoundingClientRect();
          return ['.cb-member-capsule', 'button.cb-member-task'].map(part => bar.querySelector(part)).every(el =>
            rect(el).width > 0 && rect(el).right <= rect(bar).right);
        })()`), `${width}px: member and task meter fit`);
      }
      await size(480);
      await clickKind(".cb-member-task");
      assert.ok(await evaluate(`(() => {
        const popup = document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-member-checklist');
        const rect = popup?.getBoundingClientRect();
        return rect?.width > 0 && rect.left >= 0 && rect.right <= innerWidth;
      })()`), "the task panel stays within the window");
      if (shots) await capture(`member-bar-task-panel-${dark ? "dark" : "light"}`);
    }
  } finally {
    await size(1000);
  }
  console.log("Chromium: the members, the task meter and its panel fit in a narrow window");
}

export async function verifyKindStyles(ctx, gestures) {
  const { evaluate, send, requests } = ctx;
  await verifyAccentFills(ctx, gestures);
  await verifyThoughtTitles(ctx, gestures);
  await verifyInteractionFills(ctx, gestures);
  await verifyTypography({ evaluate, send });
  await verifyFenceControls(ctx, gestures);
  await verifyMemberBarWidths(ctx, gestures);
  // `el`: its forms submit nothing, its text and dropped attributes run nothing and load nothing.
  {
    const records = readKind("el");
    await evaluate(`(() => {
      window.ran = [];
      window.alert = () => window.ran.push("alert");
      document.addEventListener("submit", () => window.ran.push("submit"), true);
      window.addEventListener("beforeunload", () => window.ran.push("unload"));
    })()`);
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    const href = await evaluate("location.href");
    for (const id of ["main.unsafe", "main.form.go", "main.form.inner.go", "main.form.l.t"]) {
      const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", buttons: 0, clickCount: 1 });
    }
    await new Promise(r => setTimeout(r, 300));
    const found = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      return { ran: window.ran, forms: root.querySelectorAll('form, script, [onclick], [style*="url"], [href], [src]').length,
        types: [...root.querySelectorAll('button.cb-el')].map(b => b.type) };
    })()`);
    assert.deepEqual(found, { ran: [], forms: 0, types: ["button", "button", "button"] }, "el");
    assert.equal(await evaluate("location.href"), href);
    assert.deepEqual(requests.filter(url => url.includes("example.invalid")), [], "el must not request external resources");
    assert.deepEqual((await evaluate("window.kindEvents")).map(e => e.act ?? e.id), ["submit", "inner", "main.form.l.in"], "el events");
  }
  console.log("Chromium: el forms submit nothing; its text and dropped attributes run and load nothing");
  // A newly opened meter already reports its value. Its bar must paint that share on the first draw.
  {
    const values = [0, 70, 80, 100];
    const records = [
      { dir: "out", verb: "o", body: { id: "meters", mode: "screen" } },
      { dir: "out", verb: "f", body: { sf: "meters", s: 1, ops: [["add", "main", "meters", null,
        { id: "main", k: "col", c: values.map(value => ({ id: `meter-${value}`, k: "meter",
          p: { value: value / 100, thresholds: { warn: 0.7, bad: 0.9 } } })) }]] } },
    ];
    for (const dark of [false, true]) {
      const fills = await evaluate(`(async () => {
        await window.drawKind(${JSON.stringify(records)}, ${dark}, 0);
        const root = document.querySelector('.tsp-surface').shadowRoot;
        return [...root.querySelectorAll('.cb-mt-track')].map(track => {
          const fill = track.querySelector('.cb-mt-fill');
          const { width, height } = track.getBoundingClientRect();
          for (const animation of fill.getAnimations()) { animation.pause(); animation.currentTime = 0; }
          return { width, height, filled: 100 * fill.getBoundingClientRect().width / width,
            clip: getComputedStyle(fill).clipPath, ink: getComputedStyle(fill).backgroundColor };
        });
      })()`);
      assert.equal(fills.length, values.length);
      for (const [i, { width, height, filled, clip, ink }] of fills.entries()) {
        const label = `${values[i]}% meter on first draw (${dark ? "dark" : "light"})`;
        assert.ok(width > 0 && height > 0 && Math.abs(filled - values[i]) < 0.1, label);
        if (values[i] > 0) {
          assert.equal(clip, "none", label);
          assert.notEqual(ink, "rgba(0, 0, 0, 0)", label);
        }
      }
    }
  }
  console.log("Chromium: 0%, 70%, 80% and 100% meters paint their full share on the first draw in both themes");
  // Measure and motion kinds at a wide and a narrow window: sizes that do not depend on the font, as Tern 0.9.59's
  // layout of the same fixtures gives them. Widths beside text vary with the font, so they get a few pixels.
  {
    const sizes = async (kind, selector) => {
      const records = readKind(kind);
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      return evaluate(`[...document.querySelector('main .tsp-surface').shadowRoot.querySelectorAll(${JSON.stringify(selector)})]
        .map(el => { const r = el.getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height), Math.round(r.y)]; })`);
    };
    const near = (got, want, slack, what) => assert.ok(got.length === want.length && got.every((v, i) => Math.abs(v - want[i]) <= slack), `${what}: ${got} vs ${want}`);
    for (const [width, tern] of [[1000, { plots: [924, 978, 702], fill: 237, rows: 1 }],
      [420, { plots: [344, 398, 122], fill: 63, rows: 2 }]]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 1000, deviceScaleFactor: 1, mobile: false });
      const tracks = await sizes("meter", ".cb-mt-track");
      near(tracks.map(t => t[1]), [4, 6, 10, 4, 6, 6], 0, "meter track heights");
      const trackRoom = await evaluate(`Array.from(document.querySelector('main .tsp-surface').shadowRoot.querySelectorAll('.cb-mt-track, .cb-mt-wave'), track => {
        const meter = track.parentElement;
        const gap = parseFloat(getComputedStyle(meter).columnGap);
        const labels = [...meter.children].filter(child => child !== track);
        return Math.max(40, meter.getBoundingClientRect().width - labels.reduce((sum, child) => sum + child.getBoundingClientRect().width + gap, 0));
      })`);
      const shapes = await sizes("meter", ".cb-mt-ring, .cb-mt-blocks, .cb-mt-wave");
      near([...tracks.map(t => t[0]), shapes.at(-1)[0]], trackRoom, 1, `meter tracks and wave fit the room left by the current font at ${width}`);
      near([...shapes.slice(0, -1).flatMap(s => s.slice(0, 2)), shapes.at(-1)[1]], [24, 24, 98, 18, 38, 10, 16], 0, `meter shapes at ${width}`);
      const chart = await sizes("chart", ".c, .plot, .ring");
      const [line, area, steps, ring] = chart.slice(-4);
      near([...chart[0].slice(0, 2), line[1], area[1], steps[1], ...ring.slice(0, 2)], [8, 8, 60, 60, 60, 76, 76], 0, `chart shapes at ${width}`);
      near([line[0], area[0], steps[0]], tern.plots, 6, `chart widths beside labels at ${width}`);
      const progress = await sizes("progress", ".fill");
      near([progress[5][0], progress[5][1]], [tern.fill, 4], 2, `indeterminate fill at ${width}`);
      const tiles = await sizes("stats", '[data-id="main.four"] .cb-stat');
      assert.equal(new Set(tiles.map(t => t[2])).size, tern.rows, `stats rows at ${width}`);
      near((await sizes("effort", ".cb-effort")).flatMap(s => s.slice(0, 2)), Array(20).fill(14), 0, "effort");
    }
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 1000, deviceScaleFactor: 1, mobile: false });
    // Under reduced motion nothing in these kinds moves; with motion, each of them runs its own.
    const moving = async kind => {
      await sizes(kind, "*");
      return evaluate("document.querySelector('main .tsp-surface').shadowRoot.getAnimations().filter(a => a.playState === 'running').length");
    };
    const kinds = ["spinner", "shimmer", "progress", "meter", "chart", "effort"];
    const running = [];
    for (const kind of kinds) running.push(await moving(kind));
    assert.ok(running.slice(0, 3).every(n => n > 0), `animations with motion: ${running}`);
    // A value set after the first draw: with motion it eases to the new value, under reduced motion it is there at once.
    const updates = async () => {
      const changes = [["meter", "main.shapes.blocks", { value: 0.9 }], ["meter", "main.bars.md.m", { value: 0.2 }],
        ["chart", "main.bars", { series: [{ value: 9 }, { value: 1 }, { value: 4 }, { value: 2 }, { value: 6 }] }], ["progress", "main.part", { value: 0.9 }]];
      const found = [];
      for (const [kind, id, props] of changes) {
        await sizes(kind, "*");
        // the arrival animations end first: only what the update starts is counted
        await new Promise(r => setTimeout(r, 1500));
        found.push(await evaluate(`(async () => {
          window.kind.accept({ dir: "out", verb: "f", params: {}, body: { sf: "s1", s: 99, ops: [["set", ${JSON.stringify(id)}, ${JSON.stringify(props)}]] } });
          await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
          return document.querySelector('main .tsp-surface').shadowRoot.getAnimations().filter(a => a.playState === 'running').length;
        })()`));
      }
      return found;
    };
    const eased = await updates();
    assert.ok(eased.every(n => n > 0), `transitions after an update with motion: ${eased}`);
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    const still = [];
    for (const kind of kinds) still.push(await moving(kind));
    const updated = await updates();
    await send("Emulation.setEmulatedMedia", { features: [] });
    assert.deepEqual(still, [0, 0, 0, 0, 0, 0], "reduced motion");
    assert.deepEqual(updated, [0, 0, 0, 0], "reduced motion after an update");
  }
  console.log("Chromium: meter, chart, progress, stats and effort sizes match Tern's layout at 1000 and 420 px; reduced motion stills every kind, also after an update");
}

export async function verifyRichSpans({ evaluate, shots, capture }) {
  const paint = async (kind, dark, selector, read) => {
    await evaluate(`window.drawKind(${JSON.stringify(readKind(kind))}, ${dark})`);
    return evaluate(`(${read})(document.querySelector('.tsp-surface').shadowRoot, ${JSON.stringify(selector)})`);
  };
  for (const dark of [false, true]) {
    const { diff, highlighted } = await paint("item", dark, ".cb-item-label", (root, selector) => {
      const labels = ["main.add", "main.del"].map(id => root.querySelector(`[data-id="${id}"] ${selector}`));
      const diff = labels.map(label => {
        const sign = getComputedStyle(label.firstElementChild);
        return { color: sign.color, font: sign.fontFamily, normal: getComputedStyle(label).color };
      });
      return { diff, highlighted: [...labels[0].querySelectorAll("mark")].map(mark => mark.textContent).join("") };
    });
    const warning = await paint("seg", dark, '[data-id="dock.bar.spans"] .cb-seg-t', (root, selector) => {
      const label = root.querySelector(selector);
      return [getComputedStyle(label.lastElementChild).color, getComputedStyle(label).color];
    });
    if (shots) await capture(`kind-seg${dark ? "-dark" : ""}`);
    const statFont = await paint("stats", dark, '[data-id="main.four"] .cb-stat-value .cb-t-mono', (root, selector) =>
      getComputedStyle(root.querySelector(selector)).fontFamily);
    const meterColors = await paint("meter", dark, '[data-id="main.bars.parts.m"] .cb-mt-part', (root, selector) =>
      [...root.querySelectorAll(selector)].map(part => getComputedStyle(part).backgroundColor));
    const codePanel = await paint("code", dark, '.cb-code', (root, selector) =>
      getComputedStyle(root.querySelector(selector)).backgroundColor);
    const markdownFill = await paint("md", dark, '.cb-md .code', (root, selector) => {
      const pixel = document.createElement('canvas').getContext('2d');
      pixel.fillStyle = getComputedStyle(root.querySelector(selector)).backgroundColor;
      pixel.fillRect(0, 0, 1, 1);
      return [...pixel.getImageData(0, 0, 1, 1).data];
    });
    assert.equal(codePanel, dark ? "rgb(21, 27, 35)" : "rgb(255, 255, 255)", "bordered code panel fill");
    if (dark) assert.deepEqual(markdownFill, [21, 27, 35, 255], "dark Markdown code keeps the panel fill");
    else {
      const [r, g, b, alpha] = markdownFill;
      assert.ok(r === g && g === b && r < 255 && alpha === 255, "light Markdown code keeps a visible neutral fill");
    }
    assert.notEqual(diff[0].color, diff[1].color, "diff signs use distinct addition and removal colors");
    for (const sign of diff) {
      assert.notEqual(sign.color, sign.normal, "diff signs are not the default label color");
      assert.match(sign.font, /monospace/, "diff signs use a monospace font");
    }
    assert.notEqual(warning[0], warning[1], "a warning span in seg has its own color");
    assert.match(statFont, /monospace/, "a stat value uses the shared mono style");
    assert.equal(meterColors[1], diff[0].color, "the success meter fill and ins span share a palette");
    assert.equal(new Set(meterColors).size, 3, "meter parts keep distinct token colors");
    assert.equal(highlighted, "changed line", "list search highlights a match across formatted spans");
  }
  console.log("Chromium: rich spans keep the diff colors, mono and segment warning in both themes");
}

export async function verifyStyles({ evaluate, requests }) {
  const result = await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const host = document.createElement('main');
    const outside = document.createElement('div');
    outside.className = 'probe';
    document.body.replaceChildren(outside, host);
    const sent = [];
    const tsp = mountTsp(host, { dark: false, send: msg => sent.push(msg.body) });
    const out = (verb, body) => tsp.accept({ dir: 'out', verb, body });
    const attach = id => {
      out('o', { id });
      out('f', { sf: id, s: 1, ops: [['add', 'main', id, null, { id: 'main', k: 'col', c: [
        { id: 'node', k: 'col', p: { class: 'probe', actions: { click: 'next' } }, c: [
          { id: 'inner', k: 'empty', p: { class: 'inner', title: '<script>window.scriptRan=true</script>' } },
          { id: 'divider', k: 'row', p: { gap: 'md', align: 'end' }, c: [{ id: 'spacer', k: 'spacer', p: { size: 'lg' } }] },
        ] },
      ] }]] });
    };
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    const root = id => host.querySelector('[data-tsp-surface="' + id + '"]').shadowRoot;
    const probe = id => root(id).querySelector('.probe');
    const prop = (id, key) => getComputedStyle(probe(id)).getPropertyValue(key);
    const sheet = (sf, name, css) => out('s', { sf, name, css });
    const missing = '/tsp-test-load';
    const escaped = 'u' + String.fromCharCode(92) + '72 l(' + missing + ')';
    attach('one'); attach('two');
    sheet('one', 'a', '@import "' + missing + '"; @font-face {font-family: Bad; src:url(' + missing + ')} ' +
      '@keyframes pulse{to{opacity:.8}} .probe,:is(.absent,.missing) {animation:pulse 1s; position:fixed; color:rgb(20,30,40);' +
      'background-image:url(' + missing + '); --unsafe:' + escaped + '; --images:image-set("' + missing + '" 1x);' +
      '@media (min-width: 1px) { & > .inner { padding-left: 19px; position: var(--pos); } } }');
    await tick();
    const sanitized = { position: prop('one','position'), image: prop('one','background-image'), custom: prop('one','--unsafe'),
      nested: getComputedStyle(root('one').querySelector('.inner')).position,
      row: getComputedStyle(root('one').querySelector('.cb-row')).gap,
      spacer: root('one').querySelector('.cb-spacer').getBoundingClientRect().height };
    sheet('one', 'b', '.probe{color:rgb(21,31,41)}');
    sheet('one', 'a', '@keyframes pulse{to{opacity:.7}} .probe{animation:pulse 1s; color:red; @media (min-width: 1px) { & > .inner { padding-left: 19px } } }');
    sheet('two', 'a', '@keyframes pulse{to{opacity:.4}} .probe{animation-name:pulse}');
    await tick();
    const styled = { color: prop('one','color'), other: prop('two','color'), outside: getComputedStyle(outside).color,
      animation: [prop('one','animation-name'), prop('two','animation-name')],
      nested: getComputedStyle(root('one').querySelector('.inner')).paddingLeft,
      script: !!window.scriptRan || !!root('one').querySelector('script') };
    let hidden = false;
    Object.defineProperty(document, 'hidden', { configurable:true, get: () => hidden });
    const visible = () => document.dispatchEvent(new Event('visibilitychange'));
    hidden = true; visible();
    sheet('one', 'b', '.probe{color:rgb(22,32,42)}');
    const unseen = prop('one', 'color');
    hidden = false; visible();
    await tick();
    const shown = prop('one','color');
    sheet('one', 'b', null);
    await tick();
    const removed = prop('one','color');
    const first = probe('one');
    first.dispatchEvent(new PointerEvent('pointerdown', { bubbles:true, composed:true }));
    out('x', { id:'one' });
    attach('one');
    await tick();
    probe('one').dispatchEvent(new MouseEvent('click', { bubbles:true, detail:1 }));
    const reopened = { sheets: root('one').adoptedStyleSheets.length, actions: sent.filter(event => event.ev === 'action').length };
    const rejected = sent.filter(event => event.ev === 'error').map(event => event.msg);
    tsp.dispose();
    host.style.height = '480px';
    const screen = mountTsp(host, { reader: true, send() {} });
    screen.accept({ dir: 'out', verb: 'o', body: { id: 'layout', mode: 'screen' } });
    screen.accept({ dir: 'out', verb: 'f', body: { sf: 'layout', s: 1, ops: [
      ['add', 'main', 'layout', null, { id: 'main', k: 'col', p: { gap: 'none', hidden: true, class: 'ignored' }, c: [
        { id: 'split', k: 'split', p: { dir: 'col', grow: 1 }, c: [
          { id: 'card', k: 'card', p: { icon: 'check' } },
          { id: 'section', k: 'section', p: { head: 'Details' }, c: [{ id: 'line', k: 'rule', p: { label: 'Ready' } }] },
        ] },
      ] }],
      ['add', 'dock', 'layout', null, { id: 'dock', k: 'col', c: [
        { id: 'footer', k: 'spacer', p: { size: 'lg' } }, { id: 'extra', k: 'spacer', p: { size: 'lg' } },
      ] }],
    ] } });
    await tick();
    const layout = root('layout');
    const height = selector => layout.querySelector(selector).getBoundingClientRect().height;
    const css = selector => getComputedStyle(layout.querySelector(selector));
    const dimensions = { view: height('.cb-main-viewport'), split: height('.cb-split'), dock: height('.cb-dock'),
      gaps: ['main', 'dock', 'layer'].map(id => css('.cb-' + id).rowGap),
      cardPadding: css('.cb-card.nohead .cb-card-body').padding, cardGap: css('.cb-card-body').gap,
      sectionGap: css('.cb-section-body').gap, splitPadding: css('.cb-split-body').padding };
    screen.accept({ dir: 'out', verb: 'f', body: { sf: 'layout', s: 2, ops: Array.from({ length: 30 }, (_, i) => {
      const id = 'line-' + i;
      return ['add', id, 'main', null, { id, k: 'spacer', p: { size: 'lg' } }];
    }) } });
    const widths = [];
    for (const width of [360, 900]) {
      host.style.width = width + 'px';
      await tick();
      const view = layout.querySelector('.cb-main-viewport');
      view.scrollTop = 0;
      const rect = selector => layout.querySelector(selector).getBoundingClientRect();
      const surface = rect('.cb-surface'), dock = rect('.cb-dock'), layer = rect('.cb-layer');
      const first = rect('.cb-main > :first-child'), scroller = rect('.cb-main-viewport');
      widths.push({
        inset: [first.left - surface.left, surface.right - scroller.right, first.top - scroller.top],
        dock: [dock.left - surface.left, surface.bottom - dock.bottom, dock.top - scroller.bottom],
        layer: [layer.left - surface.left, layer.top - surface.top, surface.bottom - layer.bottom],
        scrolls: view.scrollHeight > view.clientHeight && view.scrollWidth === view.clientWidth,
      });
    }
    screen.dispose();
    host.style.height = '';
    host.style.width = '';
    delete document.hidden;
    return { styled, unseen, shown, removed, reopened, rejected, sanitized, dimensions, widths };
  })()`);
  assert.equal(result.styled.color, "rgb(21, 31, 41)");
  assert.notEqual(result.styled.color, result.styled.other);
  assert.notEqual(result.styled.color, result.styled.outside);
  assert.equal(result.styled.nested, "19px");
  assert.equal(result.styled.script, false);
  assert.deepEqual(result.sanitized, { position: "static", image: "none", custom: "", nested: "static", row: "10px", spacer: 20 });
  assert.deepEqual(result.dimensions, { view: 416, split: 404, dock: 44, gaps: ["16px", "4px", "normal"],
    cardPadding: "10px 12px", cardGap: "8px", sectionGap: "8px", splitPadding: "10px 12px" });
  for (const width of result.widths) {
    assert.deepEqual(width, { inset: [10, 10, 6], dock: [10, 10, 0], layer: [10, 10, 10], scrolls: true });
  }
  assert.equal(new Set(result.styled.animation).size, 2);
  assert.ok(result.styled.animation.every(name => name.startsWith("cb")));
  assert.equal(result.unseen, result.styled.color);
  assert.equal(result.shown, "rgb(22, 32, 42)");
  assert.equal(result.removed, "rgb(255, 0, 0)");
  assert.deepEqual(result.reopened, { sheets: 0, actions: 0 });
  assert.equal(result.rejected.length, 1);
  for (const reason of ["@import", "@font-face", "position", "background-image", "--unsafe", "--images"]) assert.ok(result.rejected[0].includes(reason), reason);
  assert.deepEqual(requests.filter(url => url.includes("tsp-test-load")), []);
  console.log("Chromium: scope, nested styles, animation names, CSS rejection, visibility, deletion and close/reopen passed");
  console.log("Chromium: screen split, dock, padding and gaps passed", result.dimensions);
}

export async function capturePalette(ctx) {
  assert.ok(ctx.corpus && ctx.shots, "PALETTE_SHOTS needs the SDK corpus and screenshot directory");
  await verifyPalette(ctx);
}
