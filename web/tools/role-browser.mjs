import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

// Draw the same SDK scenes in both themes, then inspect the role layout, not its CSS text.
export async function verifyRoleLayouts({ corpus, send, evaluate, capture }) {
  await verifyStartCards({ corpus, send, evaluate, capture });
  await verifyStartActionRows({ corpus, send, evaluate });
  await verifyStartFields({ corpus, send, evaluate, capture });
  await verifyDialogTargets({ corpus, send, evaluate, capture });
  const scenes = ["activity", "commands", "group", "help", "help-members", "help-rules", "member-work", "diff", "browser-task-diff", "spend"];
  for (const scene of scenes) {
    const records = readFileSync(join(corpus, `${scene}.jsonl`), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
    const help = scene.startsWith("help");
    for (const width of help ? [1440, 820, 390] : scene === "browser-task-diff" ? [1440, 390] : [1100, 360]) for (const dark of [false, true]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: width === 1440 ? 900 : scene === "browser-task-diff" ? 844 : 700, deviceScaleFactor: 1, mobile: false });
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
        } else if (${help}) {
          const panel = role('overlay.hotkeys');
          const find = part => panel.querySelector('[data-role="collab.help.' + part + '"]');
          const nav = role('help.sections'), content = find('content'), title = find('title');
          const body = find('body').querySelector('.cb-scroll-view');
          const head = panel.querySelector('.cb-ov-head');
          const close = head.querySelector('.cb-ov-end button');
          const chips = [...nav.querySelectorAll('button')];
          const narrow = ${width} === 390;
          const section = ${JSON.stringify(scene === "help-members" ? "Members" : scene === "help-rules" ? "Rules" : "Writing")};
          const selected = chips.filter(button => button.getAttribute('aria-pressed') === 'true');
          const firstRow = find('row'), label = firstRow.firstElementChild, words = find('words');
          checked.helpSelection = title.textContent === section && selected.length === 1 && selected[0].textContent.startsWith(section);
          // The Rust Help test holds the counts. Here each open section must draw as many rows as its button says.
          const counts = chips.map(button => button.textContent.trim().match(/^(.*?) +([1-9][0-9]*)$/));
          checked.helpGroups = counts.map(match => match?.[1]).join('|') === 'Writing|Panels|A member asks|Group|Members|Tasks|Session|Rules';
          checked.helpRows = content.querySelectorAll('[data-role="collab.help.row"]').length === Number(counts.find(match => match?.[1] === section)?.[2]);
          checked.helpDivider = parseFloat(getComputedStyle(firstRow).borderTopWidth) === 1;
          checked.helpLayout = narrow
            ? box(nav).bottom <= box(body).top && chips.every(chip => Math.abs(box(chip).top - box(chips[0]).top) <= 1) && box(label).bottom <= box(words).top
            : box(nav).right <= box(body).left + 1 && box(label).right <= box(words).left;
          checked.helpChipVisible = box(selected[0]).left >= box(nav).left - 1 && box(selected[0]).right <= box(nav).right + 1;
          checked.helpFits = body.scrollWidth <= body.clientWidth + 1 && panel.querySelector('.cb-ov-body').scrollTop === 0;
          if (section === 'Rules' && narrow) {
            const paths = [...content.querySelectorAll('[data-role="collab.help.detail"]')].filter(node => node.textContent.startsWith('demo/'));
            checked.rulePathsWrap = paths.length === 2 && paths.every(node => node.textContent.length > 140 && box(node).height > 15);
          }
          // The window has a fixed height. Only Members has more rows than it holds, so only its body scrolls.
          checked.helpFullHeight = ${width} !== 1440 || (box(panel.querySelector('.cb-ov-card')).height >= 777 &&
            (section === 'Members' || body.scrollHeight <= body.clientHeight + 1));
          const top = box(head).top, navTop = box(nav).top;
          body.scrollTop = body.scrollHeight;
          checked.helpScroll = (section !== 'Members' || !narrow || body.scrollTop > 0) && box(head).top === top && box(nav).top === navTop && visible(close);
          body.scrollTop = 0;
        } else if (${JSON.stringify(scene)} === 'member-work') {
          checked.read = visible(role('tool.read')) || [...root.querySelectorAll('.cb-fold-label')]
            .some(label => visible(label) && label.textContent.includes('Read'));
          checked.recap = visible(role('recap'));
        } else if (${JSON.stringify(scene)} === 'diff') {
          checked.diff = visible(role('review.diff'));
        } else if (${JSON.stringify(scene)} === 'browser-task-diff') {
          const panel = role('review.task');
          const find = selector => panel.querySelector(selector);
          const subject = find('.cb-review-subject-body');
          const capsule = find('.cb-review-state'), close = find('.cb-review-head button');
          const noted = find('[data-diff-row="note"]');
          const added = find('[data-diff-row="line"].add'), code = added.querySelector('.cb-dt');
          const target = find('.cb-review-target');
          const approve = find('[data-id="layer.diff.body.acts.ok"]'), back = find('[data-id="layer.diff.body.acts.back"]');
          checked.reviewSubject = visible(subject);
          checked.reviewHead = capsule.textContent === 'In review · finch' && box(capsule).right <= box(close).left;
          checked.reviewFiles = find('.cb-review-files-head').textContent === 'Files 3' && visible(find('.cb-review-file-dot'));
          if (${width} === 390) {
            const rows = [...panel.querySelectorAll('.cb-review-files [role="option"]')];
            checked.reviewFileNames = rows.length === 3 && rows.every((row, i) => {
              const label = row.querySelector('.cb-item-label');
              const counts = row.querySelector('.cb-item-value');
              return label.textContent === ['preview.ts', 'format.ts', 'preview.test.ts'][i] &&
                visible(label) && label.scrollWidth <= label.clientWidth + 1 &&
                counts.querySelector('.cb-count-add').textContent === '+1' && counts.querySelector('.cb-count-del').textContent === '−1';
            });
          }
          checked.reviewNote = noted.previousElementSibling === added && find('.cb-dl.sel').getAttribute('aria-selected') === 'true' &&
            target.textContent === 'src/preview.ts:4';
          checked.reviewWrap = code.scrollWidth <= code.clientWidth + 1 && box(code).height > box(added.querySelector('.cb-review-hover-pen')).height;
          checked.reviewVerdict = visible(approve) && visible(back) && box(approve).left > box(back).left;
        } else {
          const title = role('usage.section.title'), meta = role('usage.section.meta'), legend = role('usage.legend');
          legend.scrollIntoView({ block: 'end' });
          checked.usage = visible(title) && visible(meta) && visible(legend) && box(legend).right <= ${width};
        }
        return checked;
      })()`);
      await capture(`roles-${scene}-${width}-${dark ? "dark" : "light"}`);
      assert.ok(Object.values(checks).every(Boolean), `${scene}, ${width}px, dark=${dark}: ${JSON.stringify(checks)}`);
      if (scene === "browser-task-diff" && width === 390) {
        await verifyLongReviewPath({ records, dark, evaluate, capture });
      }
      if (scene === "help" && width === 1440 && !dark) {
        const button = await evaluate(`(() => {
          const root = document.querySelector('main .tsp-surface').shadowRoot;
          const members = [...root.querySelectorAll('[data-role="collab.help.section"]')].find(b => b.textContent.startsWith('Members'));
          const { x, y, width, height } = members.getBoundingClientRect();
          return { x: x + width / 2, y: y + height / 2 };
        })()`);
        for (const type of ["mousePressed", "mouseReleased"]) {
          await send("Input.dispatchMouseEvent", { type, button: "left", clickCount: 1, ...button });
        }
        assert.ok(await evaluate(`window.recordingSent.some(m => m.verb === 'e' && m.body.id === 'layer.keys.layout.sections.4' && m.body.act === 'click')`));
        await evaluate(`document.querySelector('main .tsp-surface').shadowRoot.querySelector('.cb-ime').focus()`);
        await send("Input.dispatchKeyEvent", { type: "keyDown", key: "ArrowDown", code: "ArrowDown", windowsVirtualKeyCode: 40 });
        await send("Input.dispatchKeyEvent", { type: "keyUp", key: "ArrowDown", code: "ArrowDown", windowsVirtualKeyCode: 40 });
        assert.ok(await evaluate(`window.recordingSent.some(m => m.verb === 'k' && m.body.data === '\\x1b[B')`), "Help sends Down to the program from the composer");
      }
    }
    if (scene === "activity") await verifyWarningPanel(records, { send, evaluate, capture });
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: SDK role layouts at 1100 and 360 pixels in both themes");
}

async function verifyLongReviewPath({ records, dark, evaluate, capture }) {
  const dir = "src/features/review/recordings";
  const suffix = ".test.ts";
  const name = `preview_${"long_section_".repeat(6)}${suffix}`;
  const path = `${dir}/${name}`;
  const long = JSON.stringify(records).replace('"label":"preview.ts"', `"label":${JSON.stringify(name)}`)
    .replace('"detail":"src"', `"detail":${JSON.stringify(dir)}`);
  const result = await evaluate(`(async () => {
    await window.drawRecording(${long}, null, ${dark});
    const root = document.querySelector('main .tsp-surface').shadowRoot;
    const row = root.querySelector('.cb-review-files [role="option"]');
    const label = row.querySelector('.cb-item-label');
    const text = label.querySelector('bdi').firstChild;
    const range = document.createRange();
    range.setStart(text, text.length - ${suffix.length});
    range.setEnd(text, text.length);
    const edge = range.getBoundingClientRect(), clip = label.getBoundingClientRect();
    const style = getComputedStyle(label);
    return { title: label.title, description: row.getAttribute('aria-description'),
      truncated: label.scrollWidth > label.clientWidth && style.textOverflow === 'ellipsis' && style.direction === 'rtl',
      suffixVisible: edge.left >= clip.left && edge.right <= clip.right + 1,
      counts: [...row.querySelectorAll('.cb-count-add, .cb-count-del')].map(node => node.textContent) };
  })()`);
  await capture(`roles-browser-task-diff-long-path-390-${dark ? "dark" : "light"}`);
  assert.deepEqual(result, { title: path, description: path, truncated: true, suffixVisible: true, counts: ["+1", "−1"] });
}

// A start screen is one card: one left edge, its width, one filled button at most, and its actions in view.
async function verifyStartCards({ corpus, send, evaluate, capture }) {
  const wide = ["trust", "trust-details"];
  for (const scene of ["setup", "setup-api-key", "first-commit", "missing-git", "git-identity", ...wide]) {
    const records = readFileSync(join(corpus, `${scene}.jsonl`), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
    for (const [width, height] of [[1280, 800], [390, 844], [1280, 420]]) for (const dark of [false, true]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      const card = await evaluate(`(async () => {
        await window.drawRecording(${JSON.stringify(records)}, null, ${dark});
        // The page's first scene can still take the new window size.
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const setup = root.querySelector('[data-role="collab.setup"], [data-role="collab.setup.dialog"], [data-role="collab.setup.dialog.wide"]');
        const body = setup.querySelector('[data-role="collab.brand.body"]') ?? setup.lastElementChild;
        const box = setup.getBoundingClientRect(), style = getComputedStyle(setup), surface = getComputedStyle(root.querySelector('.cb-surface'));
        const text = node => { const range = document.createRange(); range.selectNodeContents(node); return range.getBoundingClientRect(); };
        const seen = selector => [...body.querySelectorAll(selector)].find(node => node.checkVisibility());
        const lefts = {};
        for (const [name, node, edge] of [["title", seen('[data-role="collab.setup.title"]'), text], ["line", seen(':scope > .cb-text:not([data-role])'), text],
          ["rows", seen('[data-role="collab.view.dialog.choices"]'), node => node.getBoundingClientRect()], ["field", seen('.cb-input'), node => node.getBoundingClientRect()],
          ["button", seen('.cb-button'), node => node.getBoundingClientRect()]]) {
          if (node) lefts[name] = edge(node).left - box.left;
        }
        const buttons = [...body.querySelectorAll('.cb-button')];
        const inside = rect => rect.left >= box.left && rect.right <= box.right && rect.bottom <= Math.min(box.bottom, innerHeight);
        // Nothing shows below actions that stick: a tall body scrolls behind them.
        const files = body.querySelector(':has(> [data-role="collab.trust.place"])');
        const result = { lefts, scrolls: Boolean(files && files.scrollHeight > files.clientHeight), width: box.width, whole: box.top >= 0 && box.bottom <= innerHeight, outside: buttons.filter(node => !inside(node.getBoundingClientRect()) || !inside(text(node))).map(node => [node.outerHTML, JSON.stringify(text(node))]),
          filled: buttons.filter(node => node.dataset.variant === 'primary').length, opaque: !/, 0\\)|transparent/.test(style.backgroundColor),
          outer: surface.boxShadow !== 'none' || /, 0\\)|transparent/.test(surface.backgroundColor) };
        return result;
      })()`);
      await capture(`start-card-${scene}-${width}x${height}-${dark ? "dark" : "light"}`);
      const said = `${scene} start card, ${width}x${height}, dark=${dark}:${JSON.stringify(card)}`;
      const lefts = Object.values(card.lefts);
      assert.ok(lefts.length > 1 && Math.max(...lefts) - Math.min(...lefts) < 0.5, said);
      assert.equal(card.width, width === 390 ? 366 : wide.includes(scene) ? 640 : 480, said);
      assert.ok(card.scrolls || scene !== "trust-details" || height > 420, said);
      assert.ok(card.whole &&!card.outside.length && card.opaque && !card.outer, said);
      assert.ok(card.filled <= 1, said);
    }
  }
}

// At a line break, secondary actions stay with the exit, not with the main action.
async function verifyStartActionRows({ corpus, send, evaluate }) {
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const [scene, expected] of [
    ["setup", { exitRight: true, secondaryWithExit: true, mainAbove: null, tailLeft: true }],
    ["setup-not-installed", { exitRight: true, secondaryWithExit: true, mainAbove: true, tailLeft: true }],
    ["start-dialog", { exitRight: true, secondaryWithExit: null, mainAbove: false, tailLeft: false }],
  ]) {
    const records = readFileSync(join(corpus, `${scene}.jsonl`), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
    for (const dark of [false, true]) {
      const layout = await evaluate(`(async () => {
        await window.drawRecording(${JSON.stringify(records)}, null, ${dark});
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const actions = root.querySelector('[data-role="collab.setup.actions"]');
        const tail = actions.querySelector('[data-role="collab.setup.actions.tail"]');
        const exit = tail.lastElementChild.getBoundingClientRect();
        const second = tail.childElementCount > 1 ? tail.firstElementChild.getBoundingClientRect() : null;
        const main = actions.querySelector('[data-variant="primary"]')?.getBoundingClientRect();
        const bounds = actions.getBoundingClientRect();
        return { exitRight: exit.right === bounds.right, secondaryWithExit: second && second.top === exit.top,
          mainAbove: main ? main.bottom < exit.top : null, tailLeft: tail.getBoundingClientRect().left === bounds.left };
      })()`);
      assert.deepEqual(layout, expected, `${scene} action row, dark=${dark}`);
    }
  }
}

// A start form's fields: text and caret from the left edge, a whole ring in the scrolling body, one caret.
async function verifyStartFields({ corpus, send, evaluate, capture }) {
  const read = scene => readFileSync(join(corpus, `${scene}.jsonl`), "utf8").trim();
  const change = (text, from, to) => {
    assert.ok(text.includes(from), `the recorded form has ${from}`);
    return text.replace(from, to);
  };
  const empty = read("git-identity");
  const filled = change(empty, '"text":"","cursor":0', '"text":"Ada Lovelace","cursor":12');
  const forms = [["name", empty, 0], ["name-filled", filled, 0], ["email", change(filled, '"focus","main.setup.step.field0.input"', '"focus","main.setup.step.field1.input"'), 1],
    ["api-key", read("setup-api-key"), 0]];
  for (const [state, text, at] of forms) for (const width of [1280, 390]) for (const dark of [false, true]) {
    const records = text.split("\n").map(JSON.parse).filter(record => record.verb !== "x");
    await send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
    const form = await evaluate(`(async () => {
      await window.drawRecording(${JSON.stringify(records)}, null, ${dark});
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      const step = root.querySelector('[data-role="collab.brand.body"], [data-role="collab.setup.dialog"]');
      const body = step.getBoundingClientRect();
      const fields = [...root.querySelectorAll('.cb-input')].map(input => {
        const box = input.getBoundingClientRect(), style = getComputedStyle(input);
        const ring = style.boxShadow === 'none' || style.boxShadow.includes('inset') ? 0 : parseFloat(style.boxShadow.split(' ').at(-1));
        const text = document.createRange();
        text.selectNodeContents(input.querySelector('.cb-ed-text'));
        const caret = input.querySelector('.cb-caret'), drawn = text.getBoundingClientRect();
        return { focused: input.classList.contains('focused'), textStart: drawn.width ? drawn.left - box.left : null,
          caret: !!caret?.checkVisibility(), caretStart: caret ? caret.getBoundingClientRect().left - box.left : 0,
          // content-visibility clips the ring to the field's own box
          whole: (!ring || getComputedStyle(input.closest('.cb-field')).contentVisibility === 'visible') && box.left - ring >= body.left && box.right + ring <= body.right && box.top - ring >= body.top && box.bottom + ring <= body.bottom };
      });
      return { fields };
    })()`);
    await capture(`start-field-${state}-${width}-${dark ? "dark" : "light"}`);
    const said = `${state} field, ${width}px, dark=${dark}: ${JSON.stringify(form)}`;
    assert.equal(form.fields.length, state === "api-key" ? 1 : 2, said);
    for (const [i, field] of form.fields.entries()) {
      assert.deepEqual([field.focused, field.caret], [i === at, i === at], said);
      assert.ok(field.textStart === null || field.textStart >= 0 && field.textStart < 16, said);
    }
    const field = form.fields[at];
    assert.ok(field.whole && field.caretStart >= field.textStart && (state === "name-filled" || field.caretStart < 16), said);
  }
}

async function verifyDialogTargets({ corpus, send, evaluate, capture }) {
  const results = [];
  for (const [scene, buttons, fields] of [["sign-in", 3, 0], ["sign-in-form", 2, 1], ["endpoint-list", 3, 0], ["endpoint-form", 2, 3], ["password", 2, 1], ["close", 2, 0]]) {
    let recording = readFileSync(join(corpus, `${scene}.jsonl`), "utf8");
    if (scene === "password") {
      // Replay the long prompt from the 390×480 askpass scene.
      const long = "The authenticity of host 'trial.example (192.0.2.7)' can't be established.\nED25519 key fingerprint is:\nSHA256:EXAMPLEexampleEXAMPLEexampleEXAMPLEexample0\nThis key is not known by any other names.\nAre you sure you want to continue connecting (yes/no/[fingerprint])?";
      assert.ok(recording.includes("ada@workshop.example's password:"));
      assert.ok(recording.includes("ssh ada@workshop.example uptime"));
      recording = recording.replaceAll("ada@workshop.example's password:", JSON.stringify(long).slice(1, -1))
        .replaceAll("ssh ada@workshop.example uptime", "ssh -o ServerAliveInterval=30 -o ConnectTimeout=10 -J ada@gate.example ada@trial.example 'cd /work/demo && ./report --all --compare last-week --format table'");
    }
    const records = recording.trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
    for (const width of [390, 420, 1000]) for (const dark of [false, true]) {
      const height = scene === "password" && width === 390 ? 480 : 800;
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      const result = await evaluate(`(async () => {
        await window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true);
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const card = root.querySelector('[data-role="collab.setup.dialog.overlay"] [data-role="collab.setup.dialog"]');
        const clip = card.closest('.cb-ov-body').getBoundingClientRect();
        return [...card.querySelectorAll('.cb-button, .cb-input')].map(node => {
          const box = node.getBoundingClientRect();
          const x = box.left + box.width / 2;
          const visible = [box.top + 2, box.bottom - 2].every(y => node.contains(root.elementFromPoint(x, y)));
          return { id: node.dataset.id, field: node.matches('.cb-input'), height: box.height, visible: visible && box.top >= clip.top - 1 && box.bottom <= clip.bottom + 1 };
        });
      })()`);
      if (width === 390) await capture(`dialog-targets-${scene}-${width}x${height}-${dark ? "dark" : "light"}`);
      results.push({ scene, width, dark, buttons, fields, result });
    }
  }
  for (const { scene, width, dark, buttons, fields, result } of results) {
    const said = `${scene}, ${width}px, dark=${dark}: ${JSON.stringify(result)}`;
    assert.equal(result.filter(control => control.field).length, fields, said);
    assert.equal(result.length - fields, buttons, said);
    if (width === 390) {
      assert.ok(result.every(control => control.height >= 36), said);
      if (scene === "password") assert.ok(result.every(control => control.visible), said);
    } else {
      const desktop = control => control.field ? (scene === "password" ? 30 : 26) : 28;
      assert.ok(result.every(control => control.height === desktop(control)), said);
    }
  }
  console.log("Chromium: dialog controls reach 36 px at 390 px and keep their heights at 420 and 1000 px");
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
