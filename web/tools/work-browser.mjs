import assert from "node:assert/strict";
import { join } from "node:path";
import { readJsonl, readKind } from "./kind-browser.mjs";

export async function verifyStreamTips({ evaluate, send, capture, shots }) {
  const records = readKind("agent");
  records.find(r => r.verb === "o").body.mode = "inline";
  const main = records.find(r => r.verb === "f").body.ops[0][4];
  const first = "Connection closed while waiting for a response from the provider. Check the connection before trying again.";
  const error = `${first}\nThe response was not saved.`;
  const retry = { attempt: 1, max: 3, age: 0, delay: 4000 };
  main.c = [
    { id: "without-error", k: "agent", p: { name: "Cedar", status: "failed", retry } },
    { id: "with-error", k: "agent", p: { name: "Cedar", status: "failed", retry: { ...retry, error } } },
  ];
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 700, deviceScaleFactor: 1, mobile: false });
  const move = ({ x, y }) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const point = selector => evaluate(`(async () => {
    const el = ${root}.querySelector(${JSON.stringify(selector)});
    el.scrollIntoView({block:'center',behavior:'instant'});
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    const box = el.getBoundingClientRect();
    return {x: Math.floor(box.x + box.width / 2), y: Math.floor(box.y + box.height / 2)};
  })()`);
  for (const dark of [false, true]) {
    await move({ x: 1, y: 1 });
    await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true, height: 700 })`);
    const info = await evaluate(`(() => {
      const root = ${root};
      const excerpt = root.querySelector('.cb-retry-error');
      return { first: excerpt.textContent, overflow: excerpt.scrollWidth > excerpt.clientWidth,
        ellipsis: getComputedStyle(excerpt).textOverflow, heights: Array.from(root.querySelectorAll('.cb-agent-now'), row => row.offsetHeight) };
    })()`);
    assert.equal(info.first, first);
    assert.ok(info.overflow);
    assert.equal(info.ellipsis, "ellipsis");
    assert.equal(info.heights.length, 2);
    assert.equal(info.heights[0], info.heights[1]);
    const target = await point(".cb-retry-error");
    await move(target);
    assert.equal(await evaluate(`${root}.querySelector('.cb-tip:popover-open')?.textContent`), error);
    if (shots) await capture(`retry-error-390-${dark ? "dark" : "light"}`);
    await move({ x: 1, y: 1 });
    assert.equal(await evaluate(`!!${root}.querySelector('.cb-tip:popover-open')`), false);
    const focused = () => evaluate(`${root}.activeElement?.matches('.cb-retry-error')`);
    for (let i = 0; i < 3 && !await focused(); i++) {
      for (const type of ["rawKeyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 });
    }
    assert.ok(await focused(), "the retry excerpt is reachable by Tab");
    assert.equal(await evaluate(`${root}.querySelector('.cb-tip:popover-open')?.textContent`), error);
  }
  await move({ x: 1, y: 1 });
  main.c = Array.from({ length: 20 }, (_, i) => ({ id: `row-${i}`, k: "col", c: [
    { id: `sweep-${i}`, k: "tool", p: { title: `Read row ${i}`, intent: `Read intent ${i}`, status: "done" } },
  ] }));
  await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 1300, deviceScaleFactor: 1, mobile: false });
  await evaluate(`window.drawKind(${JSON.stringify(records)}, true, 0, { reader: true, height: 1300 })`);
  await evaluate(`(() => {
    const tip = ${root}.querySelector('.cb-tip');
    tip.dataset.opens = '0';
    tip.addEventListener('beforetoggle', event => { if (event.newState === 'open') tip.dataset.opens++; });
  })()`);
  for (let i = 0; i < 20; i++) {
    const row = `[data-id="sweep-${i}"]`;
    assert.equal(await evaluate(`${root}.querySelector(${JSON.stringify(row)}).title`), `Read intent ${i}`);
    const label = `${row} .cb-tool-title`;
    const target = await point(label);
    const hit = await evaluate(`(() => {
      const root = ${root};
      const hit = root.elementFromPoint(${target.x}, ${target.y});
      return { found: root.querySelector(${JSON.stringify(label)}).contains(hit), tag: hit?.tagName, cls: hit?.className };
    })()`);
    assert.ok(hit.found, `pointer reaches label ${i} at ${JSON.stringify(target)}, got ${JSON.stringify(hit)}`);
    await move(target);
  }
  assert.equal(await evaluate(`${root}.querySelector('.cb-tip').dataset.opens`), "0");
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: retry excerpt keeps row height; the full error opens on the excerpt; no tip opens over 20 tool row labels");
}

export async function verifyApprovalLooks({ evaluate, send }) {
  const records = readKind("tool");
  records.find(r => r.verb === "o").body.mode = "inline";
  const main = records.find(r => r.verb === "f").body.ops[0][4];
  const stripTool = main.c.find(node => node.id === "main.strip");
  const scopesTool = main.c.find(node => node.id === "main.scopes");
  stripTool.p.ask.text = "Allow this push to the shared release branch and update its tracking reference?";
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const draw = (tool, dark) => {
    main.c = [tool];
    return evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true, height: 700 })`);
  };
  const dimensions = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const width of [360, 1100]) {
    await dimensions(width);
    for (const dark of [false, true]) {
      const scene = `${width}px, ${dark ? "dark" : "light"}`;
      await draw(scopesTool, dark);
      const scope = await evaluate(`(() => {
        const root = ${root};
        const style = el => getComputedStyle(el);
        const selected = root.querySelector('.cb-tool-scope[aria-checked="true"]');
        const other = root.querySelector('.cb-tool-scope[aria-checked="false"]');
        const radio = selected.querySelector('.radio');
        const probe = document.createElement('i');
        selected.append(probe);
        probe.style.color = 'var(--cb-c-accent)';
        const accent = style(probe).color;
        probe.style.color = 'var(--theme-muted)';
        const muted = style(probe).color;
        probe.remove();
        return { row: selected.getBoundingClientRect().height, border: style(selected).borderTopWidth,
          clear: style(selected).backgroundColor === 'rgba(0, 0, 0, 0)', muted: style(other).color === muted,
          radio: radio.getBoundingClientRect().width, ring: style(radio).boxShadow.includes(accent) };
      })()`);
      assert.deepEqual(scope, { row: 30, border: "0px", clear: true, muted: true, radio: 16, ring: true }, `scope at ${scene}`);
      await draw(stripTool, dark);
      const strip = await evaluate(`(() => {
        const strip = ${root}.querySelector('.cb-tool-ask.strip');
        const icon = strip.querySelector('.cb-tool-ask-ic svg');
        const text = strip.querySelector('.cb-tool-ask-text').getBoundingClientRect();
        const foot = strip.querySelector('.cb-tool-ask-foot').getBoundingClientRect();
        return { icon: icon?.getBoundingClientRect().width, ring: getComputedStyle(strip).boxShadow.includes('inset'),
          fits: text.right <= foot.left && strip.scrollWidth === strip.clientWidth };
      })()`);
      assert.deepEqual(strip, { icon: 14, ring: true, fits: true }, `strip at ${scene}`);
    }
  }
  await send("Emulation.setEmulatedMedia", { features: [{ name: "forced-colors", value: "active" }] });
  try {
    await draw(scopesTool, false);
    const marks = await evaluate(`(() => [...${root}.querySelectorAll('.cb-tool-scope .radio')].map(radio => {
      const rim = getComputedStyle(radio), dot = getComputedStyle(radio, '::after');
      return { selected: radio.parentElement.getAttribute('aria-checked') === 'true',
        rim: rim.borderTopStyle === 'solid' && rim.borderTopWidth === '1px' && rim.borderTopColor !== rim.backgroundColor && rim.boxShadow === 'none',
        dot: dot.content !== 'none' && dot.width === '6px' && dot.backgroundColor !== rim.backgroundColor };
    }))()`);
    assert.deepEqual(marks, [{ selected: false, rim: true, dot: false }, { selected: true, rim: true, dot: true }],
      "forced colors distinguish the selected scope without shadows");
  } finally {
    await send("Emulation.setEmulatedMedia", { features: [] });
  }
  await dimensions(1000);
  console.log("Chromium: scope rows and warning strips match their Tern geometry in both themes");
}

