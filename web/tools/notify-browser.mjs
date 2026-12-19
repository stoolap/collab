import assert from "node:assert/strict";

export async function verifyNotificationSwitch({ capture, evaluate, send, shots }, { clickKind }) {
  const node = (id, k, p, c) => ({ id, k, p, c });
  const dock = node("dock", "col", {}, [node("extras", "status", {}, [
    node("extras.spend", "seg", { side: "right", text: "Usage", icon: "gauge" }),
    node("extras.keys", "seg", { side: "right", text: "Help", icon: "help", actions: { click: "keys" } }),
  ])]);
  const help = node("help", "overlay", { role: "collab.view.overlay.hotkeys", head: "Help" }, [node("help.groups", "col", {}, [
    node("help.notify", "row", { role: "collab.notify" }),
    node("help.keys", "section", { head: "Editor" }, [node("help.keys.enter", "text", { text: "Enter sends the message." })]),
  ])]);
  const records = [{ dir: "out", verb: "o", body: { id: "s", options: { mode: "inline" } } },
    { dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [
      ["add", "main", "s", null, node("main", "col", {}, [node("main.post", "text", { text: "The report is ready to review." })])],
      ["add", "dock", "s", null, dock], ["add", "layer", "s", null, node("layer", "col", {}, [help])],
    ] } }];
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const bell = ".cb-notify-switch";
  const get = selector => `${root}.querySelector(${JSON.stringify(selector)})`;
  const checked = () => evaluate(`${get(bell)}.getAttribute('aria-checked')`);
  const metrics = (width, height = 900) => send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  const move = () => send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 380, y: 12 });
  const reason = `${bell} .cb-rail-tip-detail`;
  const focus = () => evaluate(`${get(bell)}.focus()`);
  const reload = (dark, permission, enabled, expanded) => evaluate(`(async () => {
    const { SystemNotices } = await import('/src/pages/notify.ts');
    const { legacyNotifyRoles, notifySwitch } = await import('/src/pages/notify-switch.tsx');
    const local = new Map([['collab-web.1 notifications', ${enabled ? "'on'" : "'off'"}]]);
    const notices = new SystemNotices({ Notification: class {
      static permission = ${JSON.stringify(permission)};
      static async requestPermission() { return this.permission = 'denied'; }
    }, local: { getItem: key => local.get(key), setItem: (key, value) => local.set(key, value), removeItem: key => local.delete(key) },
    document, focus() {}, returned() {} });
    localStorage.setItem('fixture notification rail', ${expanded ? "'open'" : "'closed'"});
    await window.drawKind(${JSON.stringify(records)}, ${dark}, 300, { height: 820, reader: true, roles: legacyNotifyRoles, rail: {
      extras: 'extras', name: 'paper-kite', logo: '/assets/favicon.svg', storageKey: 'fixture notification rail',
      notificationSwitch: notifySwitch(notices, () => {}),
    } });
  })()`);

  await metrics(1440);
  for (const dark of [false, true]) for (const expanded of [false, true]) {
    const name = `notifications-${expanded ? "expanded" : "closed"}-${dark ? "dark" : "light"}`;
    await reload(dark, "granted", false, expanded);
    assert.deepEqual(await evaluate(`[...${root}.querySelectorAll('.cb-rail-bottom > *')].map(el => el.querySelector('.cb-rail-label')?.textContent)`),
      ["Usage", "Notifications", "Help"], "Help stays last");
    assert.equal(await evaluate(`${root}.querySelectorAll('${bell}').length`), 1);
    assert.equal(await evaluate(`${get(".cb-ov-body .cb-section")}.dataset.id`), "help.keys");
    assert.equal(await evaluate(`${root}.activeElement?.matches('${bell}') ?? false`), false, "Help does not autofocus the bell");
    assert.equal(await checked(), "false");
    await move();
    if (shots) await capture(`${name}-off`);
    await clickKind(bell);
    assert.equal(await checked(), "true");
    assert.equal(await evaluate(`${get(`${bell} .cb-rail-tip strong`)}.textContent`), "System notifications · On");
    await move();
    if (shots) await capture(`${name}-on`);
    await clickKind(bell);
    assert.equal(await checked(), "false");
    assert.deepEqual(await evaluate("window.kindEvents"), [], "the switch sends no key or action to Collab");
  }
  await reload(false, "default", false, false);
  await clickKind(bell);
  await move();
  assert.equal(await checked(), "false");
  assert.equal(await evaluate(`${get(bell)}.getAttribute('aria-disabled')`), "true");
  assert.equal(await evaluate(`getComputedStyle(${get(`${bell} .cb-rail-tip`)}).display`), "block");
  assert.match(await evaluate(`${get(reason)}.textContent`), /Blocked by the browser/);
  if (shots) await capture("notifications-blocked");
  await clickKind(bell);
  assert.equal(await checked(), "false");

  await metrics(390);
  for (const dark of [false, true]) {
    await reload(dark, "granted", false, false);
    assert.equal(await evaluate(`!!${get(".cb-rail")}`), false);
    assert.equal(await evaluate(`${root}.querySelectorAll('.cb-ov-head ${bell}').length`), 1);
    await focus();
    assert.equal(await checked(), "false");
    if (shots) await capture(`notifications-help-${dark ? "dark" : "light"}-off`);
    await clickKind(bell);
    assert.equal(await checked(), "true");
    if (shots) await capture(`notifications-help-${dark ? "dark" : "light"}-on`);
    assert.deepEqual(await evaluate("window.kindEvents"), []);
  }
  for (const width of [390, 320]) {
    await metrics(width);
    await reload(false, "default", false, false);
    await clickKind(bell);
    await move();
    const fit = await evaluate(`(() => {
      const head = ${get('.cb-ov-head')}, detail = ${get(reason)}, tip = detail.closest('[role="tooltip"]');
      const range = document.createRange();
      range.selectNodeContents(detail);
      const lines = [...range.getClientRects()], box = tip.getBoundingClientRect(), bounds = head.getBoundingClientRect();
      // Tooltips normally pass clicks through. Temporarily enable hit-testing to check for clipping or occlusion.
      tip.style.pointerEvents = 'auto';
      const visible = lines.every(line => {
        const hit = tip.getRootNode().elementFromPoint(line.left + line.width / 2, line.top + line.height / 2);
        return tip.contains(hit) && line.left >= box.left && line.right <= box.right;
      });
      tip.style.removeProperty('pointer-events');
      return lines.length > 1 && visible && box.left >= bounds.left && box.right <= bounds.right;
    })()`);
    assert.equal(fit, true, `blocked reason wraps and paints in narrow Help at ${width} px`);
    if (shots && width === 390) await capture("notifications-help-blocked-390");
  }
  console.log("Chromium: notification bell on and off in both rail widths and narrow Help, blocked reason and no program events");
}
