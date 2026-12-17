import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";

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
        const selected = root.querySelector('.sf-tool-scope[aria-checked="true"]');
        const other = root.querySelector('.sf-tool-scope[aria-checked="false"]');
        const radio = selected.querySelector('.radio');
        const probe = document.createElement('i');
        selected.append(probe);
        probe.style.color = 'var(--sf-c-accent)';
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
        const strip = ${root}.querySelector('.sf-tool-ask.strip');
        const icon = strip.querySelector('.sf-tool-ask-ic svg');
        const text = strip.querySelector('.sf-tool-ask-text').getBoundingClientRect();
        const foot = strip.querySelector('.sf-tool-ask-foot').getBoundingClientRect();
        return { icon: icon?.getBoundingClientRect().width, ring: getComputedStyle(strip).boxShadow.includes('inset'),
          fits: text.right <= foot.left && strip.scrollWidth === strip.clientWidth };
      })()`);
      assert.deepEqual(strip, { icon: 14, ring: true, fits: true }, `strip at ${scene}`);
    }
  }
  await send("Emulation.setEmulatedMedia", { features: [{ name: "forced-colors", value: "active" }] });
  try {
    await draw(scopesTool, false);
    const marks = await evaluate(`(() => [...${root}.querySelectorAll('.sf-tool-scope .radio')].map(radio => {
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

export async function verifyWorkRows({ evaluate, send }) {
  const dimensions = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const tool = (id, props, children = []) => ({ id, k: "tool", p: props, c: children });
  const edit = tool("edit", { name: "edit", title: "Edit", status: "done", target: "demo/report.ts", targetKind: "path", meta: ["+1"] });
  const read = tool("read", { name: "read", title: "Read", status: "done", target: "demo/queue.ts", targetKind: "path", meta: ["26 lines"] });
  const command = tool("command", { name: "bash", title: "Bash", status: "running", age: 900, collapsible: true, collapsed: true, target: "cargo check --all-targets", targetKind: "command" }, [
    { id: "output", k: "text", p: { text: "Checking the report" } },
  ]);
  const out = (verb, body) => ({ dir: "out", verb, body });
  const frame = (s, ops) => out("f", { sf: "work", s, ops });
  const records = [out("o", { id: "work", mode: "inline" }), frame(1, [["add", "main", "work", null, { id: "main", k: "col", c: [edit, read, command] }]])];
  const inspect = () => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const rows = [...root.querySelectorAll('.sf-work-step > .sf-tool-head, .sf-work-now > .sf-tool-head')];
    const box = el => {
      const r = el.getBoundingClientRect();
      return { x: r.x, y: r.y, right: r.right, bottom: r.bottom, height: r.height };
    };
    const icon = row => box(row.querySelector('svg'));
    const card = root.querySelector('[data-id="command"]');
    const head = card.querySelector('.sf-tool-head');
    const style = getComputedStyle(card);
    const visible = el => !!el?.getBoundingClientRect().height;
    return {
      rail: style.borderInlineStartWidth, fill: style.backgroundColor,
      rows: rows.map(row => ({ box: box(row), icon: icon(row), label: box(row.querySelector('.sf-fold-label, .sf-tool-title')),
        color: getComputedStyle(row.querySelector('.sf-work-line') ?? row).color })),
      running: box(head), clock: visible(head.querySelector('.sf-tool-time')), output: visible(card.querySelector('.sf-tool-body')),
      exit: visible(head.querySelector('.sf-tool-exit')), heading: root.querySelector('.sf-work-head').textContent,
      shimmer: [...root.querySelectorAll('.sf-work-head-line .sf-fx-shimmer')].map(el =>
        `${el.textContent}:${el.getAnimations().some(a => a.playState === 'running')}`).join(),
      cmdTone: getComputedStyle(head.querySelector('.cmd')).color, flagsTone: getComputedStyle(head.querySelector('.flag')).color,
    };
  };
  const snapshot = () => evaluate(`(${inspect})()`);
  const apply = value => evaluate(`(async () => { window.kind.accept(${JSON.stringify(value)}); await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
  const thought = (id, author, text) => ({ id, k: "col", p: { chatPart: "reply" }, c: [
    { id: `${id}.section`, k: "section", p: { chatPart: "thought", author, collapsible: true }, c: [
      { id: `${id}.md`, k: "md", p: { text } },
    ] },
  ] });
  const mixed = [...["read", "read", "edit", "bash", "ls", "web"].map((name, i) => tool(`old.${i}`, { name, status: "done" })),
    thought("old.thought", "@cedar", "**Older**"),
    thought("first", "@cedar", "**Check the input**\n\n**Read the report**\n\nDetails below the heading."),
    thought("more", "@pebble", "**Verify the result**"),
    tool("mixed.command", { name: "bash", title: "Bash", target: "cargo check", targetKind: "command", status: "done" }),
    thought("plain", "@pebble", "This plain thought must wrap on a narrow screen without centering the brain on the entire paragraph."),
    { id: "boundary", k: "text", p: { text: "Answer" } }];
  const mixedRecords = [records[0], frame(1, [["add", "main", "work", null, { id: "main", k: "col", c: mixed }]])];
  const mixedGeometry = () => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const visible = el => el.getClientRects().length > 0;
    const rows = [...root.querySelectorAll('.sf-thought-step, .sf-work-step > .sf-tool-head')].filter(visible);
    const old = root.querySelector('.sf-fold-older');
    const head = root.querySelector('.sf-work-head');
    const header = head.querySelector('.sf-work-head-line') ?? head;
    return {
      older: old.textContent, icons: old.querySelectorAll('svg').length,
      secondLine: old.getBoundingClientRect().top >= header.getBoundingClientRect().bottom,
      rows: rows.map(row => {
        const marker = row.querySelector('.sf-thought-marker, .sf-fold-icon, svg');
        const tag = marker.tagName.toLowerCase();
        const emblem = tag === 'svg' ? marker : marker.querySelector('svg');
        const icon = marker.getBoundingClientRect();
        const { height, top, bottom } = row.getBoundingClientRect();
        const label = row.querySelector('.sf-head, .sf-fold-label, p').getBoundingClientRect();
        const body = row.querySelector('p')?.getBoundingClientRect();
        const command = row.querySelector('.sf-fold-detail');
        return { center: icon.left + icon.width / 2, y: icon.top + icon.height / 2 - top,
          label: label.x, body: body?.x, top, bottom, height, brain: row.matches('.sf-thought-step') && !!emblem,
          commandFont: command && getComputedStyle(command).fontFamily, labelFont: getComputedStyle(row).fontFamily };
      }),
    };
  };
  for (const width of [360, 1100]) {
    await dimensions(width);
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 200, { reader: true, height: 700 })`);
    const active = await snapshot();
    assert.equal(active.rail, "0px", `${width}px: the active command has no rail`);
    assert.equal(active.fill, "rgba(0, 0, 0, 0)");
    assert.ok(active.output && active.clock);
    assert.equal(active.shimmer, "Working:true", `${width}px: a running group's "Working" shimmers, and nothing else in its head`);
    // Tern's sweep: in 2 s the band's middle goes from a band's width before the text to as far past it, over the third text tone.
    const sweep = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const el = root.querySelector('.sf-work-head-line .sf-fx-shimmer');
      const [animation] = el.getAnimations();
      animation.pause();
      const style = getComputedStyle(el);
      const band = parseFloat(style.backgroundSize);
      const width = el.getBoundingClientRect().width;
      const middle = at => {
        animation.currentTime = at * animation.effect.getTiming().duration;
        const x = getComputedStyle(el).backgroundPositionX;
        // "calc(100% - 105px)", "-105px" or "50%": a percentage of the free room plus a length.
        const term = unit => {
          const m = new RegExp('(^|[(\\\\s])(-\\\\s*)?(-?[\\\\d.]+)' + unit).exec(x);
          return m ? (m[2] ? -1 : 1) * parseFloat(m[3]) : 0;
        };
        const percent = term('%'), px = term('px');
        return percent / 100 * (width - band) + px + band / 2;
      };
      const probe = document.createElement('span');
      probe.style.color = 'var(--theme-faint)';
      el.append(probe);
      const faint = getComputedStyle(probe).color;
      probe.remove();
      const result = { band, width, duration: animation.effect.getTiming().duration, start: middle(0), quarter: middle(.25), low: style.backgroundColor, faint };
      animation.currentTime = 0;
      animation.play();
      return result;
    })()`);
    assert.equal(sweep.duration, 2000);
    assert.ok(Math.abs(sweep.start + sweep.band) < .5, `${width}px: the band's middle starts a band before the text: ${JSON.stringify(sweep)}`);
    assert.ok(Math.abs(sweep.quarter - (sweep.width + 2 * sweep.band) / 4 + sweep.band) < .5, `${width}px: and ends a band past it: ${JSON.stringify(sweep)}`);
    assert.equal(sweep.low, sweep.faint, `${width}px: the sweep's low color is the third text tone`);
    assert.notEqual(active.cmdTone, active.rows[2].color);
    assert.notEqual(active.flagsTone, active.rows[2].color);
    assert.notEqual(active.rows[0].color, active.rows[2].color);
    for (const [i, row] of active.rows.entries()) {
      assert.equal(row.icon.x, active.rows[0].icon.x);
      assert.equal(row.label.x, active.rows[0].label.x);
      assert.ok(row.box.height >= 26 && row.box.height <= 28, `${width}px row ${i}: ${JSON.stringify(row)}`);
      if (i) assert.ok(Math.abs(active.rows[i - 1].box.bottom - row.box.y) < 1);
    }
    await apply(frame(2, [["set", "command", { status: "error", took: 1800, exit: 101 }]]));
    const failure = await snapshot();
    assert.equal(failure.heading, "Working+1");
    assert.ok(failure.exit && failure.output);
    assert.deepEqual(failure.running, active.running);
    await apply(frame(3, [["add", "reply", "main", null, { id: "reply", k: "col", p: { chatPart: "reply" }, c: [{ id: "answer", k: "md", p: { text: "The report failed." } }] }]]));
    const settled = await snapshot();
    assert.ok(!settled.output && settled.exit);
    assert.equal(settled.shimmer, "", `${width}px: a finished group's head is plain text`);
    assert.equal(settled.rows[2].icon.x, active.rows[2].icon.x);
    assert.equal(settled.rows[2].label.x, active.rows[2].label.x);
    assert.equal(settled.rows[2].box.y, active.rows[2].box.y);
    const at = await evaluate(`(() => {
      const r = document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="command"] .sf-work-line').getBoundingClientRect();
      return { x: r.right - 5, y: r.top + r.height / 2 };
    })()`);
    await send("Input.dispatchMouseEvent", { type: "mousePressed", ...at, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at, button: "left", clickCount: 1 });
    assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelectorAll('.sf-work-line')[2].getAttribute('aria-expanded')`), "true");
    await evaluate(`window.drawKind(${JSON.stringify(mixedRecords)}, false, 200, { reader: true, height: 700 })`);
    const group = await evaluate(`(${mixedGeometry})()`);
    const got = `${width}px: ${JSON.stringify(group)}`;
    assert.ok(group.secondLine && group.older === "+7" && group.icons === 4, `older work has its own row and at most four distinct icons: ${got}`);
    assert.equal(group.rows.length, 5, got);
    assert.deepEqual(group.rows.map(row => row.brain), [true, false, false, false, true], `member changes keep the chain; a command breaks it: ${got}`);
    const [first, , , toolRow, plain] = group.rows;
    assert.ok(group.rows.every(({ center, label, body }, i) => Math.abs(center - toolRow.center) < 1 && Math.abs(label - toolRow.label) < 1 &&
      (body === undefined || Math.abs(body - label) < 1) && (!i || Math.abs(group.rows[i - 1].bottom - group.rows[i].top) < 1)), `columns and vertical rhythm: ${got}`);
    assert.equal(first.height, 26, got);
    assert.equal(toolRow.height, 26, got);
    assert.ok(Math.abs(plain.y - toolRow.y) < 1 && (width !== 360 || plain.height > 26), `a wrapped thought places the marker on its first line: ${got}`);
    assert.ok(toolRow.commandFont.includes("monospace") && toolRow.commandFont !== toolRow.labelFont, got);
  }
  await dimensions(1000);
  console.log("Chromium: work rows align; the failed last step keeps its output and exit code until the reply");
}

// The task list as Tern draws it (#28765): a title on one line with its count at the end, the items under the
// title, each mark centred on its text; no list scrolls sideways, in the Tasks panel or in the open pill.
export async function verifyTaskList({ evaluate, send }) {
  const item = (id, status, text, note) => ({ id, status, text, ...(note ? { note } : {}) });
  const phases = [
    { id: "a", title: "task 2183 · @sol · Two tests that fail under load stop the merge: `a_side_question_running_at_close_ends_with_its_processes`", collapsed: false, items: [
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
    root.querySelector('.sf-ck-pill').click();
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    const box = el => el.getBoundingClientRect();
    return [root.querySelector('[data-id="full"]'), root.querySelector('.sf-ck-pop')].map(list => {
      const frame = box(list);
      return {
        sideways: list.scrollWidth - list.clientWidth,
        heads: [...list.querySelectorAll('.sf-ck-ph')].map(head => {
          const title = head.querySelector('.t'), count = box(head.querySelector('.n')), ring = box(head.querySelector('.sf-ring'));
          return { height: Math.round(box(head).height), oneLine: Math.round(box(title).height) <= parseFloat(getComputedStyle(title).lineHeight),
            count: count.width > 0 && count.right <= frame.right, ring: Math.abs(ring.y + ring.height / 2 - (box(head).y + box(head).height / 2)) < 1,
            text: box(title).x };
        }),
        items: [...list.querySelectorAll('.sf-ck-item')].map(row => {
          const mark = box(row.querySelector('.sf-ck-g')), text = box(row.querySelector('.sf-ck-t')), note = row.querySelector('.sf-ck-note');
          return { state: row.className.split(' st-')[1], mark: mark.x, width: Math.round(mark.width), text: Math.round(text.x),
            note: note ? Math.round(box(note).x) : Math.round(text.x), high: box(row).height >= 24,
            centred: Math.abs(mark.y + mark.height / 2 - (text.y + text.height / 2)) < 1, inside: box(row).right <= frame.right + 0.5,
            filled: getComputedStyle(row.querySelector('.sf-ck-g')).backgroundColor !== 'rgba(0, 0, 0, 0)',
            icon: !!row.querySelector('.sf-ck-g svg, .sf-ck-g .dot') || /pending/.test(row.className) };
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