export async function verifyReadPaths({ evaluate, send }) {
  const paths = ["shots/advisor/state.md", "src/app/tsp/tests/web_screens/command_replies.rs:20-55",
    "web/src/tsp/kinds/recordings/this-is-a-long-grouped-read-filename-with-lines-and-columns.ts:214-315"];
  const files = paths.map((path, i) => ({ id: `file${i}`, k: "row", p: { role: "collab.view.tool.file", gap: "sm" }, c: [
    { id: `file${i}.icon`, k: "icon", p: { name: "file", tone: "muted" } },
    { id: `file${i}.path`, k: "text", p: { text: path, lines: 1, truncate: "middle", shrink: 1 } },
  ] }));
  const read = { id: "read-paths", k: "tool", p: { role: "collab.view.tool.read", name: "read", title: "Read (3)", status: "running",
    frame: "inline", collapsible: true, collapsed: true, preview: "children" }, c: [{ id: "files", k: "col", c: files }] };
  const view = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  await view(390);
  const trace = await evaluate(`(async () => {
    const frames = [{dir:'out',verb:'o',body:{id:'read-surface',mode:'inline'}},
      {dir:'out',verb:'f',body:{sf:'read-surface',s:1,ops:[['add','main','read-surface',null,{id:'main',k:'col',c:[${JSON.stringify(read)}]}]]}}];
    window.sampleRead = () => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      return [...root.querySelectorAll('[data-id^="file"][data-id$=".path"]')].map(el => el.textContent);
    };
    const samples = [];
    let running = true;
    const sample = () => {
      if (!running) return;
      if (document.querySelector('.tsp-surface')) {
        const values = window.sampleRead();
        if ((samples.length || values.length && values.every(Boolean)) && JSON.stringify(samples.at(-1)) !== JSON.stringify(values)) samples.push(values);
      }
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
    await window.drawKind(frames, false, 0, {reader:true,height:700});
    for (let i = 0; i < 12; i++) await new Promise(requestAnimationFrame);
    const roots = document.querySelector('.tsp-surface').shadowRoot;
    const file = roots.querySelector('[data-id="file0.path"]');
    if (file.title !== ${JSON.stringify(paths[0])} || file.dataset.tip) throw Error('A full path keeps its native tooltip');
    const redraw = new MutationObserver(() => {
      const values = window.sampleRead();
      if (JSON.stringify(samples.at(-1)) !== JSON.stringify(values)) samples.push(values);
    });
    redraw.observe(roots.querySelector('[data-id="file0.path"]'), {subtree:true,childList:true,characterData:true});
    window.kind.accept({dir:'out',verb:'f',body:{sf:'read-surface',s:2,ops:[['set','file0.path',{title:'Same read path'}]]}});
    for (let i = 0; i < 6; i++) await new Promise(requestAnimationFrame);
    redraw.disconnect();
    if (file.title || file.dataset.tip !== 'Same read path') throw Error('The new description must use only the custom tooltip');
    running = false;
    return samples;
  })()`);
  assert.equal(trace.length, 1, `a fitted path changes only if its room changes: ${JSON.stringify(trace)}`);
  assert.equal(trace[0][0], paths[0], "a proportional path that fits is not cut");
  assert.match(trace[0][1], /^…\/.*command_replies\.rs:20-55$/, "drop leading path parts before cutting the filename");
  assert.match(trace[0][2], /^…\/.*….*\.ts:214-315$/);
  const painted = await evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    return [...root.querySelectorAll('[data-id^="file"][data-id$=".path"]')].map(el => {
      const shown = el.firstElementChild;
      const range = document.createRange();
      range.selectNodeContents(shown);
      return { noExtraEllipsis: getComputedStyle(el).textOverflow === 'clip',
        fits: range.getBoundingClientRect().width <= shown.getBoundingClientRect().width + 0.1 };
    });
  })()`);
  assert.ok(painted.every(row => row.noExtraEllipsis && row.fits), JSON.stringify(painted));
  await view(1440);
  const restored = await evaluate(`(async () => {
    for (let i = 0; i < 6; i++) await new Promise(requestAnimationFrame);
    return window.sampleRead();
  })()`);
  assert.deepEqual(restored, paths, "widening the same read row restores the full paths");
}

export async function verifyWorkRows({ evaluate, send, shots, capture }) {
  await verifyReadPaths({ evaluate, send });
  const dimensions = (width, height = 700) => send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  const member = (text, palette) => ({ text, seed: text, variant: "pixel", palette });
  const cedar = member("cedar", 4), pebble = member("pebble", 3), long = member("member-with-a-32-character-name!", 2);
  const tool = (id, p = {}, c = []) => ({ id, k: "tool", p: { name: "read", title: "Read", status: "done", actor: cedar, ...p }, c });
  const text = (id, text) => ({ id, k: "text", p: { text } });
  const read = tool("read", { target: "demo/queue.ts", targetKind: "path", meta: ["26 lines"] });
  const edit = tool("edit", { name: "edit", title: "Edit", target: "demo/report.ts", targetKind: "path", meta: ["+1"], access: "write" });
  const command = tool("command", { name: "bash", title: "Bash", status: "running", age: 900, actor: pebble,
    collapsible: true, collapsed: true, target: "cargo check --all-targets", targetKind: "command", access: "execute" }, [text("output", "Checking the report")]);
  const out = (verb, body) => ({ dir: "out", verb, body });
  const frame = (s, ops) => out("f", { sf: "work", s, ops });
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const draw = (c, dark = false, height = 700, extra = []) => evaluate(`window.drawKind(${JSON.stringify([out("o", { id: "work", mode: "inline" }),
    frame(1, [["add", "main", "work", null, { id: "main", k: "col", c }], ...extra])])}, ${dark}, 0, { reader: true, height: ${height} })`);
  const query = (selector, property) => evaluate(`${root}.querySelector(${JSON.stringify(selector)})?.${property}`);
  const apply = value => evaluate(`(async () => { window.kind.accept(${JSON.stringify(value)}); await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
  const boundary = text("boundary", "The report is ready for review.");
  const reply = { id: "pitch-reply", k: "message", p: { author: "@cedar", side: "start", chatPart: "reply" }, c: [text("pitch-text", "The report is ready for review.")] };
  const pitchTools = Array.from({ length: 18 }, (_, i) => tool(`pitch-${i}`, { target: "report.ts", actor: i < 14 ? cedar : pebble }));
  const pitchFailures = [];
  for (const [width, height, dark] of [[1440, 900, false], [1440, 900, true], [390, 844, false]]) {
    await dimensions(width, height);
    const active = { ...pitchTools.at(-1), p: { ...pitchTools.at(-1).p, status: "running" } };
    await draw([...pitchTools.slice(0, -1), active], dark, height);
    const geometry = () => evaluate(`(() => {
      const root = ${root}, run = root.querySelector('.cb-work-run');
      const visible = selector => [...run.querySelectorAll(selector)].filter(el => el.checkVisibility());
      const box = el => el.getBoundingClientRect(), y = el => box(el).y + box(el).height / 2;
      const label = run.querySelector('.cb-work-head-line strong');
      const ring = run.querySelector('.cb-work-head-line .cb-work-ring');
      const older = visible('.cb-work-toggle > .cb-fold-older');
      const steps = visible('.cb-step-head[data-trail] .cb-tool-title');
      const rows = [label, ...older, ...steps];
      const next = root.querySelector('[data-id="pitch-text"]');
      const heads = steps.map(step => step.closest('.cb-step-head'));
      const face = head => head.querySelector('.cb-step-face');
      const pseudoY = el => {
        const style = getComputedStyle(el, '::before');
        return box(el).top + parseFloat(style.insetBlockStart) + parseFloat(style.blockSize) / 2;
      };
      const nodes = [y(ring), ...older.map(pseudoY), ...heads.map(head => face(head) ? y(face(head)) : pseudoY(head))];
      const faces = [...older.map(() => false), ...heads.map(head => Boolean(face(head)))];
      return { title: label.textContent, steps: steps.length, faces, pitch: rows.slice(1).map((row, i) => y(row) - y(rows[i])),
        nodePitch: nodes.slice(1).map((center, i) => center - nodes[i]),
        next: next ? y(next) - y(rows.at(-1)) : null, x: [box(label).x, box(steps[0]).x],
        clip: { x: Math.floor(box(run).x), y: Math.floor(box(run).y) - 6,
          width: Math.min(430, Math.floor(box(run).width)), height: Math.ceil((next ? box(next).bottom : box(run).bottom) - box(run).y) + 14, scale: 1 } };
    })()`);
    const click = () => evaluate(`(async () => {
      ${root}.querySelector('.cb-work-toggle').click();
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    })()`);
    const take = async scene => {
      const info = await geometry();
      const name = `work-pitch-${width}-${dark ? "dark" : "light"}-${scene}`;
      if (shots) {
        await capture(name, info.clip);
        if (scene.startsWith("worked-folded") || scene === "one-step-worked") await capture(`${name}-rail`, { ...info.clip, width: 25, scale: 4 });
      }
      const { clip: _, ...measurements } = info;
      console.log(`Chromium: ${name} ${JSON.stringify(measurements)}`);
      if (!info.pitch.every((px, i) => Math.abs(px - (info.faces[i] ? 35 : 28)) <= 0.5) ||
        (info.next !== null && info.next < 27.5)) pitchFailures.push(name);
      return info;
    };
    const working = await take("working");
    assert.equal(working.steps, 5);
    await apply(frame(2, [["set", active.id, { status: "done" }], ["add", reply.id, "main", null, reply]]));
    const closed = await take("worked-folded-and-reply");
    assert.equal(closed.title, "Worked");
    assert.deepEqual(closed.faces, [false, true, true, false, false, false]);
    assert.deepEqual(working.faces, closed.faces);
    assert.deepEqual(working.x, closed.x);
    if (working.steps !== closed.steps || working.pitch.some((px, i) => Math.abs(px - closed.pitch[i]) > 0.5)) pitchFailures.push(`finish changes pitch at ${width}`);
    await click();
    assert.equal((await take("worked-unfolded")).steps, 18);
    await draw([pitchTools[0]], dark, height);
    const one = await take("one-step");
    assert.equal(one.steps, 1);
    assert.deepEqual(one.faces, [true]);
    await apply(frame(2, [["add", reply.id, "main", null, reply]]));
    const oneWorked = await take("one-step-worked");
    assert.equal(oneWorked.title, "Worked");
    assert.deepEqual(oneWorked.pitch, one.pitch);
    assert.deepEqual(oneWorked.nodePitch, one.nodePitch);
  }
  assert.deepEqual(pitchFailures, [], "run rows have 35 px pitch before a face and 28 px before other rows or following text");

  // The last step of an open tail draws its label outside the fold button.
  const fits = "@robin · added task 1: Keep the header", wide = `${fits} visible while the preview is empty, at every width of the page and of its side panel`;
  const noticeRow = (id, title, p = {}, c = []) => ({ id, k: "tool", p: { name: "notice", chatPart: "notice", title, status: "done", ...p }, c });
  const detail = (id, title, targetKind, target) => tool(id, { name: "bash", title, targetKind, target, actor: undefined });
  const longCommand = `cargo nextest run ${"report-and-preview-checks ".repeat(8)}`;
  const folded = [
    noticeRow("label-alone", fits),
    noticeRow("label-long", wide),
    detail("label-detail", "Checked the saved report", "text", "2 of 2"),
    detail("label-command", "Bash", "command", longCommand),
  ];
  const tails = [
    noticeRow("label-chevron", wide, { collapsible: true, collapsed: true }, [text("label-body", "The header stays.")]),
    detail("label-last-command", "Bash", "command", longCommand),
  ];
  for (const width of [390, 650, 1024, 1440]) for (const tail of tails) {
    const labels = [...folded, tail];
    await dimensions(width, 700);
    await draw(labels, false, 700);
    const rows = await evaluate(`(() => {
      const root = ${root}, box = el => el.getBoundingClientRect();
      return Object.fromEntries(${JSON.stringify(labels.map(row => row.id))}.map(id => {
        const head = root.querySelector('[data-id="' + id + '"] > .cb-tool-head'), title = head.querySelector('.cb-tool-title');
        const style = getComputedStyle(head), gap = parseFloat(style.columnGap);
        const others = [...head.children].filter(el => !el.contains(title) && !el.matches('.cb-tool-sp') && getComputedStyle(el).position !== 'absolute' && box(el).width > 0);
        const room = box(head).width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
        return [id, { label: box(title).width, natural: title.scrollWidth, cut: title.scrollWidth > title.clientWidth,
          room, free: room - box(title).width - others.reduce((sum, el) => sum + box(el).width + gap, 0),
          height: box(head).height, siblings: others.map(el => el.className) }];
      }));
    })()`);
    for (const [id, row] of Object.entries(rows)) {
      assert.ok(row.height <= 28.5, `${width}px ${id}: a step line is one line`);
      const long = ["label-long", "label-chevron"].includes(id);
      assert.ok(long || !row.cut, `${width}px ${id}: a label that fits beside its siblings is whole`);
      assert.ok(!row.cut || row.free <= 8, `${width}px ${id}: a cut label leaves ${row.free} px of its row empty`);
      if (long && width === 390) assert.ok(row.cut, `${id}: a label wider than its row ends in …`);
    }
    if (tail === tails[0]) assert.ok(rows[tail.id].siblings.some(name => name.includes("cb-chev")), "the last row has a chevron");
  }

  const timedCommand = tool("timed-command", { ...command.p, status: "done", took: 3600, actor: cedar,
    target: `cargo nextest run --workspace --exclude ${"preview-and-export-checks ".repeat(6)}` }, command.c);
  const timedRead = tool("timed-read", { ...read.p, took: 6500 });
  const timedEdit = tool("timed-edit", { ...edit.p, took: 9800 });
  const timedError = tool("timed-error", { ...command.p, actor: cedar, status: "error", exit: 2, took: 1200 });
  const nested = tool("timed-nested", { ...read.p, took: 2200 });
  const timedSteps = [timedRead, timedCommand, { ...timedEdit, c: [nested] }, timedError, boundary];
  const failures = [];
  const expect = (pass, note) => { if (!pass) failures.push(note); };
  const point = (x, y) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const head = id => `[data-id="${id}"] > .cb-tool-head`;
  const copy = `${head(timedCommand.id)} > .cb-tool-copy`;
  const clock = `${head(timedCommand.id)} > .cb-tool-time`;
  for (const [width, height, dark] of [[1440, 900, true], [1440, 900, false], [390, 844, true]]) {
    await dimensions(width, height);
    await point(1, 1);
    await draw(timedSteps, dark, height);
    await evaluate(`${root}.querySelector('[data-id="timed-edit"] .cb-work-line').click()`);
    const name = `a2-work-time-${width}-${dark ? "dark" : "light"}`;
    let baseline;
    for (const hover of [false, true]) {
      if (hover) {
        const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(head(timedCommand.id))})`);
        await point(x, y);
      }
      const info = await evaluate(`(() => {
        const root = ${root}, box = el => el.getBoundingClientRect();
        const button = root.querySelector(${JSON.stringify(copy)}), row = button.parentElement;
        const target = row.querySelector('.cb-tool-target');
        const clocks = ${JSON.stringify([timedRead, timedCommand, timedEdit, timedError, nested].map(item => head(item.id)))}.map(selector => {
          const head = root.querySelector(selector), time = head.querySelector('.cb-tool-time');
          return [box(time).right, box(head).right - parseFloat(getComputedStyle(head).paddingRight), box(time).width];
        });
        return { clocks, copyRight: box(button).right, visible: getComputedStyle(button).opacity === '1',
          hovered: row.matches(':hover'), clipped: target.scrollWidth > target.clientWidth && getComputedStyle(target).textOverflow === 'ellipsis' };
      })()`);
      const where = `${name} ${hover ? "hover" : "away"}`;
      const right = info.clocks[0][0];
      expect(info.clocks.every(([x, edge, w]) => w > 0 && Math.abs(x - edge) <= 0.5 && Math.abs(x - right) <= 0.5), `${where}: ${JSON.stringify(info.clocks)}`);
      expect(info.copyRight <= info.clocks[1][0] - info.clocks[1][2], `${where}: copy is not before the time`);
      expect(info.hovered === hover && info.visible === hover && info.clipped, `${where}: ${JSON.stringify(info)}`);
      baseline ??= info.clocks[1][0];
      expect(Math.abs(baseline - info.clocks[1][0]) <= 0.5, `${where}: hovering moved the time`);
      if (shots) await capture(where.replace(" ", "-"));
    }
    await point(1, 1);
    await apply(frame(2, [["set", timedCommand.id, { took: 250 }]]));
    const opacity = selector => evaluate(`getComputedStyle(${root}.querySelector(${JSON.stringify(selector)})).opacity`);
    expect(await opacity(clock) === "0", `${name}: a fast time shows with the pointer away`);
    await evaluate(`${root}.querySelector(${JSON.stringify(copy)}).focus()`);
    expect(await opacity(clock) === "1" && await opacity(copy) === "1", `${name}: focus must show copy and the fast time`);
    expect(Math.abs(await query(clock, "getBoundingClientRect().right") - baseline) <= 0.5, `${name}: the fast time moved off the edge`);
  }
  assert.deepEqual(failures, [], "work step times share the right edge");

  const finished = [timedRead, timedCommand, timedEdit, timedError, read, { ...edit, p: { ...edit.p, actor: pebble } }];
  const live = [...finished.slice(0, -1), tool("live-label", { actor: pebble, status: "running" })];
  const labelFailures = [];
  const luminance = color => color.match(/\d+/g).reduce((sum, value, i) => {
    const s = Number(value) / 255;
    return sum + [.2126, .7152, .0722][i] * (s <= .04045 ? s / 12.92 : ((s + .055) / 1.055) ** 2.4);
  }, .05);
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: shots ? 4 : 1, mobile: false });
  for (const dark of [false, true]) {
    const theme = dark ? "dark" : "light";
    await draw([...finished, boundary], dark);
    for (const state of ["closed", "open", "live"]) {
      if (state === "open") await evaluate(`(async () => {
        ${root}.querySelector('.cb-work-toggle').click();
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      })()`);
      if (state === "live") await draw(live, dark);
      const info = await evaluate(`(() => {
        const root = ${root}, surface = getComputedStyle(root.querySelector('.cb-surface'));
        const head = root.querySelector('.cb-work-head'), label = head.querySelector('strong');
        const member = [...root.querySelectorAll('.cb-step-name')].find(name => name.checkVisibility());
        const style = getComputedStyle(label), actor = getComputedStyle(member), box = head.getBoundingClientRect();
        return { title: label.textContent, expanded: head.querySelector('.cb-work-toggle').getAttribute('aria-expanded'),
          ink: style.color, expected: ${state === "live"} ? surface.color : actor.color,
          type: [style.fontSize, style.fontWeight], actorType: [actor.fontSize, actor.fontWeight], page: surface.backgroundColor,
          clip: { x: Math.floor(box.x), y: Math.floor(box.y), width: 290, height: 94, scale: 1 } };
      })()`);
      assert.equal(info.title, state === "live" ? "Working" : "Worked");
      assert.equal(info.expanded, String(state === "open"));
      assert.deepEqual(info.type, info.actorType, "the title and member name share a font size and weight");
      const a = luminance(info.ink), b = luminance(info.page);
      const contrast = Math.max(a, b) / Math.min(a, b);
      if (info.ink !== info.expected || contrast < 4.5) labelFailures.push({ theme, state, actual: info.ink, expected: info.expected, contrast });
      if (state === "closed") console.log(`Chromium: ${theme} Worked label contrast ${contrast.toFixed(2)}:1`);
      if (shots) await capture(`a2-work-label-${theme}-${state}`, info.clip);
    }
  }
  assert.deepEqual(labelFailures, [], "finished titles use member ink; live titles use primary ink");
  const trailTail = async id => {
    assert.equal(await query(`[data-id="${id}"].cb-work-tail`, "dataset.id"), id);
    assert.equal(await evaluate(`getComputedStyle(${root}.querySelector('.cb-work-run')).backgroundSize`), "2px 20px, 2px 7px");
    assert.equal(await evaluate(`getComputedStyle(${root}.querySelector('[data-id="${id}"]')).backgroundRepeat`), "no-repeat");
  };
  for (const width of [390, 1440]) {
    await dimensions(width);
    await draw([read]);
    await trailTail("read");
    assert.equal(await query(".cb-work-head-line > span:last-child", "textContent"), "1 step");
    await draw([edit, read, command]);
    assert.equal(await query(".cb-work-head strong", "textContent"), "Working");
    assert.equal(await query('[data-id="edit"] .cb-step-face', "dataset.avatarPalette"), "4");
    assert.equal(await query('[data-id="read"] .cb-work-line', 'getAttribute("aria-label")'), "cedar · Read · demo/queue.ts");
    assert.equal(await query('[data-id="read"] .cb-step-face', "dataset.avatarPalette"), undefined);
    assert.ok(await query('[data-id="command"] .cb-tool-time', "getBoundingClientRect().height"));
    assert.ok(await query('[data-id="command"] .cb-tool-body', "getBoundingClientRect().height"));
    assert.equal(await query(".cb-work-toggle", "tagName"), undefined);
    await trailTail("command");
    await apply(frame(2, [["set", "command", { status: "error", took: 1800, exit: 101 }]]));
    assert.equal(await query('[data-id="command"] .cb-step-state', "textContent"), "exit 101");
    assert.ok(await query('[data-id="command"] .cb-tool-body', "getBoundingClientRect().height"));
    await apply(frame(3, [["add", boundary.id, "main", null, boundary]]));
    assert.equal(await query(".cb-work-head strong", "textContent"), "Worked");
    assert.equal(await query(".cb-work-head-line > span:last-child", "textContent"), "· 3 steps");
    await trailTail("command");
    assert.equal(await query('[data-id="command"] .cb-tool-body', "getBoundingClientRect().height"), 0);
  }

  const statuses = [tool("old-collab", { name: "collab", title: "Legacy collab row" }), tool("old-bash", { name: "bash" }), edit, read,
    tool("long", { actor: long }), tool("preparing", { status: "pending" }), tool("denied", { status: "error", approved: "denied", took: 0,
      name: "bash", title: "Bash", target: "git push", targetKind: "command" }),
    tool("joint", { title: "cedar and pebble joined", name: "collab", chatPart: "notice", actor: undefined }), tool("unknown-error", { status: "error" }),
    tool("error", { status: "error", exit: 1 }), tool("cancelled", { status: "cancelled" }), tool("allowed", { approved: "once" }),
    tool("wait", { status: "ask" }), command];
  for (const [width, dark] of [[1100, false], [1100, true], [390, true]]) {
    await dimensions(width);
    await draw(statuses, dark);
    assert.equal(await query(".cb-fold-older", "textContent"), "9 earlier steps");
    await trailTail("command");
    assert.equal(await evaluate(`(() => { const older = ${root}.querySelector('.cb-fold-older');
      return getComputedStyle(older, '::before').borderTopColor === getComputedStyle(older).color; })()`), true);
    await evaluate(`${root}.querySelector('.cb-work-toggle').click()`);
    assert.equal(await query('[data-id="denied"] .cb-tool-time', "tagName"), undefined);
    assert.ok(await query('[data-id="denied"] .cb-tool-copy', "getBoundingClientRect().width"));
    const deniedRight = await query('[data-id="denied"] .cb-step-state', "getBoundingClientRect().right");
    const rowRight = await query('[data-id="denied"] .cb-step-head', "getBoundingClientRect().right");
    assert.ok(rowRight - deniedRight <= 2, "the capsule occupies the right edge when the command has no elapsed time");
    const labels = await evaluate(`[...${root}.querySelectorAll('.cb-step-state')].map(node => node.textContent)`);
    assert.deepEqual(labels.slice(0, -1), ["Preparing", "Denied", "Error", "exit 1", "Cancelled", "Allowed once", "Needs your permission"]);
    assert.equal(await query('[data-id="wait"] .cb-tool-ask', "tagName"), undefined);
    assert.ok(await query('[data-id="joint"] .cb-step-notice svg', "tagName"));
    assert.equal(await query('[data-id="joint"] .cb-step-name', "tagName"), undefined);
    assert.equal(await query('[data-id="old-collab"] .cb-tool-title', "textContent"), "Legacy collab row");
    assert.equal(await query('[data-id="old-collab"] .cb-step-notice', "tagName"), undefined, "legacy records and tools named collab do not get notice styling");
    assert.equal(await query('[data-id="unknown-error"] .cb-step-name', "textContent"), "cedar", "a joint notice clears the actor");
    const tip = await query('[data-id="long"] .cb-step-name', "title");
    assert.equal(tip.length, 32);
    assert.equal(await query('[data-id="long"] .cb-work-line', 'getAttribute("aria-label")'), `${tip} · Read`);
    if (width > 390) {
      assert.equal(await query('[data-id="long"] .cb-step-name', "clientWidth"), 72);
      assert.ok(await query('[data-id="long"] .cb-step-name', "scrollWidth") > 72);
      assert.equal(await evaluate(`getComputedStyle(${root}.querySelector('[data-id="long"] .cb-step-name')).textOverflow`), "ellipsis",
        "a 32-character name truncates visually, not in the tooltip or accessible name");
    } else {
      const name = await query('[data-id="long"] .cb-step-name', "getBoundingClientRect().top");
      const action = await query('[data-id="long"] .cb-work-line', "getBoundingClientRect().top");
      assert.ok(action > name, "a long name in a narrow row moves above the action");
    }
    if (shots) await capture(`a2-trail-states-${width}-${dark ? "dark" : "light"}`);
  }
  const runRing = '.cb-work-head-line > .cb-work-ring';
  const stepRing = '.cb-step-state > .cb-work-ring';
  await draw([read, command]);
  const ringInfo = selector => evaluate(`(() => {
    const ring = ${root}.querySelector('${selector}[data-running]');
    const animation = ring.getAnimations()[0];
    const dots = getComputedStyle(ring, '::before');
    return [ring.offsetWidth, ring.offsetHeight, ring.childElementCount,
      dots.width, dots.boxShadow.match(/ 0px 0px(?=,|$)/g)?.length,
      animation.effect.getTiming().duration, getComputedStyle(ring).animationTimingFunction,
      Object.keys(animation.effect.getKeyframes().at(-1)).filter(key => !['offset', 'computedOffset', 'easing', 'composite'].includes(key))];
  })()`);
  for (const [selector, size, dot] of [[runRing, 14, "2px"], [stepRing, 10, "1.5px"]]) {
    assert.deepEqual(await ringInfo(selector), [size, size, 0, dot, 8, 800, "steps(8)", ["transform"]]);
  }
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  try {
    await draw([read, command]);
    for (const selector of [runRing, stepRing]) {
      assert.equal(await query(`${selector}[data-running]`, "getAnimations().length"), 0);
    }
    await draw([read, timedCommand]);
    assert.equal(await query(runRing, "getAnimations().length"), 0);
  } finally { await send("Emulation.setEmulatedMedia", { features: [] }); }

  const card = "layer.member-bar.pebble", elapsed = `${card}.head.time`;
  const layer = { id: "layer", k: "col", c: [{ id: "layer.member-bar", k: "col", c: [
    { id: card, k: "col", p: { role: "collab.view.tray.card", item: "agent", ref: "pebble" }, c: [
      { id: `${card}.head`, k: "row", p: { role: "collab.view.tray.head" }, c: [
        { id: elapsed, k: "elapsed", p: { age: 11000, role: "collab.view.tray.time" } },
      ] },
    ] },
  ] }] };
  const review = { id: "main.reviews", k: "row", p: { role: "collab.reviews" } };
  const activity = { id: "main.stream-activity", k: "row", p: { role: "collab.view.stream.activity" } };
  const label = () => query(".cb-work-head-line > strong", "textContent");
  const compactionClock = () => query('.cb-work-head-line [role="timer"]', "textContent");
  await draw([read, command, review, activity], false, 700, [["add", "layer", "work", null, layer]]);
  assert.equal(await label(), "Working", "an older card without the field keeps its work label");
  await apply(frame(2, [["set", card, { compacting: true }]]));
  assert.equal(await label(), "Compacting", "a card-only frame updates the tail head");
  assert.match(await compactionClock(), /^(?:11|12|13)\.\ds$/);
  assert.equal(await query(`${runRing}[data-running]`, "getAnimations().length"), 1);
  await apply(frame(3, [["set", read.id, { status: "pending" }]]));
  assert.equal(await label(), "Working", "another member has an active step in the same run");
  await apply(frame(4, [["set", read.id, { status: "done" }], ["set", command.id, { status: "done", took: 2700 }]]));
  assert.equal(await label(), "Compacting", "finishing the last step does not finish compaction");
  await apply(frame(5, [["set", elapsed, { age: 21000 }]]));
  assert.match(await compactionClock(), /^(?:21|22|23)\.\ds$/);
  assert.equal(await query(".cb-work-head-line > span:last-child", "textContent"), "· 2 steps");
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  try { assert.equal(await query(`${runRing}[data-running]`, "getAnimations().length"), 0); }
  finally { await send("Emulation.setEmulatedMedia", { features: [] }); }
  await apply(frame(6, [["set", card, { compacting: null }], ["set", command.id, { status: "running" }]]));
  assert.equal(await label(), "Working");
  assert.equal(await compactionClock(), undefined);
  await apply(frame(7, [["set", card, { compacting: true }], ["set", command.id, { status: "done" }], ["add", reply.id, "main", review.id, reply]]));
  assert.equal(await label(), "Worked", "a real reply closes the run even if the member compacts again");
  await draw([read], false, 700, [["add", "layer", "work", null, layer], ["set", card, { status: "done" }]]);
  assert.equal(await label(), "Worked", "no member works at the open end of the chat");
  assert.equal(await query(runRing, "getAnimations().length"), 0, "the ring stands still while every member rests");
  await apply(frame(2, [["set", card, { status: "running" }]]));
  assert.equal(await label(), "Working", "a working member can still add to the run");
  assert.equal(await query(runRing, "getAnimations().length"), 1);

  if (shots) {
    const trail = [tool("hidden"), tool("face"), tool("first-dot"), tool("second-dot"), tool("third-dot"),
      tool("fourth-dot"), tool("failed", { status: "error", exit: 1 }), tool("live", { status: "running" })];
    await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 4, mobile: false });
    for (const dark of [false, true]) {
      await draw(trail, dark);
      const click = selector => evaluate(`(async () => {
        ${root}.querySelector(${JSON.stringify(selector)}).click();
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      })()`);
      await click(".cb-work-toggle");
      for (const id of ["face", "first-dot"]) await click(`[data-id="${id}"] .cb-work-line`);
      await click(".cb-work-toggle");
      const nodes = await evaluate(`(() => {
        const run = ${root}.querySelector('.cb-work-run');
        const runX = run.getBoundingClientRect().left;
        const face = [...run.querySelectorAll('.cb-step-face')].find(face => face.checkVisibility()).getBoundingClientRect();
        const older = run.querySelector('.cb-fold-older');
        const hollow = getComputedStyle(older, '::before');
        const rows = [...run.querySelectorAll('.cb-step-head[data-trail]:not([data-lead])')].filter(row => row.checkVisibility()).map(row => {
          const dot = getComputedStyle(row, '::before');
          const x = row.getBoundingClientRect().left + parseFloat(dot.left) + parseFloat(dot.width) / 2;
          return [row.dataset.state, dot.width, dot.height, parseFloat(dot.top) + parseFloat(dot.height) / 2,
            x - runX, dot.boxShadow.endsWith(' 3px')];
        });
        return { rows, face: [face.width, face.left + face.width / 2 - runX],
          hollow: [hollow.width, hollow.boxSizing, hollow.borderTopWidth, hollow.boxShadow.endsWith(' 3px'),
            older.getBoundingClientRect().left + parseFloat(hollow.left) + parseFloat(hollow.width) / 2 - runX,
            parseFloat(hollow.top) + parseFloat(hollow.height) / 2] };
      })()`);
      const rows = ["idle", "idle", "idle", "idle", "error", "live"].map(state => [state, "8px", "8px", 14, 13, true]);
      assert.deepEqual(nodes, { rows, face: [16, 13], hollow: ["10px", "border-box", "1px", true, 13, 14] },
        "the four neutral, failed, running and hollow nodes share the trail and face axis");
      const clip = await evaluate(`(() => {
        const root = ${root}, run = root.querySelector('.cb-work-run').getBoundingClientRect();
        return { x: Math.floor(run.x), y: Math.floor(run.y), width: 240, height: Math.ceil(run.height) + 2, scale: 1 };
      })()`);
      await capture(`a2-step-nodes-${dark ? "dark" : "light"}`, clip);
    }
  }

  await dimensions(1000);
  const filler = prefix => Array.from({ length: 44 }, (_, i) => text(`${prefix}-${i}`, `Report note ${i}`));
  for (const mode of ["selection", "focus", "open"]) {
    const first = tool("first", { collapsible: true, collapsed: true }, [text("first.body", "Keep this old output in view.")]);
    await draw([...filler("before"), first, ...Array.from({ length: 4 }, (_, i) => tool(`step-${i}`)), boundary, ...filler("after")]);
    await evaluate(`(async () => {
      const root = ${root}, view = root.querySelector('.cb-main-viewport'), row = root.querySelector('[data-id="first"]');
      const button = row.querySelector('.cb-work-line'), body = row.querySelector('.cb-tool-body');
      const mode = ${JSON.stringify(mode)};
      if (mode === 'focus') button.focus({ preventScroll: true }); else button.click();
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      view.scrollTop += row.getBoundingClientRect().top - view.getBoundingClientRect().top - 32;
      view.dispatchEvent(new Event('scroll'));
      if (mode === 'selection') root.getSelection().selectAllChildren(body);
      if (mode === 'selection' && root.getSelection().toString() !== 'Keep this old output in view.') throw new Error('selection is not in the first output');
      if (mode === 'focus' && root.activeElement !== button) throw new Error('the first row is not focused');
      if (mode !== 'focus' && body.hidden) throw new Error('the first output is still closed');
      if (!view.scrollTop) throw new Error('the stream did not scroll');
      window.workWitness = { view, row, button, body, top: row.getBoundingClientRect().top, scroll: view.scrollTop,
        selection: root.getSelection().toString(), focus: root.activeElement, hidden: body.hidden };
    })()`);
    await apply(frame(2, [["add", "sixth", "main", "boundary", tool("sixth")]]));
    assert.deepEqual(await evaluate(`(() => {
      const root = ${root}, { view, row, button, body, top, scroll, selection, focus, hidden } = window.workWitness;
      return { row: root.querySelector('[data-id="first"]') === row && row.getBoundingClientRect().height > 0,
        button: row.querySelector('.cb-work-line') === button, body: row.querySelector('.cb-tool-body') === body && body.hidden === hidden,
        focus: root.activeElement === focus, selection: root.getSelection().toString() === selection,
        scroll: Math.abs(view.scrollTop - scroll) < 1 && Math.abs(row.getBoundingClientRect().top - top) < 1 };
    })()`), { row: true, button: true, body: true, focus: true, selection: true, scroll: true }, mode);
  }
  await dimensions(1000);
  console.log("Chromium: A2 states, actor names, reduced motion and a sixth step preserve selection, focus, open output and scroll");
}

export async function verifyWorkThoughts({ evaluate, send, corpus, shots, capture }, { clickKind, harness }) {
  const records = readJsonl(join(corpus, "browser-work-thoughts.jsonl")).filter(record => record.dir === "out");
  const open = records.find(record => record.verb === "o");
  const [running, report, sheet] = records.filter(record => record.verb === "f");
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const find = selector => `${root}.querySelector(${JSON.stringify(selector)})`;
  const press = selector => evaluate(`${find(selector)}.click()`);
  const steps = '.cb-tool-body button[data-id$=".steps"]';
  const tool = selector => `.cb-main .cb-tool:has(${selector})`;
  const row = selector => `${tool(selector)} .cb-work-line`;
  const note = `${tool(steps)} > .cb-tool-head > .cb-tool-note`;
  const todo = '.cb-tool-body .cb-checklist';
  const settle = `new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`;
  const apply = frame => evaluate(`(async () => { window.kind.accept(${JSON.stringify(frame)}); await ${settle}; })()`);
  const openSteps = async () => {
    await clickKind(steps);
    const event = await evaluate("window.kindEvents.at(-1)");
    assert.equal(event?.ev, "action");
    assert.match(event?.id, /\.steps$/);
    assert.equal(await evaluate(`${find(row(steps))}.getAttribute('aria-expanded')`), "true", "the steps action does not close the tool");
  };
  for (const [width, dark] of [[1440, false], [1440, true], [390, true]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 760, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify([open, running])}, ${dark}, 0, { reader: true, height: 760, liveMemberBar: true })`);
    assert.equal(await evaluate(`${find(tool(steps))}.dataset.state`), "running");
    await evaluate(`${find(row(steps))}.focus()`);
    for (const opened of [true, false, true]) {
      await harness("key", "Enter");
      await evaluate(settle);
      assert.equal(await evaluate(`${find(row(steps))}.getAttribute('aria-expanded')`), String(opened));
      assert.equal(await evaluate(`${root}.activeElement === ${find(row(steps))}`), true);
      assert.equal(await evaluate(`${find(steps)}.checkVisibility()`), opened);
      assert.equal(await evaluate(`${find(note)}.textContent`), "Checking the preview · Read · 2 tool calls");
      assert.ok(await evaluate(`${find(note)}.checkVisibility() && ${find(note)}.clientWidth > 0`), "opening the running tool does not hide its progress");
    }
    if (shots && width === 390) await capture("a2-subagent-progress-390-dark");
    await openSteps();
    await apply(report);
    assert.equal(await evaluate(`${find(tool(steps))}.dataset.state`), "done");
    assert.equal(await evaluate(`${find(note)}.checkVisibility()`), false, "only the duplicate report note is hidden");
    assert.match(await evaluate(`${find(`${tool(steps)} .cb-tool-body .cb-ansi`)}.innerText`), /Preview verified/);
    const thought = '.cb-main .cb-thought-step .cb-section-head';
    const notice = '.cb-main .cb-tool[data-chat-part="notice"]';
    assert.equal(await evaluate(`${find(notice + " .cb-tool-title")}.textContent`), "claimed task 43: Preview the saved report");
    assert.ok(await evaluate(`${find(notice + " .cb-step-notice svg")}.checkVisibility()`));
    await evaluate(`${find(thought)}.focus()`);
    await harness("key", "Enter");
    await evaluate(settle);
    assert.match(await evaluate(`${find(thought)}.innerText`), /Thought.*Checking the export/s);
    assert.equal(await evaluate(`${find(thought)}.getAttribute('aria-expanded')`), "false");
    assert.equal(await evaluate(`${root}.activeElement === ${find(thought)}`), true);
    if (shots && width === 390) await capture("a2-thought-folded-390-dark");
    await press(thought);
    await evaluate(`${find(thought)}.blur()`);
    await press(row(todo));
    await evaluate(settle);
    assert.equal(await evaluate(`${find(todo)}.getAttribute('aria-label')`), "Todos, 1 of 3 done");
    assert.equal(await evaluate(`${find(todo)}.querySelectorAll('.cb-ck-item:not(button)').length`), 3, "TodoWrite rows are read-only");
    assert.equal(await evaluate(`${find(steps)}.textContent`), "1 step");
    assert.ok(await evaluate(`(() => {
      const title = ${find(row(steps))}.querySelector('.cb-tool-title');
      return title.scrollWidth <= title.clientWidth;
    })()`), "the subagent name fits beside its type and duration");
    if (shots) await capture(`a2-thought-notice-report-${width}-${dark ? "dark" : "light"}`);
    await openSteps();
    await apply(sheet);
    assert.match(await evaluate(`${root}.querySelector('.cb-overlay').textContent`), /The child checked the saved report/);
    if (shots && width === 390) {
      await evaluate(`Promise.allSettled(${find(".cb-overlay .cb-ov-card")}.getAnimations().map(a => a.finished))`);
      await capture("a2-subagent-steps-390-dark");
    }
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: thoughts fold in place, notices keep their own node, and the report, steps sheet and read-only checklist stay separate");
}

export async function verifyDeniedOutput({ evaluate, send, corpus, shots, capture }, { clickKind, harness }) {
  const records = readJsonl(join(corpus, "browser-work-actors.jsonl")).filter(record => record.dir === "out" && record.verb !== "x");
  const frame = records.find(record => record.verb === "f");
  const main = frame.body.ops.find(op => op[0] === "add" && op[1] === "main")[4];
  const denied = main.c.find(node => node.p?.approved === "denied");
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const selector = `[data-id=${JSON.stringify(denied.id)}]`;
  const find = child => `${root}.querySelector(${JSON.stringify(`${selector} ${child}`)})`;
  const line = find(".cb-work-line");
  const body = find(".cb-tool-body");
  const raw = find(".cb-ansi");
  const expanded = () => evaluate(`${line}.getAttribute('aria-expanded')`);
  const draw = dark => evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true, height: 760, liveMemberBar: true })`);
  const key = async name => { await harness("key", name); await evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`); };
  await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async text => { window.copiedOutput = text; } } });`);
  try {
    for (const [width, dark] of [[1440, false], [1440, true], [390, true]]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 760, deviceScaleFactor: 1, mobile: false });
      await draw(dark);
      assert.equal(await evaluate(`${find(".cb-step-state")}.textContent`), "Denied");
      assert.equal(await evaluate(`${body}.checkVisibility()`), false, "a closed denied call does not repeat its state");
      assert.equal(await expanded(), "false");
      await evaluate(`${line}.focus()`);
      await key("Enter");
      assert.equal(await evaluate(`${raw}.innerText`), "Denied");
      assert.equal(await evaluate(`${root}.activeElement === ${line}`), true);
      await clickKind(`${selector} button[aria-label="Copy output"]`);
      assert.equal(await evaluate("window.copiedOutput"), "Denied");
      assert.equal(await expanded(), "true");
      if (shots) await capture(`a2-denied-output-${width}-${dark ? "dark" : "light"}`);
    }
    denied.c.find(node => node.k === "ansi").p.text = "Denied\nThe checkout did not change.";
    await draw(true);
    assert.equal(await expanded(), "false");
    assert.equal(await evaluate(`${raw}.checkVisibility()`), true, "a longer refusal still has its ordinary output preview");
    assert.match(await evaluate(`${raw}.innerText`), /The checkout did not change/);
  } finally {
    await evaluate(`delete navigator.clipboard`);
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
  console.log("Chromium: a Denied echo has no closed preview; the separate detail still opens and copies");
}

export async function verifyWorkPermission({ evaluate, send, corpus, shots, capture }, { clickKind }) {
  const records = readJsonl(join(corpus, "browser-work-permission.jsonl"));
  const open = records.find(record => record.dir === "out" && record.verb === "o");
  const frames = records.filter(record => record.dir === "out" && record.verb === "f");
  assert.equal(frames.length, 4, "reconnect while waiting, allow, second request, withdraw");
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  async function check(target) {
    const observed = await evaluate(`(() => {
      const root = ${root};
      const rows = [...root.querySelectorAll('.cb-main .cb-step-state[data-tone="ask"]')];
      const row = rows[0]?.closest('.cb-tool');
      const dock = root.querySelector('.cb-dock .cb-decision-card');
      return {
        rows: rows.length, target: row?.querySelector('.cb-tool-target')?.textContent ?? null,
        visible: !!row?.getClientRects().length,
        name: row?.querySelector('.cb-work-line, .cb-tool-head[aria-label]')?.getAttribute('aria-label') ?? null,
        controls: root.querySelectorAll('.cb-main .cb-tool-ask-btn').length,
        dock: dock?.querySelector('.cb-decision-literal')?.textContent ?? null,
      };
    })()`);
    assert.deepEqual({ ...observed, name: null }, { rows: target ? 1 : 0, target, visible: !!target, name: null, controls: 0, dock: target });
    if (target) assert.ok(observed.name?.includes("Needs your permission"), "the waiting status is in the row's accessible name");
  }
  const apply = frame => evaluate(`(async () => { window.kind.accept(${JSON.stringify(frame)}); await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
  for (const width of [1440, 390]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 760, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify([open, frames[0]])}, ${width === 390}, 0, { reader: true, height: 760 })`);
    await check("cargo fmt --check");
    assert.equal(await evaluate(`(() => { const root = ${root}, title = row => getComputedStyle(row.querySelector('.cb-tool-title')).fontWeight;
      const waiting = root.querySelector('.cb-step-head[data-state="ask"]');
      const other = root.querySelector('.cb-step-head[data-trail]:not([data-state="ask"])');
      return title(waiting) === title(other); })()`), true, "a waiting verb has the same weight as the other verbs");
    assert.equal(await evaluate(`${root}.querySelector('.cb-fold-older').textContent`), "2 earlier steps", "the waiting call stays visible after six more steps");
    if (shots) await capture(`a2-permission-reconnect-${width}`);
    await clickKind('.cb-dock .cb-decision-card button[data-tip^="Allow once"]');
    const result = await evaluate("window.kindEvents.at(-1)");
    assert.equal(result?.act, "allow");
    assert.match(result?.id, /^dock\.ask/);
    await apply(frames[1]);
    await check(null);
    await apply(frames[2]);
    await check("git status --short");
    await apply(frames[3]);
    await check(null);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: a recorded permission marks only its tool row, stays visible, and clears after allow or withdrawal");
}

// The task list as Tern draws it: a title on one line with its count at the end, the items under the
// title, each mark centred on its text; no list scrolls sideways, in the Tasks panel or in the open pill.
export async function verifyTaskList({ evaluate, send }) {
  const item = (id, status, text, note) => ({ id, status, text, ...(note ? { note } : {}) });
  const phases = [
    { id: "a", title: "task 2183 · @fir · Two tests that fail under load stop the merge: `a_side_question_running_at_close_ends_with_its_processes`", collapsed: false, items: [
      item("p", "pending", "2190 · Reproduce the timing race in the OpenAI same-turn notice test on its own (from #28458)"),
      item("r", "active", "2188 · Run the joint project check of both fixes and record the counts"),
      item("d", "done", "2186 · Order the notice test by end events, not times", "requests 63 · tokens_cached 7607042 · tokens_input 7711038")] },
    { id: "b", title: "task 1948 · open · Web", collapsed: false, items: [
      item("b1", "blocked", "2214 · Branch panel", "waits on 2063"),
      item("x", "dropped", "2213 · a_side_question_running_at_close_ends_with_its_processes_and_more_words")] }];
  const out = (verb, body) => ({ dir: "out", verb, body });
  const records = [out("o", { id: "tasks", mode: "inline" }), out("f", { sf: "tasks", s: 1, ops: [
    ["add", "main", "tasks", null, { id: "main", k: "col", c: [{ id: "full", k: "checklist", p: { mode: "full", phases } }] }],
    ["add", "dock", "tasks", null, { id: "dock", k: "col", c: [{ id: "hud", k: "checklist", p: { mode: "hud", phases } }] }]] })];
  const inspect = async () => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    root.querySelector('.cb-ck-pill').click();
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    const box = el => el.getBoundingClientRect();
    return [root.querySelector('[data-id="full"]'), root.querySelector('.cb-ck-pop')].map(list => {
      const frame = box(list);
      return {
        sideways: list.scrollWidth - list.clientWidth,
        heads: [...list.querySelectorAll('.cb-ck-ph')].map(head => {
          const title = head.querySelector('.t'), count = box(head.querySelector('.n')), ring = box(head.querySelector('.cb-ring'));
          return { height: Math.round(box(head).height), oneLine: Math.round(box(title).height) <= parseFloat(getComputedStyle(title).lineHeight),
            count: count.width > 0 && count.right <= frame.right, ring: Math.abs(ring.y + ring.height / 2 - (box(head).y + box(head).height / 2)) < 1,
            text: box(title).x };
        }),
        items: [...list.querySelectorAll('.cb-ck-item')].map(row => {
          const mark = box(row.querySelector('.cb-ck-g')), text = box(row.querySelector('.cb-ck-t')), note = row.querySelector('.cb-ck-note');
          return { state: row.className.split(' st-')[1], mark: mark.x, width: Math.round(mark.width), text: Math.round(text.x),
            note: note ? Math.round(box(note).x) : Math.round(text.x), high: box(row).height >= 24,
            centred: Math.abs(mark.y + mark.height / 2 - (text.y + text.height / 2)) < 1, inside: box(row).right <= frame.right + 0.5,
            filled: getComputedStyle(row.querySelector('.cb-ck-g')).backgroundColor !== 'rgba(0, 0, 0, 0)',
            icon: !!row.querySelector('.cb-ck-g svg, .cb-ck-g .dot') || /pending/.test(row.className) };
        }),
      };
    });
  };
  for (const width of [360, 1100]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 0, { reader: true, height: 700 })`);
    for (const [i, list] of (await evaluate(`(${inspect})()`)).entries()) {
      const where = `${width}px ${i ? "open pill" : "Tasks panel"}`;
      assert.equal(list.sideways, 0, `${where}: the list scrolls sideways`);
      for (const head of list.heads) assert.deepEqual({ ...head, text: 0 }, { height: 26, oneLine: true, count: true, ring: true, text: 0 }, `${where}: ${JSON.stringify(head)}`);
      for (const row of list.items) {
        assert.ok(Math.abs(row.mark - list.heads[0].text) < 1, `${where} ${row.state}: the mark starts under the title (${row.mark}, ${list.heads[0].text})`);
        assert.equal(row.width, 14, `${where} ${row.state}: the mark column`);
        assert.equal(row.note, row.text, `${where} ${row.state}: the note starts with the text`);
        assert.deepEqual([row.high, row.centred, row.inside, row.icon, row.filled], [true, true, true, true, row.state === "done"], `${where}: ${JSON.stringify(row)}`);
      }
    }
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: task lists keep one-line titles with counts, marks under the title and no sideways scroll");
}
