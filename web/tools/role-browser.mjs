import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

// Draw the same SDK scenes in both themes, then inspect the role layout, not its CSS text.
export async function verifyRoleLayouts({ corpus, send, evaluate, capture }) {
  const scenes = ["activity", "commands", "group", "help", "member-work", "diff", "spend"];
  for (const scene of scenes) {
    const records = readFileSync(join(corpus, `${scene}.jsonl`), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
    for (const width of [1100, 360]) for (const dark of [false, true]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      const checks = await evaluate(`(async () => {
        await window.drawRecording(${JSON.stringify(records)}, null, ${dark});
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const role = suffix => root.querySelector('[data-role="omp.' + suffix + '"]');
        const box = node => node.getBoundingClientRect();
        const visible = node => !!node && box(node).width > 0 && box(node).height > 0;
        const checked = {};
        if (${JSON.stringify(scene)} === 'activity') {
          const row = role('hud.job'), dot = role('hud.job.dot'), name = role('hud.job.name'), time = role('hud.job.time');
          checked.jobDot = visible(dot) && box(dot).right < box(name).left;
          checked.jobTime = box(name).right < box(time).left && box(time).right <= box(row).right + 1;
        } else if (${JSON.stringify(scene)} === 'commands') {
          const popup = role('autocomplete').querySelector('.sf-ov-card');
          checked.completionSize = visible(popup) && box(popup).right <= ${width} && (${width} < 700 || box(popup).width >= 650);
          checked.completionSelection = visible(popup.querySelector('.sf-item.sel'));
        } else if (${JSON.stringify(scene)} === 'group') {
          const chip = role('composer.to'), button = box(chip.querySelector('button'));
          const name = box(role('composer.to.name')), state = box(role('composer.to.doing'));
          checked.address = name.right < state.left && state.right < button.left && button.right < box(chip).right;
        } else if (${JSON.stringify(scene)} === 'help') {
          const sections = root.querySelectorAll('[data-role="omp.hotkeys.group"]');
          const [a, b] = [...sections].map(box);
          checked.helpSections = ${width} > 700 ? a.top === b.top && a.right < b.left : a.bottom < b.top && a.left === b.left;
        } else if (${JSON.stringify(scene)} === 'member-work') {
          checked.read = visible(role('tool.read')) || [...root.querySelectorAll('.sf-fold-label')]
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
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: SDK role layouts at 1100 and 360 pixels in both themes");
}
