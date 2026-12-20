import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

// Draw the same SDK scenes in both themes, then inspect the role layout, not its CSS text.
export async function verifyRoleLayouts({ corpus, send, evaluate, capture }) {
  const scenes = ["activity", "commands", "group", "help", "member-work", "diff", "spend"];
  for (const scene of scenes) {
    const records = readFileSync(join(corpus, `${scene}.jsonl`), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
    for (const width of scene === "help" ? [1440, 820, 390] : [1100, 360]) for (const dark of [false, true]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      const checks = await evaluate(`(async () => {
        await window.drawRecording(${JSON.stringify(records)}, null, ${dark});
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const role = suffix => root.querySelector('[data-role="collab.view.' + suffix + '"]');
        const box = node => node.getBoundingClientRect();
        const visible = node => !!node && box(node).width > 0 && box(node).height > 0;
        const checked = {};
        if (${JSON.stringify(scene)} === 'activity') {
          const row = role('hud.job'), dot = role('hud.job.dot'), name = role('hud.job.name'), time = role('hud.job.time');
          checked.jobDot = visible(dot) && box(dot).right < box(name).left;
          checked.jobTime = box(name).right < box(time).left && box(time).right <= box(row).right + 1;
        } else if (${JSON.stringify(scene)} === 'commands') {
          const popup = role('autocomplete').querySelector('.cb-ov-card');
          checked.completionSize = visible(popup) && box(popup).right <= ${width} && (${width} < 700 || box(popup).width >= 650);
          checked.completionSelection = visible(popup.querySelector('.cb-item.sel'));
        } else if (${JSON.stringify(scene)} === 'group') {
          const chip = role('composer.to'), button = box(chip.querySelector('button'));
          const name = box(role('composer.to.name')), state = box(role('composer.to.doing'));
          checked.address = name.right < state.left && state.right < button.left && button.right < box(chip).right;
        } else if (${JSON.stringify(scene)} === 'help') {
          const panel = role('overlay.hotkeys');
          const flow = role('hotkeys.flow');
          const body = panel.querySelector('.cb-ov-body');
          const head = panel.querySelector('.cb-ov-head');
          const close = head.querySelector('.cb-ov-end button');
          const bottom = new Map();
          const blocks = [...flow.querySelectorAll('[data-role="collab.view.hotkeys.column"] > *')];
          for (const block of blocks) {
            const b = box(block), column = Math.round(b.left);
            bottom.set(column, Math.max(bottom.get(column) ?? -Infinity, b.bottom));
          }
          const ends = [...bottom.values()];
          const line = parseFloat(getComputedStyle(flow.querySelector('[data-role="collab.keys.what"]')).lineHeight) || 18;
          checked.helpColumns = ends.length === (${width} >= 820 ? 2 : 1);
          checked.helpBalance = Math.max(...ends) - Math.min(...ends) <= line * 3;
          checked.helpRows = blocks.every(child => child.getClientRects().length === 1);
          checked.helpGroups = [...flow.querySelectorAll('[data-role="collab.view.hotkeys.group"]')]
            .map(node => node.firstElementChild.textContent.trim()).join('|') === 'Writing|Panels|A member asks|Group|Members|Tasks|Session|Rules';
          checked.helpFits = body.scrollWidth <= body.clientWidth + 1;
          const top = box(head).top;
          body.scrollTop = body.scrollHeight;
          checked.helpScroll = body.scrollTop > 0 && box(head).top === top && visible(close);
          body.scrollTop = 0;
        } else if (${JSON.stringify(scene)} === 'member-work') {
          checked.read = visible(role('tool.read')) || [...root.querySelectorAll('.cb-fold-label')]
            .some(label => visible(label) && label.textContent.includes('Read'));
          checked.recap = visible(role('recap'));
        } else if (${JSON.stringify(scene)} === 'diff') {
          checked.diff = visible(role('review.diff'));
        } else {
          const title = role('usage.section.title'), meta = role('usage.section.meta'), legend = role('usage.legend');
          legend.scrollIntoView({ block: 'end' });
          checked.usage = visible(title) && visible(meta) && visible(legend) && box(legend).right <= ${width};
        }
        return checked;
      })()`);
      assert.ok(Object.values(checks).every(Boolean), `${scene}, ${width}px, dark=${dark}: ${JSON.stringify(checks)}`);
      await capture(`roles-${scene}-${width}-${dark ? "dark" : "light"}`);
    }
    if (scene === "activity") await verifyWarningPanel(records, { send, evaluate, capture });
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: SDK role layouts at 1100 and 360 pixels in both themes");
}

async function verifyWarningPanel(records, { send, evaluate, capture }) {
  const main = records.flatMap(record => record.body?.ops ?? []).find(op => op[0] === "add" && op[1] === "main")[4];
  const warning = main.c.find(node => node.p?.role === "collab.warning" && node.c.some(child => child.p?.key === "retry"));
  warning.id = "layer.member.stream.failure";
  for (const child of warning.c) child.id = `${warning.id}.${child.p.key}`;
  warning.c.find(child => child.p.key === "head").p.spans[0].t =
    "İstek tamamlanamadı. Hizmet yanıt vermedi. Birkaç dakika bekledikten sonra aynı isteği yeniden deneyin.";
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const [size, width] of [["sm", 320], ["md", 400], ["lg", 560]]) for (const dark of [false, true]) {
    const geometry = await evaluate(`(async () => {
      const { mountTsp } = await import('/src/tsp/index.tsx');
      window.recording.dispose();
      const host = document.querySelector('main');
      window.warningActions = [];
      const view = window.recording = mountTsp(host, { reader: true, dark: ${dark}, send: msg => {
        if (msg.verb === 'e' && msg.body.ev === 'action') window.warningActions.push(msg.body.id);
      } });
      const out = (verb, body) => view.accept({ dir: 'out', verb, body });
      out('o', { id: 'warning', mode: 'inline' });
      out('f', { sf: 'warning', s: 1, ops: [['add', 'layer', 'warning', null, { id: 'layer', k: 'col', c: [
        { id: 'layer.member', k: 'overlay', p: { side: 'right', size: ${JSON.stringify(size)}, head: '@cedar' }, c: [
          { id: 'layer.member.stream', k: 'scroll', c: [${JSON.stringify(warning)}] },
        ] },
      ] }]] });
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const root = host.querySelector('.tsp-surface').shadowRoot;
      const scroll = root.querySelector('.cb-scroll-view');
      const buttons = [...scroll.querySelectorAll('button')].map(button => {
        const { x, y, width, height } = button.getBoundingClientRect();
        return { x: x + width / 2, y: y + height / 2 };
      });
      return { buttons, width: root.querySelector('.cb-ov-card').getBoundingClientRect().width,
        overflow: scroll.scrollWidth - scroll.clientWidth };
    })()`);
    assert.equal(geometry.width, width);
    assert.equal(geometry.overflow, 0, `warning row at ${width}px`);
    assert.equal(geometry.buttons.length, 2);
    for (const point of geometry.buttons) {
      await send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", clickCount: 1, ...point });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, ...point });
    }
    assert.deepEqual(await evaluate("window.warningActions"), [`${warning.id}.retry`, `${warning.id}.copy-error`]);
    if (width === 320) await capture(`member-warning-${dark ? "dark" : "light"}`);
  }
}
