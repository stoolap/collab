import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";

const white = [255, 255, 255, 255];
const blue = [0, 115, 163, 255];
const luminance = rgb => rgb.slice(0, 3).reduce((sum, value, i) => {
  const v = value / 255;
  return sum + (v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4) * [.2126, .7152, .0722][i];
}, 0);
const ratio = (a, b) => (Math.max(luminance(a), luminance(b)) + .05) / (Math.min(luminance(a), luminance(b)) + .05);

const node = (id, k, p, c) => ({ id, k, p, ...(c && { c }) });
const query = id => `[data-id="${id}"]`;
const frame = records => records.find(record => record.verb === "f").body.ops;

export async function verifyAccentFills({ evaluate, send, capture, shots }, { clickKind, harness }) {
  const button = (id, p) => node(id, "button", { text: id, variant: "primary", ...p });
  const buttons = readKind("button");
  buttons.find(record => record.verb === "o").body.mode = "inline";
  frame(buttons)[0][4].c = [node("group", "buttons", {}, [
    button("Approve", { icon: "check", keys: ["enter", "a"] }), button("Working", { busy: true }), button("Disabled", { disabled: true }),
  ]), node("composer", "row", {}, [
    button("Send", { role: "collab.view.composer.send", actions: { click: "send" } }),
    button("Stop", { role: "collab.view.composer.stop", actions: { click: "stop" } }),
  ])];
  const forms = readKind("el");
  frame(forms)[0][4].c.splice(2, Infinity, node("form-button", "el", { tag: "button", class: "primary", text: "Save" }));
  const permissions = readKind("tool");
  permissions.find(record => record.verb === "o").body.mode = "inline";
  const tools = frame(permissions)[0][4];
  const allow = tools.c.find(item => item.id === "main.card");
  allow.p.target = allow.p.command = "printf 'report\\n'";
  const plan = node("plan", "tool", { title: "Plan approval", status: "ask", ask: { allow: "Approve", deny: "Send back", always: false } });
  tools.c = [node("plan-note", "text", { text: "The plan is ready for review." }), plan];
  frame(permissions).push(["add", "dock", "s1", null, node("dock", "col", {}, [allow])]);
  const picker = readKind("picker");
  frame(picker)[1][4].c[0].p.level = { label: "Effort", value: "high", steps: [{ id: "low", label: "Low" }, { id: "high", label: "High" }] };
  const questions = readKind("questions");
  frame(questions)[0][4].c[0].p.answers.db = "stoolap";
  frame(questions)[0][4].c[2].p.answers.size = "sm";
  const sample = (selector, iframe = false) => evaluate(`(() => {
    const root = ${iframe ? "document.querySelector('iframe').contentDocument" : "document.querySelector('.tsp-surface').shadowRoot"};
    const el = root.querySelector(${JSON.stringify(selector)});
    if (!el) throw new Error(${JSON.stringify(`Missing accent sample: ${selector}`)});
    if (!el.checkVisibility({ visibilityProperty: true })) throw new Error(${JSON.stringify(`Hidden accent sample: ${selector}`)});
    const ctx = new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true });
    const rgba = color => {
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      return Array.from(ctx.getImageData(0, 0, 1, 1).data);
    };
    const style = getComputedStyle(el);
    const mark = el.matches('[aria-checked]') ? getComputedStyle(el, '::after') : null;
    const swatch = el.ownerDocument.createElement('span');
    el.parentElement.append(swatch);
    const theme = name => { swatch.style.color = 'var(--theme-' + name + ')'; return rgba(getComputedStyle(swatch).color); };
    const page = theme('page'), panel = theme('panel');
    swatch.remove();
    const svg = el.querySelector('.cb-btn-ic .ico, .cb-orbit i');
    return { ink: rgba(mark ? (el.matches('[role=radio]') ? mark.backgroundColor : mark.borderRightColor) : style.color),
      fill: rgba(style.backgroundColor), page, panel, opacity: Number(style.opacity),
      keys: [...el.querySelectorAll('.kbd')].map(key => [rgba(getComputedStyle(key).color), rgba(getComputedStyle(key).backgroundColor)]),
      icon: svg ? rgba(getComputedStyle(svg).color) : null,
      disabled: el.getAttribute('aria-disabled'), busy: el.getAttribute('aria-busy'),
      focus: el.matches(':focus-visible'), ring: [style.outlineStyle, style.outlineColor], state: [el.matches(':hover'), el.matches(':active')] };
  })()`);
  const results = [];
  const away = () => send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 0, y: 0 });
  const draw = async (name, records, dark, selectors) => {
    await away();
    await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true })`);
    if (shots) await capture(`accent-${name}-${dark ? "dark" : "light"}`);
    for (const selector of selectors) results.push([`${name} ${selector} (${dark ? "dark" : "light"})`, await sample(selector)]);
  };
  const states = [];
  const approve = query("Approve");
  if (shots) await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 2, mobile: false });
  for (const dark of [false, true]) {
    await draw("buttons", buttons, dark, [approve, query("Working"), query("Disabled"), query("Send")]);
    const stop = await sample(query("Stop"));
    assert.deepEqual(stop.fill, dark ? [202, 209, 217, 255] : [31, 35, 40, 255], "Stop keeps its neutral fill");
    await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-surface').style.setProperty('--cb-c-accent', 'tomato')`);
    results.push(["primary with a custom accent", await sample(approve)]);
    await harness("key", "Tab");
    await evaluate("window.focusOn('Approve')");
    assert.ok((await sample(approve)).focus, "keyboard focus stays visible");
    const point = await evaluate(`window.centerOf(${JSON.stringify(approve)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
    states.push(["hover", await sample(approve), [true, false]]);
    await send("Input.dispatchMouseEvent", { type: "mousePressed", ...point, button: "left", buttons: 1, clickCount: 1 });
    states.push(["pressed", await sample(approve), [true, true]]);
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...point, button: "left", buttons: 0, clickCount: 1 });
    const count = await evaluate("window.kindEvents.length");
    await clickKind("Working");
    await clickKind("Disabled");
    assert.equal(await evaluate("window.kindEvents.length"), count, "busy and disabled controls do not send actions");
    await draw("permission-and-plan", permissions, dark, ["main.card", "plan"].map(id => `${query(id)} [data-variant=primary]`));
    await draw("picker", picker, dark, [".cb-picker-btn.primary", ".cb-picker-lv-step.on"]);
    await draw("questions", questions, dark, [`${query("main.list")} .q-foot [data-variant=primary]`]);
    await draw("form", forms, dark, ["button.cb-el.primary", "[role=checkbox][aria-checked=true]", "[role=radio][aria-checked=true]"]);
    await draw("tape-live", readKind("tape"), dark, [".cb-tape-tick.now"]);
    await clickKind(".cb-tape-span");
    if (shots) await capture(`accent-tape-open-${dark ? "dark" : "light"}`);
    const open = ".cb-tape-open";
    const tapeRest = await sample(open);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...await evaluate(`window.centerOf(${JSON.stringify(open)})`) });
    const tapeHover = await sample(open);
    assert.ok(tapeHover.state[0], "pointer reaches Tape Open");
    await away();
    await harness("key", "Tab");
    await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('${open}').focus()`);
    const tapeFocus = await sample(open);
    results.push(["Tape cursor", await sample(".cb-tape-ph")], ["Tape Open", tapeRest], ["Tape hover", tapeHover, false], ["Tape focus", tapeFocus, false]);
    assert.deepEqual((await sample(".cb-tape-span")).ink, dark ? [13, 17, 23, 255] : white, "Tape categories keep their theme ink");
    await evaluate(`(async () => {
      const html = await (await fetch('/live.html')).text();
      const page = new DOMParser().parseFromString(html, 'text/html');
      page.querySelectorAll('script').forEach(script => script.remove());
      page.documentElement.style.colorScheme = ${JSON.stringify(dark ? "dark" : "light")};
      page.querySelector('#connection').dataset.state = 'other-tab';
      const title = page.querySelector('#connection-title');
      title.textContent = 'This group is open in another tab';
      title.hidden = false;
      page.querySelector('#connection-message').hidden = true;
      page.querySelector('#connection-reload').hidden = page.querySelector('#offer').hidden = false;
      page.querySelector('#offer-text').textContent = 'Show system notifications?';
      const iframe = document.createElement('iframe');
      iframe.style.cssText = 'position:fixed;inset:0;width:100%;height:100%;border:0';
      iframe.srcdoc = '<!doctype html>' + page.documentElement.outerHTML;
      await new Promise(resolve => { iframe.onload = resolve; document.body.append(iframe); });
    })()`);
    try {
      if (shots) await capture(`accent-live-${dark ? "dark" : "light"}`);
      for (const selector of ["#connection-reload", "#offer-on"]) results.push([selector, await sample(selector, true)]);
    } finally {
      await evaluate("document.querySelector('iframe').remove()");
    }
  }
  for (const [name, value, state] of states) {
    assert.deepEqual(value.state, state, name);
    results.push([name, value]);
  }
  for (const [name, value, baseFill = true] of results) {
    assert.deepEqual(value.ink, white, `${name}: white ink`);
    if (baseFill) assert.deepEqual(value.fill, blue, `${name}: shared accent fill`);
    assert.ok(ratio(value.ink, value.fill) >= 4.5, `${name}: label contrast`);
    if (value.icon) assert.ok(ratio(value.icon, value.fill) >= 4.5, `${name}: icon contrast`);
    for (const [ink, backing] of value.keys) assert.ok(ratio(ink, backing[3] ? backing : value.fill) >= 4.5, `${name}: key contrast`);
    for (const background of [value.page, value.panel]) assert.ok(ratio(value.fill, background) >= 3, `${name}: fill contrast`);
    if (name.includes('data-id="Disabled"')) assert.ok(value.opacity < 1 && value.disabled === "true", "disabled treatment stays in place");
    if (name.includes('data-id="Working"')) assert.equal(value.busy, "true");
    if (name === "Tape focus") assert.deepEqual([value.focus, ...value.ring], [true, "solid", value.page[0] === 13 ? "rgb(0, 180, 255)" : "rgb(0, 115, 163)"], "Tape Open keeps an accent focus ring");
  }
  if (shots) await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: filled controls keep white ink and readable contrast in both themes");
}
