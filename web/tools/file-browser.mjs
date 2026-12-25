import assert from "node:assert/strict";
import { readJsonl } from "./kind-browser.mjs";
import { scrollFrame, scrollScene } from "./scroll-scene.mjs";

/** With a shot folder: the screen as it is at a desktop's and a phone's width, then back at `width`. */
const shotSizes = ({ send, shots, capture }) => async (scene, width, dark) => {
  if (!shots) return;
  const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const size of [1000, 390]) {
    await resize(size);
    await capture(`${scene}-${size}-${dark ? "dark" : "light"}`);
  }
  await resize(width);
};

export async function verifyProjectFiles({ evaluate, send, shots, capture }, { clickKind, harness }) {
  const bothSizes = shotSizes({ send, shots, capture });
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const node = selector => `${root}.querySelector(${JSON.stringify(selector)})`;
  const row = name => `.cb-file-row[title=${JSON.stringify(name)}]`;
  const editFile = '.cb-file-viewer button[aria-label="Edit"]';
  const folderIcon = name => evaluate(`${node(`${row(name)} > svg`)}.innerHTML`);
  const wait = async assertion => assert.ok(await evaluate(`(async () => {
    for (let i = 0; i < 90; i++) {
      if (${assertion}) return true;
      await new Promise(r => requestAnimationFrame(r));
    }
    return false;
  })()`), assertion);
  const rootPath = "/home/member/workspaces/team/experiments/paper-kite", key = `project-files-test:${rootPath}`;
  const markdown = ["# Paper Kite", "A guide with `inline code` and a [reference](https://example.invalid).",
    "## Flight checks", "- Check the wind\n- Check the line", "> Give the kite room to climb.",
    "| Part | Status |\n| --- | --- |\n| Tail | Ready |", "```rust\nfn fly() {}\n```"].join("\n\n");
  const scene = scrollScene(80);
  scene[1].body.ops[0][4].c.push({ id: "file-note", k: "message", p: { author: "Member" }, c: [{ id: "file-prose", k: "md", p: {
    text: `Read \`${rootPath}/build.rs:612:4\`, docs/README.md and [this file](build.rs:12). Not \`/outside/build.rs\` or \`../build.rs\`.

Time 13:45, 2/3 tests, v0.9.60 and 1.5 ms. Open missing.txt or /tmp/preview.png.`,
  } }] }, { id: "file-tool", k: "tool", p: { name: "read", target: "build.rs:7-20,88-", targetKind: "path", status: "done", collapsible: true, collapsed: true },
    c: [{ id: "file-tool-output", k: "ansi", p: { text: "Build file contents" } }] });
  const plainNames = ["önce/sonra", "and/or", "light/dark", "açık/koyu", "Web/Tern", "istek/girdi", "origin/main", "collab/maple",
    "v.s", "e.g", "i.e", "vb.dir", "Node.js", "chat.css"];
  scene[1].body.ops[0][4].c.push({ id: "slash-note", k: "message", p: { author: "Member" }, c: [{ id: "slash-prose", k: "md", p: {
    text: `Compare ${plainNames.join(", ")}, or \`origin/main\` and \`collab/maple\` in code.\n\nOpen src/rules.rs, \`web/src/tsp/kinds/chat.css:124\`, AGENTS.md, or docs/examples.`,
  } }] });
  scene[1].body.ops[0][4].c.push({ id: "file-markdown", k: "md", p: { text: markdown } });
  const recordedDock = readJsonl(new URL("../fixtures/dock.jsonl", import.meta.url))
    .find(record => record.verb === "f").body.ops.find(op => op[1] === "dock");
  const line = recordedDock[4].c.find(node => node.id === "dock.line");
  const bar = line.c.find(node => node.id === "dock.line.bar");
  bar.c.find(node => node.id === "dock.line.bar.extras").c.unshift({ id: "folder", k: "seg", p: {
    text: rootPath, role: "fixture.project-folder", icon: "folder", priority: -1, max: { w: "28ch" }, actions: { click: "copy" },
  } });
  scene[1].body.ops[1][4].c = [line];
  scene[1].body.ops.at(-1)[1] = "dock.line.ed";
  const trigger = node('[data-id="folder"]');
  const draw = (dark, active = true) => evaluate(`drawKind(${JSON.stringify(scene)}, ${dark}, 0, {
    reader: true, programStyle: true, imagePath: window.existingImage, roles:${active ? "projectRoles" : "undefined"}, fileView: ${active ? "projectView" : "undefined"}
  })`);
  await evaluate(String.raw`(async () => {
    const { projectFolder } = await import('/src/tsp/kinds/files.tsx');
    const provider = {
      list(path, signal) {
        projectCalls.push('list:' + path);
        if (path === 'slow' && readError) return Promise.reject(readError);
        if (path === 'slow') return new Promise((_, reject) => signal.addEventListener('abort', () => {
          projectCalls.push('cancel:' + path); reject(signal.reason);
        }, { once: true }));
        return Promise.resolve(path === 'docs' ? { entries: [{ name: 'README.md' }, { name: 'manual.md' }], more: 0 }
          : { entries: [{ name: 'docs', dir: true }, { name: 'slow', dir: true }, { name: 'build.rs' },
            { name: 'empty.txt' }, { name: 'missing.txt' }, { name: 'AGENTS.md' }, ...Object.keys(projectDisk).map(name => ({ name }))], more: 6 });
      },
      // Saved files, as /file-save keeps them: a save names the version it edits.
      async load(path, signal) {
        projectLoads.push(path);
        const version = Object.hasOwn(projectVersions, path) ? projectVersions[path] : 'v0';
        return { text: Object.hasOwn(projectDisk, path) ? projectDisk[path] : await provider.read(path, signal), version };
      },
      async save(path, base, text) {
        projectSaves.push({ path, base, text });
        if (saveError) throw saveError;
        if (path === 'locked.txt' && !projectOpen) throw Object.assign(new Error('This file was not saved'), { next: 'It is read-only. Copy your changes, or allow writing to it.' });
        const now = projectVersions[path] ?? 'v0';
        if (base !== now) throw Object.assign(new Error('This file changed on disk.'), { version: now });
        // A held save answers when the test opens the gate; a cut one writes and then loses its reply.
        if (saveGate) await saveGate.promise;
        projectDisk[path] = text;
        projectVersions[path] = 'v' + projectSaves.length;
        if (cutSave) { cutSave = false; throw Object.assign(new Error('Incomplete reply.'), { incomplete: true }); }
        return projectVersions[path];
      },
      async read(path) {
        projectCalls.push('read:' + path);
        if (path === 'missing.txt') throw readError ?? Object.assign(new Error('Not found or not readable'), { next: 'Check that it exists and that you may read it, then open it again.' });
        if (path === 'empty.txt') return '';
        if (path.endsWith('.md')) return ${JSON.stringify(markdown)} + '\n\n![Local](../art/logo.png)\n\n![Absolute](/outside.png)\n\n![Remote](https://example.invalid/tsp-test-load.png)\n\n![Outside](../../outside.png)';
        return '// Build the sample project.\n' + 'fn render() { println!("paper kite"); }\n'.repeat(1024 * 1024 / 39);
      },
      async image(path) { projectCalls.push('image:' + path); throw new Error('Fixture image'); }
    };
    window.projectCalls = [];
    window.projectDisk = { 'notes.txt': 'one\r\ntwo\r\n', 'mixed.txt': 'a\r\nb\n', 'locked.txt': 'fixed\n', 'colors.rs': '' };
    window.projectVersions = {};
    window.projectSaves = [];
    window.projectLoads = [];
    window.saveGate = undefined;
    window.saveError = undefined;
    window.readError = undefined;
    window.projectOpen = false; // locked.txt can be written
    window.cutSave = false;
    window.existingImage = async path => { projectCalls.push('existing-image:' + path); throw new Error('Fixture image'); };
    window.projectRoles = { 'fixture.project-folder': projectFolder(provider, 'project-files-test') };
    const watchers = new Set();
    const setOver = over => { ending.isOver = over; for (const notify of watchers) notify(); };
    const ending = window.projectEnding = { isOver: false, calls: [], over: () => ending.isOver,
      subscribe(notify) { watchers.add(notify); return () => watchers.delete(notify); },
      reconnect() { ending.calls.push('reconnect'); }, leave() { ending.calls.push('leave'); },
      end: () => setOver(true), reset() { setOver(false); ending.calls = []; } };
    window.projectView = { folder: 'folder', provider, ending };
    localStorage.removeItem(${JSON.stringify(key)});
  })()`);
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
  await draw(false, false);
  assert.equal(await evaluate(`!!${node(".cb-file-link")}`), false);
  assert.ok(await evaluate(`${node('[data-id="file-prose"]')}.textContent.includes('docs/README.md')`));
  await clickKind("folder");
  assert.deepEqual(await evaluate("kindEvents.filter(event => event.ev === 'action')"), [{ ev: "action", sf: "scroll-scene", id: "folder", act: "copy" }]);
  assert.deepEqual(await evaluate("projectCalls"), []);
  const reduced = on => send("Emulation.setEmulatedMedia", { features: on ? [{ name: "prefers-reduced-motion", value: "reduce" }] : [] });
  await verifyFileTreeMotion({ evaluate, send, shots, capture }, { harness, node, root, row, wait, draw, key, trigger, reduced });
  await reduced(true); // Exercise the rest of the file interactions without moving pointer targets.
  for (const width of [1100, 360]) for (const dark of [false, true]) {
    const name = `${width}-${dark ? "dark" : "light"}`;
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`localStorage.removeItem(${JSON.stringify(key)}); projectCalls.length = 0`);
    await draw(dark);
    await wait(`(() => {
      const button = ${trigger}, icon = button.querySelector('svg').getBoundingClientRect();
      const rect = button.getBoundingClientRect();
      return !button.classList.contains('cb-drop') && button.tabIndex === 0 &&
        button.getAttribute('aria-label') === 'Project files' && icon.width > 0 &&
        icon.left >= rect.left && icon.right <= rect.right && rect.right <= ${width};
    })()`);
    if (shots) await capture(`project-folder-trigger-${name}`);
    const openLink = async (value, line) => {
      const selector = `.cb-file-link[title=${JSON.stringify(value)}]`;
      await evaluate(`${node(selector)}.focus()`);
      await harness("key", "Enter");
      await wait(`${node(".cb-file-viewer .cb-ln.mk .cb-gut")}?.textContent === '${line}'`);
      const visible = await evaluate(`(() => {
        const target = ${node(".cb-file-viewer .cb-ln.mk")}.getBoundingClientRect();
        const view = ${node(".cb-file-content")}.getBoundingClientRect();
        return target.top >= view.top && target.bottom <= view.bottom;
      })()`);
      assert.ok(visible, `${value} has put line ${line} inside the viewer`);
      if (shots && line === 612) await capture(`project-line-link-${name}`);
      await harness("key", "Escape");
      assert.equal(await evaluate(`${root}.activeElement === ${node(selector)}`), true);
    };
    const slashProse = node('[data-id="slash-prose"]');
    const slashLinks = () => evaluate(`[...${slashProse}.querySelectorAll('[role="link"]')].map(el => el.title)`);
    const knownFiles = ["src/rules.rs", "web/src/tsp/kinds/chat.css:124", "AGENTS.md", "docs/examples"];
    await wait(`${slashProse}.querySelector('.cb-file-link[title="AGENTS.md"]')`);
    assert.deepEqual(await slashLinks(), knownFiles);
    assert.ok(await evaluate(`${JSON.stringify(plainNames)}.every(name => ${slashProse}.textContent.includes(name))`));
    if (shots && width === 1100) {
      await evaluate(`${slashProse}.scrollIntoView({block: 'center'})`);
      await capture(`project-slash-words-${name}`);
    }
    assert.deepEqual(await evaluate(`[...${root}.querySelectorAll('.cb-file-link')].map(el => el.title)`),
      [`${rootPath}/build.rs:612:4`, "docs/README.md", "build.rs:12", "missing.txt", "build.rs:7-20,88-", ...knownFiles]);
    await openLink(`${rootPath}/build.rs:612:4`, 612);
    await openLink("build.rs:12", 12);
    const toolLine = node('[data-id="file-tool"] .cb-work-line');
    const toolExpanded = () => evaluate(`${toolLine}.getAttribute('aria-expanded')`);
    assert.equal(await toolExpanded(), "false");
    await openLink("build.rs:7-20,88-", 7);
    assert.equal(await toolExpanded(), "false", "opening the path and returning to it does not open the tool");
    await evaluate(`${toolLine}.focus()`);
    await harness("key", "Enter");
    assert.equal(await toolExpanded(), "true");
    await openLink("build.rs:7-20,88-", 7);
    assert.equal(await toolExpanded(), "true", "opening the path does not close the tool");
    await clickKind('.cb-file-link[title="docs/README.md"]');
    await wait(`${node(".cb-file-viewer h1")}?.textContent === 'Paper Kite'`);
    await harness("key", "Escape");
    await clickKind('.cb-file-link[title="missing.txt"]');
    const missing = "Not found or not readableCheck that it exists and that you may read it, then open it again.";
    await wait(`${node(".cb-file-content [role=alert]")}?.textContent === '${missing}'`);
    await harness("key", "Escape");
    await evaluate(`${node('.cb-path-image[title="/tmp/preview.png"]')}.focus()`);
    await harness("key", "Enter");
    await wait("projectCalls.includes('existing-image:/tmp/preview.png')");
    await harness("key", "Escape");
    await evaluate("projectCalls.length = 0");
    // The keyboard opens the tree: Escape gives the keys back to the trigger, and Enter opens it again.
    await evaluate(`${trigger}.focus()`);
    await harness("key", "Enter");
    await wait(node(row("docs")));
    assert.deepEqual(await evaluate("projectCalls"), ["list:"]);
    const closedFolder = await folderIcon("docs");
    const openFolder = await evaluate(`${node(".cb-file-card .cb-ov-ic > svg")}.innerHTML`);
    assert.notEqual(openFolder, closedFolder, "the listed root uses a different glyph from a closed folder");
    await evaluate(`${node(row("docs"))}.focus()`);
    await harness("key", "ArrowRight");
    await wait(node(row("README.md")));
    assert.equal(await folderIcon("docs"), openFolder);
    assert.equal(await folderIcon("slow"), closedFolder);
    await harness("key", "ArrowRight");
    assert.equal(await evaluate(`${root}.activeElement.title`), "README.md");
    await harness("key", "ArrowLeft");
    assert.equal(await evaluate(`${root}.activeElement.title`), "docs");
    await harness("key", "Escape");
    await wait(`!${node(".cb-file-card")} && ${root}.activeElement === ${trigger}`);
    await harness("key", "Enter");
    await wait(node(row("README.md")));
    await evaluate(`${node(row("docs"))}.focus()`);
    const dims = await evaluate(`(() => {
      const p = ${node(".cb-file-card")}, box = p.getBoundingClientRect();
      const rows = p.querySelector('.cb-file-rows');
      return { left: box.left, width: box.width, spill: rows.scrollWidth - rows.clientWidth, notes: p.querySelector('.cb-file-note').textContent };
    })()`);
    assert.ok(Math.abs(dims.left) <= 1 && dims.width === (width >= 1000 ? 400 : 300) && dims.spill <= 1, JSON.stringify(dims));
    assert.equal(dims.notes, "6 more");
    if (shots) await capture(`project-files-${name}`);
    const pathCopy = node('.cb-file-card button[aria-label="Copy project path"], .cb-file-card button[aria-label="Copied"]');
    const copyBoxes = () => evaluate(`(() => {
      const button = ${pathCopy}, rect = button.getBoundingClientRect();
      const glyph = button.querySelector('svg').getBoundingClientRect();
      return { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2, hovered: button.matches(':hover'),
        offset: [(glyph.left + glyph.right - rect.left - rect.right) / 2, (glyph.top + glyph.bottom - rect.top - rect.bottom) / 2] };
    })()`);
    const centered = ({ offset }) => assert.ok(offset.every(delta => Math.abs(delta) <= 0.5), `project path Copy icon offset: ${offset}`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 699 });
    const rest = await copyBoxes();
    assert.ok(!rest.hovered);
    centered(rest);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: rest.x, y: rest.y });
    const hover = await copyBoxes();
    assert.ok(hover.hovered);
    centered(hover);
    await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async () => {} } })`);
    try {
      await evaluate(`${pathCopy}.click()`);
      await wait(`${pathCopy}?.getAttribute('aria-label') === 'Copied'`);
      centered(await copyBoxes());
    } finally {
      await evaluate(`delete navigator.clipboard`);
    }
    await harness("key", "ArrowDown");
    await harness("key", "Enter");
    await wait(`${node(".cb-file-viewer h1")}?.textContent === 'Paper Kite'`);
    const measures = selector => evaluate(`(() => {
      const prose = ${node(selector)};
      return ['', 'h1', 'h2', 'p', 'ul', 'blockquote', 'table', 'th', 'a', 'p code', 'pre'].map(kind => {
        const s = getComputedStyle(kind ? prose.querySelector(kind) : prose);
        return [s.fontFamily, s.fontSize, s.lineHeight, s.fontWeight, s.marginBlockStart, s.marginBlockEnd, s.paddingInlineStart, s.rowGap];
      });
    })()`);
    assert.deepEqual(await measures(".cb-file-markdown"), await measures('[data-id="file-markdown"]'));
    assert.ok(await evaluate(`${node(".cb-file-markdown")}.getBoundingClientRect().width <= 720`));
    assert.equal(await evaluate(`${node(".cb-file-viewer")}.querySelectorAll('.cb-file-image').length`), 1);
    assert.deepEqual(await evaluate(`[...${node(".cb-file-viewer")}.querySelectorAll('.md-img-alt')].map(el => el.textContent.trim())`),
      ["▧ Absolute", "▧ Remote", "▧ Outside"]);
    if (shots) await capture(`project-markdown-${name}`);
    await clickKind(".cb-file-image");
    await wait("projectCalls.includes('image:art/logo.png')");
    await harness("key", "Escape");
    await clickKind(".cb-file-mode");
    await wait(`${node(".cb-file-viewer .cb-ln")}?.textContent.includes('# Paper Kite')`);
    await harness("key", "Escape");
    assert.equal(await evaluate(`${root}.activeElement.title`), "README.md");
    // Three pages make it possible to check both ends without clicking through the large fixture.
    await evaluate(`projectDisk['build.rs'] = '// Build the sample project.\\n' + 'fn fly() {}\\n'.repeat(1049)`);
    await clickKind(row("build.rs"));
    await wait(`${node(".cb-file-viewer .cb-ln")}?.textContent.includes('Build the sample project')`);
    assert.equal(await evaluate(`${node(".cb-file-viewer")}.querySelectorAll('.cb-ln').length`), 500);
    const pageButtons = ["Previous lines", "Next lines"].map(label => `.cb-file-pages button[aria-label="${label}"]`);
    const [previousPage, nextPage] = pageButtons.map(node);
    assert.deepEqual(await evaluate(`[${node(editFile)}, ${previousPage}, ${nextPage}].map(b => [b.dataset.tip, !!b.querySelector('svg'), b.disabled])`),
      [["Edit", true, false], ["Previous lines", true, true], ["Next lines", true, false]]);
    const fill = button => evaluate(`getComputedStyle(${button}).backgroundColor`);
    const hoverPage = async selector => {
      const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(selector)})`);
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    };
    const quiet = await fill(previousPage);
    await hoverPage(pageButtons[0]);
    assert.equal(await fill(previousPage), quiet, "disabled Previous has no hover fill");
    const nextRest = await fill(nextPage);
    await hoverPage(pageButtons[1]);
    assert.notEqual(await fill(nextPage), nextRest, "enabled Next has a hover fill");
    await hoverPage(editFile);
    const tip = node(".cb-tip:popover-open");
    await wait(`${tip}?.textContent === 'Edit'`);
    assert.ok(await evaluate(`(() => {
      const el = ${tip}, box = el.getBoundingClientRect();
      const at = el.getRootNode().elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
      return box.left >= 8 && box.right <= innerWidth - 8 && at !== el;
    })()`), "the file viewer tip fits and does not intercept the pointer");
    if (shots) await capture(`project-viewer-edit-tip-${name}`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 0, y: 0 });
    if (shots) await capture(`project-code-${name}`);
    await clickKind(pageButtons[1]);
    await wait(`${node(".cb-file-viewer .cb-gut")}?.textContent === '501'`);
    assert.deepEqual(await evaluate(`[${previousPage}.disabled, ${nextPage}.disabled]`), [false, false]);
    if (shots) await capture(`project-code-middle-${name}`);
    await evaluate(`${nextPage}.focus()`);
    await harness("key", "Enter");
    await wait(`${node(".cb-file-viewer .cb-gut")}?.textContent === '1001'`);
    assert.deepEqual(await evaluate(`[${previousPage}.disabled, ${nextPage}.disabled]`), [false, true]);
    await evaluate(`${previousPage}.focus()`);
    await harness("key", "Enter");
    await wait(`${node(".cb-file-viewer .cb-gut")}?.textContent === '501'`);
    await harness("key", "Escape");
    await evaluate("delete projectDisk['build.rs']");
    await clickKind(row("empty.txt"));
    await wait(`${node(".cb-file-content")}?.textContent.includes('Empty file.')`);
    await harness("key", "Escape");
    await clickKind(row("missing.txt"));
    await wait(`${node(".cb-file-content [role=alert]")}?.textContent === '${missing}'`);
    await bothSizes("project-file-read-failed", width, dark);
    await harness("key", "Escape");
    // A refused fetch shows Collab's own words, in the window and in the tree.
    await evaluate("readError = new TypeError('Failed to fetch')");
    await clickKind(row("missing.txt"));
    await wait(`${node(".cb-file-content [role=alert]")}?.textContent === 'Could not read this fileCheck the connection, then open it again.file read · no reply'`);
    await harness("key", "Escape");
    await wait(`!${node(".cb-file-viewer")}`);
    await clickKind(row("slow"));
    const folderAlert = node(".cb-file-rows [role=alert]");
    await wait(`${folderAlert}?.textContent === 'Could not read this folderCheck the connection, then open it again.folder read · no reply'`);
    assert.ok(await evaluate(`(() => { const rows = ${node(".cb-file-rows")}, b = ${folderAlert}.getBoundingClientRect(), r = rows.getBoundingClientRect();
      return rows.scrollWidth <= rows.clientWidth && b.left >= r.left && b.right <= r.right; })()`), "the folder's notice fits the tree");
    await bothSizes("project-folder-read-failed", width, dark);
    await evaluate("readError = undefined; projectCalls = projectCalls.filter(call => call !== 'list:slow')");
    await clickKind(row("slow"));
    await wait(`!${folderAlert}`);
    await draw(dark); // Restore the panel and nested folder from storage, as on reload.
    await wait(node(row("README.md")));
    assert.equal(await folderIcon("docs"), openFolder, "restoring the open folder restores its icon");
    assert.equal(await evaluate(`${trigger}.querySelector('svg').innerHTML`), openFolder, "restoring the tree restores its trigger icon");
    await clickKind('.cb-file-card [aria-label="Refresh folders"]');
    await wait("projectCalls.filter(call => call === 'list:docs').length === 4");
    await clickKind(row("docs"));
    await wait(`!${node(row("README.md"))}`);
    assert.equal(await folderIcon("docs"), closedFolder);
    await clickKind(row("slow"));
    await wait("projectCalls.includes('list:slow')");
    assert.equal(await folderIcon("slow"), openFolder, "an expanded folder shows the open icon while loading");
    await clickKind('.cb-file-card [aria-label="Close"]');
    await wait("projectCalls.includes('cancel:slow')");
    assert.equal(await evaluate(`!!${node(".cb-file-card")}`), false);
    if (width === 360) {
      await clickKind("folder");
      await wait(node(".cb-file-card"));
      for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x: 340, y: 100, button: "left", clickCount: 1 });
      // A pointer opened and closed it: the trigger takes no focus, so Enter does not open it again.
      await wait(`!${node(".cb-file-card")} && ${root}.activeElement !== ${trigger}`);
    }
    assert.deepEqual(await evaluate("kindEvents.filter(event => event.ev === 'action' || event.k !== undefined)"), []);
    if (shots) await capture(`project-markdown-stream-${name}`);
  }
  for (const width of [1000, 390]) for (const dark of [false, true]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`localStorage.removeItem(${JSON.stringify(key)})`);
    await draw(dark);
    const theme = dark ? "dark" : "light";
    const readHead = selector => evaluate(`(() => {
      const head = ${node(selector)}, close = head.querySelector('button[aria-label="Close"]');
      return { width: Math.round(head.parentElement.getBoundingClientRect().width), tip: close?.dataset.tip,
        size: getComputedStyle(head.querySelector('.cb-ov-title, h2')).fontSize };
    })()`);
    await clickKind("folder");
    await wait(node(row("docs")));
    assert.deepEqual(await readHead(".cb-file-card .cb-window-head"), { width: width === 1000 ? 400 : 300, tip: "Close  Esc", size: "14px" });
    if (shots) await capture(`window-head-project-files-${width}-${theme}`);
    await clickKind(row("docs"));
    await wait(node(row("README.md")));
    await clickKind(row("README.md"));
    await wait(`${node(".cb-file-viewer h1")}?.textContent === 'Paper Kite'`);
    assert.deepEqual(await readHead(".cb-file-viewer .cb-window-head"), { width: width === 1000 ? 960 : 390, tip: "Close  Esc", size: "14px" });
    if (shots) await capture(`window-head-file-viewer-${width}-${theme}`);
    await harness("key", "Escape");
  }
  await verifyFileEditing({ evaluate, send, shots, capture }, { clickKind, harness, node, root, row, wait, draw, reduced });
  const size = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const messages = scrollFrame(2, [["add", "messages", "layer", null, { id: "messages", k: "overlay",
    p: { side: "right", head: "My messages", size: "md" }, c: [{ id: "post", k: "text", p: { text: "The flight checks are ready." } }] }]]);
  const messageCard = node('[data-id="messages"] .cb-ov-card');
  // Headless Chromium cannot change display-mode through CDP. Enable the actual installed-app
  // media rule in the fixture's shadow sheet and leave the real browser mode untouched until then.
  // Only standalone rules turn on: a rule for window-controls-overlay alone needs the native titlebar.
  const emulateInstalled = async () => assert.deepEqual(await evaluate(`(() => {
    const conditions = [];
    const visit = rules => {
      for (const rule of rules) {
        if (rule instanceof CSSMediaRule && rule.conditionText.includes('display-mode: standalone')) {
          conditions.push(rule.conditionText);
          rule.media.mediaText = 'all';
        } else if (rule.cssRules) visit(rule.cssRules);
      }
    };
    visit(${root}.querySelector('style').sheet.cssRules);
    return conditions;
  })()`), ["(display-mode: standalone), (display-mode: minimal-ui), (display-mode: window-controls-overlay)"]);
  const settled = () => wait(`[...${root}.querySelectorAll('.cb-overlay[data-beside] > .cb-ov-card')]
    .every(card => card.getAnimations().every(animation => !animation.pending && animation.playState !== 'running'))`);
  const verifyTopLine = async (state, moving = false) => {
    if (!moving) await settled();
    // Read the strip above the conversation: below it, scrolled conversation text may show.
    const clip = await evaluate(`(() => {
      const {x, y, width} = ${node(".cb-reader")}.getBoundingClientRect();
      return {x, y, width, height: Math.min(13, ${node(".cb-main-area")}.getBoundingClientRect().top - y), scale: 1};
    })()`);
    const panels = await evaluate(`[...${root}.querySelectorAll('.cb-overlay[data-beside]:not(.inset) > .cb-ov-card')].map(card => {
      const {left, right} = card.getBoundingClientRect();
      return {left, right, seam: card.parentElement.classList.contains('side-left') ? right - 1 : left,
        fill: getComputedStyle(card).backgroundColor};
    })`);
    const { data } = await send("Page.captureScreenshot", { format: "png", clip });
    const problem = await evaluate(`(async () => {
      const bytes = Uint8Array.from(atob(${JSON.stringify(data)}), value => value.charCodeAt(0));
      const image = await createImageBitmap(new Blob([bytes], {type: 'image/png'}));
      const ctx = new OffscreenCanvas(image.width, image.height).getContext('2d', {willReadFrequently: true});
      ctx.drawImage(image, 0, 0);
      const pixels = ctx.getImageData(0, 0, image.width, image.height).data;
      ctx.fillStyle = getComputedStyle(${node(".cb-reader")}, '::before').borderTopColor;
      ctx.fillRect(0, 0, 1, 1);
      const expected = ctx.getImageData(0, 0, 1, 1).data;
      ctx.fillStyle = getComputedStyle(${node(".cb-reader")}).backgroundColor;
      ctx.fillRect(0, 0, 1, 1);
      const page = ctx.getImageData(0, 0, 1, 1).data;
      const same = (x, y, color) => color.every((channel, i) => pixels[4 * (y * image.width + x) + i] === channel);
      const panels = ${JSON.stringify(panels)};
      for (const panel of panels) {
        ctx.fillStyle = panel.fill;
        ctx.fillRect(0, 0, 1, 1);
        panel.color = ctx.getImageData(0, 0, 1, 1).data;
      }
      for (let x = 0; x < image.width; x++) {
        if (${moving} && panels.some(panel => Math.abs(x - panel.seam) <= 1)) continue;
        const panel = panels.find(panel => x >= panel.left && x < panel.right);
        const seam = panel && x === panel.seam;
        if (!same(x, 0, seam ? expected : panel?.color ?? expected)) return { top: x };
        if (!${moving}) {
          const below = seam ? expected : panel?.color ?? page;
          if (!same(x, 1, below) || !same(x, image.height - 1, below)) return { below: x };
        }
      }
      return null;
    })()`);
    assert.equal(problem, null, `the top line meets the divider (${state}): ${JSON.stringify(problem)}`);
  };
  // At 1100 px the tree and a small right panel can dock individually, not together.
  const smallMessages = structuredClone(messages);
  smallMessages.body.ops[0][4].p.size = "sm";
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await size(1100);
  for (const dark of [true, false]) {
    for (const side of ["left", "right"]) {
      await evaluate(`localStorage.removeItem(${JSON.stringify(key)})`);
      await draw(dark);
      if (side === "left") await clickKind("folder");
      else await evaluate(`kind.accept(${JSON.stringify(smallMessages)})`);
      const card = side === "left" ? node(".cb-file-card") : messageCard;
      await wait(`${card}?.parentElement.hasAttribute('data-beside')`);
      let tabBoxes;
      for (const mode of ["browser", "standalone"]) {
        const installed = mode !== "browser";
        if (installed) await emulateInstalled();
        const look = await evaluate(`(() => {
          const card = ${card}, reader = ${node(".cb-reader")};
          const panel = getComputedStyle(card), page = getComputedStyle(reader);
          const backing = getComputedStyle(card, '::before'), corner = getComputedStyle(card, '::after');
          return { browser: matchMedia('(display-mode: browser)').matches,
            line: getComputedStyle(reader, '::before').content, backing: backing.content, corner: corner.content,
            fill: panel.backgroundColor, page: page.backgroundColor,
            boxes: [card, card.querySelector('.cb-ov-head'), reader.querySelector('.cb-main-area'), reader.querySelector('.cb-dock'), ${trigger}]
              .map(el => el.getBoundingClientRect().toJSON()),
            divider: panel.${side === "left" ? "borderRightWidth" : "borderLeftWidth"} };
        })()`);
        assert.equal(look.browser, true, "Chromium runs as a browser tab");
        const content = installed ? '""' : "none";
        assert.deepEqual([look.line, look.backing, look.corner], [content, "none", "none"], `${mode}, ${side} panel`);
        assert.notEqual(look.fill, look.page);
        assert.equal(look.divider, "1px");
        if (installed) assert.deepEqual(look.boxes, tabBoxes, "the app-window edge does not shift content");
        else tabBoxes = look.boxes;
        if (shots) await capture(`project-${side}-1100-${mode}-${dark ? "dark" : "light"}`);
      }
    }
  }
  for (const dark of [true, false]) {
    await size(1470);
    await evaluate(`localStorage.removeItem(${JSON.stringify(key)})`);
    await draw(dark);
    await emulateInstalled();
    await clickKind("folder");
    await wait(node(row("docs")));
    await clickKind(row("docs"));
    await wait(node(row("README.md")));
    await evaluate(`kind.accept(${JSON.stringify(messages)})`);
    await wait(`${node(".cb-reader")}?.style.getPropertyValue('--cb-reader-right') === '400px'`);
    await wait(`Math.abs(${messageCard}.getBoundingClientRect().right - 1470) <= 1`);
    const panels = await evaluate(`(() => {
      const paint = card => {
        const css = getComputedStyle(card);
        const head = card.querySelector('.cb-ov-head'), hc = getComputedStyle(head);
        return { surface: [css.backgroundColor, css.borderRadius], shadow: css.boxShadow,
          border: [css.borderTopWidth,css.borderRightWidth,css.borderBottomWidth,css.borderLeftWidth],
          edge: card.classList.contains('cb-file-card') ? css.borderRightColor : css.borderLeftColor,
          heading: [head.getBoundingClientRect().bottom, hc.borderBottomWidth, hc.boxShadow,
            hc.backgroundImage, hc.backgroundPosition, hc.backgroundSize, hc.backgroundRepeat] };
      };
      const files = ${node(".cb-file-card")}, messages = ${messageCard};
      const surface = ${node(".cb-reader")};
      const reader = getComputedStyle(surface), line = getComputedStyle(surface, '::before');
      return { files: paint(files), messages: paint(messages),
        line: [line.position, line.top, line.left, line.right, line.borderTopWidth, line.borderTopColor, line.pointerEvents],
        left: files.offsetWidth, right: messages.offsetWidth, conversation: ${node(".cb-main-area")}.offsetWidth,
        column: ${node(".cb-main")}.offsetWidth,
        page: reader.backgroundColor,
        inset: parseFloat(reader.paddingLeft) + parseFloat(reader.paddingRight) };
    })()`);
    assert.deepEqual(panels.files.surface, panels.messages.surface, "the tree and Messages share the surface and radius");
    const dockedFill = panels.files.surface[0];
    assert.notEqual(dockedFill, panels.page, "the docked surface differs from the Reader");
    assert.deepEqual(panels.files.heading, panels.messages.heading, "the panel heading lines align and match");
    const edge = panels.files.edge;
    assert.deepEqual(panels.files.heading.slice(1), ["0px", "none", `linear-gradient(${edge}, ${edge})`, "50% 100%", "calc(100% - 28px) 1px", "no-repeat"],
      "docked panel headings draw one 1 px rule, inset by 14 px on both sides");
    assert.equal(panels.files.edge, panels.messages.edge);
    assert.deepEqual(panels.line, ["absolute", "0px", "0px", "0px", "1px", panels.files.edge, "none"],
      "the rule sits at the Reader's very top and does not use any space or capture presses");
    assert.deepEqual(panels.files.border, ["0px", "1px", "0px", "0px"]);
    assert.deepEqual(panels.messages.border, ["0px", "0px", "0px", "1px"]);
    assert.equal(panels.files.shadow, "none");
    assert.equal(panels.messages.shadow, "none");
    assert.deepEqual([panels.left, panels.conversation, panels.right], [300, 770 - panels.inset, 400]);
    await verifyTopLine("tree and Messages");
    console.log(`Chromium: 1470 px (${dark ? "dark" : "light"}): ${panels.left} px tree, ${panels.conversation} px conversation (${panels.column} px text), ${panels.right} px Messages`);
    if (shots) await capture(`project-files-and-messages-1470-${dark ? "dark" : "light"}`);
    assert.equal(await evaluate(`(() => {
      const viewport = ${node(".cb-main-viewport")};
      viewport.scrollTop = 180;
      return viewport.scrollTop;
    })()`), 180);
    await verifyTopLine("tree and Messages while reading back");
    if (shots) await capture(`project-junction-scrolled-${dark ? "dark" : "light"}`);
    await clickKind('.cb-file-card [aria-label="Close"]');
    await wait(`!${node(".cb-file-card")}`);
    for (const width of [1100, 360, 1470]) {
      await size(width);
      const beside = width === 1470;
      await wait(`(${node(".cb-reader")}.dataset.sheet === 'beside') === ${beside}`);
      const style = await evaluate(`(() => {
        const css = getComputedStyle(${messageCard});
        return { shadow:css.boxShadow, edge:css.borderLeftWidth, fill:css.backgroundColor };
      })()`);
      assert.equal(style.edge, beside ? "1px" : "0px", `edge at ${width}px`);
      if (beside) {
        assert.equal(style.shadow, "none");
        await verifyTopLine("Messages only");
      } else {
        assert.match(style.shadow, /px, .+ inset$/, `a floating panel keeps its outer shadow at ${width}px`);
        if (!dark) assert.equal(style.fill, panels.page, `a floating panel stays white at ${width}px`);
        if (shots && width === 360) await capture(`project-floating-messages-360-${dark ? "dark" : "light"}`);
      }
    }
    await evaluate(`localStorage.removeItem(${JSON.stringify(key)})`);
    await draw(dark);
    await emulateInstalled();
    await verifyTopLine("no panel");
    await clickKind("folder");
    await wait(`${node(".cb-reader")}?.style.getPropertyValue('--cb-reader-left') === '400px'`);
    await verifyTopLine("tree only");
    await clickKind('.cb-file-card [aria-label="Close"]');
    await send("Emulation.setEmulatedMedia", { features: [] });
    await wait(`!${node('.cb-file-sheet .cb-file-card')}`);
    const middle = async (selector, state) => {
      const card = node(selector);
      await wait(`${card}?.getAnimations().length`);
      await evaluate(`(() => {
        for (const animation of ${card}.getAnimations()) {
          animation.pause();
          animation.currentTime = animation.effect.getTiming().duration * .16;
        }
      })()`);
      await verifyTopLine(state, true);
      if (shots) await capture(`project-junction-${state}-${dark ? "dark" : "light"}`);
      await evaluate(`${card}.getAnimations().forEach(animation => animation.finish())`);
    };
    await clickKind("folder");
    await middle('.cb-file-sheet:not(.cb-sheet-exit) .cb-file-card', "entrance");
    await clickKind('.cb-file-card [aria-label="Close"]');
    await middle('.cb-file-sheet.cb-sheet-exit .cb-file-card', "exit");
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  }
  await send("Emulation.setEmulatedMedia", { features: [] });
  console.log("Chromium: project links and previews still work; Markdown measures match the stream");
  await verifyFileNavigation({ evaluate, send, shots, capture }, { clickKind, harness, node, root, row, wait, draw, key, rootPath });
  await reduced(false);
}

async function verifyFileTreeMotion({ evaluate, send, shots, capture }, { harness, node, root, row, wait, draw, key, trigger, reduced }) {
  const live = node(".cb-file-sheet:not(.cb-sheet-exit) .cb-file-card");
  const leaving = node(".cb-file-sheet.cb-sheet-exit .cb-file-card");
  const press = selector => evaluate(`${selector}.click()`);
  const sample = (target, fraction) => evaluate(`(() => {
    const card = ${target};
    const motion = card?.getAnimations()[0];
    if (motion) { motion.pause(); motion.currentTime = motion.effect.getTiming().duration * ${fraction}; }
    const css = card && getComputedStyle(card);
    return { duration: motion?.effect.getTiming().duration, x: css?.transform && new DOMMatrix(css.transform).m41 };
  })()`);
  const finish = target => evaluate(`${target}.getAnimations().forEach(motion => motion.finish())`);
  for (const width of [1470, 360]) for (const dark of [false, true]) {
    const name = `project-tree-motion-${width}-${dark ? "dark" : "light"}`;
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`localStorage.removeItem(${JSON.stringify(key)})`);
    await draw(dark);
    await press(trigger);
    await wait(node(row("docs")));
    const start = await sample(live, 0);
    assert.equal(start.duration, 320, "the tree uses the side-sheet entrance time");
    assert.ok(start.x <= -300, "the tree starts off the left edge");
    if (shots) await capture(`${name}-open-start`);
    const mid = await sample(live, .16);
    assert.ok(mid.x > start.x && mid.x < 0);
    if (shots) await capture(`${name}-open-middle`);
    await finish(live);
    assert.equal((await sample(live, 1)).x, 0);
    if (shots) await capture(`${name}-open-end`);
    await evaluate(`${node(row("docs"))}.focus()`);
    await harness("key", "Escape");
    assert.deepEqual(await sample(leaving, 0), { duration: 180, x: 0 });
    if (shots) await capture(`${name}-close-start`);
    assert.ok(await evaluate(`(() => {
      const exit = ${leaving}.parentElement;
      const active = ${root}.activeElement;
      return exit.inert && exit.getAttribute('aria-hidden') === 'true' && !exit.querySelector('[id], [role]') && !exit.contains(active) && active !== ${trigger};
    })()`), "the exit is inert and keeps no focus; a trigger the keyboard did not reach does not take it");
    const exit = await sample(leaving, .16);
    assert.ok(exit.x < 0);
    if (shots) await capture(`${name}-close-middle`);
    await press(trigger);
    assert.ok(Math.abs((await sample(live, 0)).x - exit.x) <= 1 && !await evaluate(`!!${leaving}`), "reopening starts at the current position");
    await finish(live);
    await press(trigger);
    await finish(leaving);
    await wait(`!${live} && !${leaving}`);
    if (shots) await capture(`${name}-close-end`);
    await press(trigger);
    await draw(dark);
    await wait(node(row("docs")));
    assert.deepEqual(await sample(live, 0), { x: 0 }, "restoring a saved open tree does not slide in");
    await reduced(true);
    await press(trigger);
    assert.ok(!await evaluate(`!!${leaving}`), "reduced motion does not slide out");
    await press(trigger);
    const fade = await sample(live, 0);
    assert.ok(fade.duration < 320 && fade.x === 0, "the reduced entrance fades without moving");
    await finish(live);
    await reduced(false);
  }
  console.log("Chromium: the project tree enters and leaves on the left, reopens in place, and restores focus");
}

async function verifyFileNavigation({ evaluate, send, shots, capture }, { clickKind, harness, node, root, row, wait, draw, key, rootPath }) {
  const change = (id, path, status) => ["add", id, "main", null, { id, k: "tool", p: {
    name: "edit", status, meta: ["+120"], collapsible: true, collapsed: true,
  }, c: [{ id: `${id}.diff`, k: "diff", p: { path, hunks: [
    { oldStart: 1, newStart: 1, lines: Array.from({ length: 60 }, (_, i) => `+first change ${i}`) },
    { oldStart: 90, newStart: 150, lines: Array.from({ length: 60 }, (_, i) => `+second change ${i}`) },
  ] } }] }];
  const recorded = scrollFrame(2, [change("inside", `${rootPath}/docs/README.md`, "done"),
    change("outside", "/elsewhere/notes.txt", "done"), change("ongoing", "notes.txt", "running")]);
  const apply = record => evaluate(`kind.accept(${JSON.stringify(record)})`);
  const button = name => `button[aria-label=${JSON.stringify(name)}]`;
  const viewer = name => `.cb-file-viewer ${button(name)}`;
  const diff = node(".cb-changes-diff");
  const fullFile = button("Open full file: docs/README.md");
  const click = selector => evaluate(`${node(selector)}.click()`);
  const previous = viewer("Previous file"), next = viewer("Next file");
  for (const [width, dark] of [[1100, false], [1100, true], [360, false]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`localStorage.removeItem(${JSON.stringify(key)})`);
    await draw(dark);
    await apply(recorded);
    await wait(node(".cb-changes-stat"));
    await click(".cb-changes-stat");
    await wait(node('.cb-changes-file[title="/elsewhere/notes.txt"]'));
    await click('.cb-changes-file[title="/elsewhere/notes.txt"]');
    assert.equal(await evaluate(`!!${node(".cb-changes-open-file")}`), false);
    await click(`.cb-changes-file[title="${rootPath}/docs/README.md"]`);
    await click(button("Two columns"));
    await click(button("Next change"));
    await evaluate(`${diff}.scrollTop += 20`);
    const top = await evaluate(`${diff}.scrollTop`);
    assert.ok(top > 0);
    await evaluate(`${node(fullFile)}.focus()`);
    await harness("key", "Enter");
    await wait(`${node(".cb-file-viewer h1")}?.textContent === 'Paper Kite'`);
    assert.match(await evaluate(`${node(".cb-file-details")}.textContent`), /^\d+ lines · UTF-8$/);
    assert.ok(await evaluate(`${node(previous)}.disabled && ${node(next)}.disabled`));
    await harness("key", "Escape");
    await wait(`${root}.activeElement === ${node(fullFile)}`);
    assert.equal(await evaluate(`${diff}.scrollTop`), top);
    assert.equal(await evaluate(`${node(".cb-changes-count")}.textContent`), "2/2");
    assert.equal(await evaluate(`${node(button("Two columns"))}.getAttribute('aria-pressed')`), "true");
    await harness("key", "Enter");
    await wait(node(".cb-file-viewer h1"));
    await click(viewer("Show folder: docs"));
    await wait(`!${diff} && !${node(".cb-file-viewer")} && ${root}.activeElement === ${node(row("docs"))}`);
    await harness("key", "Escape");
    await clickKind('.cb-file-link[title="build.rs:12"]');
    await wait(`${node(".cb-file-viewer .cb-ln.mk .cb-gut")}?.textContent === '12'`);
    await click(previous);
    await wait(`${node(".cb-file-viewer h1")}?.textContent === 'Paper Kite' && !${node(next)}.disabled`);
    assert.ok(await evaluate(`(() => {
      const header = ${node(".cb-file-header")};
      const box = header.getBoundingClientRect();
      return [...header.querySelectorAll('button')].every(b => b.getBoundingClientRect().right <= box.right);
    })()`), "all file header controls fit");
    await click(next);
    await wait(`${node(".cb-file-viewer .cb-ln.mk .cb-gut")}?.textContent === '12'`);
    await click(previous);
    await wait(node(".cb-file-viewer h1"));
    if (shots) await capture(`project-viewer-history-${width}-${dark ? "dark" : "light"}`);
    await click(viewer("Show folder: docs"));
    await wait(`!${node(".cb-file-viewer")} && ${root}.activeElement === ${node(row("docs"))} && ${node(row("README.md"))}?.querySelector('.cb-file-changed')`);
    assert.equal(await evaluate(`${node(row("notes.txt"))}.hasAttribute('aria-label')`), false);
    await apply(scrollFrame(3, [["set", "ongoing", { status: "done" }]]));
    await wait(`${node(row("notes.txt"))}?.getAttribute('aria-label') === 'notes.txt, recorded changes'`);
    await apply(scrollFrame(4, [["del", "ongoing"]]));
    await wait(`!${node(row("notes.txt"))}?.hasAttribute('aria-label')`);
    if (shots) await capture(`project-files-marked-${width}-${dark ? "dark" : "light"}`);
    await wait(`${node(".cb-file-card")}?.getAnimations().length === 0`);
    await clickKind(row("manual.md"));
    await wait(`${node(".cb-file-viewer h2")}?.textContent === 'manual.md' && ${node(next)}.disabled`);
    await wait(node(".cb-file-viewer h1"));
    await evaluate(`${node('.cb-file-actions button[aria-label="Edit"]')}.click()`);
    await wait(`${root}.activeElement === ${node(".cb-file-editor textarea")}`);
    await send("Input.insertText", { text: "unsaved" });
    await click(previous);
    const question = node(".cb-file-question");
    await wait(question);
    const answer = label => evaluate(`[...${question}.querySelectorAll('.cb-btn-label')].find(b => b.textContent === ${JSON.stringify(label)}).click()`);
    await answer("Cancel");
    await wait(`!${question} && ${node(".cb-file-viewer h2")}.textContent === 'manual.md' && ${node(next)}.disabled`);
    await click(previous);
    await wait(question);
    await answer("Don't save");
    await wait(`${node(".cb-file-viewer h2")}?.textContent === 'README.md'`);
    await harness("key", "Escape");
  }
  console.log("Chromium: full source returns to the same diff; file history, folder reveal and recorded marks work");
}

// Editing a project file: the text area, its keys, saving, the questions before unsaved changes are left, and a
// file that changed on disk.
async function verifyFileEditing({ evaluate, send, shots, capture }, { clickKind, harness, node, root, row, wait, draw, reduced }) {
  const bothSizes = shotSizes({ send, shots, capture });
  const area = node(".cb-file-editor textarea");
  const editButton = node('.cb-file-viewer button[aria-label="Edit"]');
  const question = node(".cb-file-question");
  const answer = label => evaluate(`[...${question}.querySelectorAll('.cb-btn-label')].find(b => b.textContent === ${JSON.stringify(label)}).click()`);
  // Each choice's name, then the name of the one with the focus; ⏎ shows only on Save while it has the focus.
  const choices = () => evaluate(`(() => {
    const name = b => b.querySelector('.cb-btn-label').textContent, all = [...${question}.querySelectorAll('button')];
    const enter = all.filter(b => { const key = b.querySelector('.cb-kbd'); return key?.textContent === '⏎' && getComputedStyle(key).visibility === 'visible'; });
    return [all.map(name), name(${focused}), enter.map(name)];
  })()`);
  const focused = `${root}.activeElement`;
  const lastSave = () => evaluate("projectSaves.at(-1)");
  const typeAtEnd = async text => {
    await evaluate(`(() => { const a = ${area}; a.focus(); a.setSelectionRange(a.value.length, a.value.length); })()`);
    await send("Input.insertText", { text });
  };
  const openFile = async name => {
    if (!await evaluate(`!!${node(".cb-file-card")}`)) await clickKind("folder");
    await wait(node(row(name)));
    await clickKind(row(name));
    await wait(`${node(".cb-file-viewer .cb-ln")} || ${node(".cb-file-viewer h1")}`);
  };
  const edit = async () => {
    await evaluate(`${editButton}.focus()`);
    await harness("key", "Enter");
    await wait(`${focused} === ${area}`);
  };
  for (const dark of [false, true]) {
    const name = `1100-${dark ? "dark" : "light"}`;
    await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`projectDisk['notes.txt'] = 'one\\r\\ntwo\\r\\n'; projectVersions = {}; projectSaves.length = 0`);
    await draw(dark);
    await evaluate("projectVersions['notes.txt'] = undefined");
    await openFile("notes.txt");
    assert.equal(await evaluate(`!!${editButton}`), false,
      "a file without a version from the server opens read-only");
    if (shots) await capture(`project-file-older-server-${name}`);
    await harness("key", "Escape");
    await wait(`!${node(".cb-file-viewer")}`);
    await evaluate("delete projectVersions['notes.txt']");
    await openFile("notes.txt");
    await edit();
    // CRLF is shown as lines; numbers sit beside them and do not wrap.
    assert.deepEqual(await evaluate(`[${area}.value, ${node(".cb-file-gutter")}.textContent, ${area}.getAttribute('wrap')]`), ["one\ntwo\n", "1\n2\n3", "off"]);
    assert.equal(await evaluate(`!!${node(".cb-file-dirty")}`), false, "an unchanged file is not marked");
    await harness("key", "Meta+s");
    assert.equal(await evaluate("projectSaves.length"), 0, "an unchanged file is not saved");
    await typeAtEnd("three");
    await harness("key", "Tab");
    await send("Input.insertText", { text: "x" });
    assert.equal(await evaluate(`${area}.value`), "one\ntwo\nthree    x", "Tab indents with the file's own indent and keeps the focus");
    await wait(`${node(".cb-file-dirty")}?.getAttribute('aria-label') === 'Unsaved changes'`);
    if (shots) await capture(`project-file-edited-${name}`);
    await harness("key", "Meta+s");
    await wait("projectSaves.length === 1");
    assert.deepEqual(await lastSave(), { path: "notes.txt", base: "v0", text: "one\r\ntwo\r\nthree    x" }, "the save gives back CRLF");
    await wait(`!${node(".cb-file-dirty")}`);
    assert.equal(await evaluate(`${focused} === ${area}`), true);

    // Esc leaves the field; a second Esc asks before the edits are left.
    await typeAtEnd("!");
    await harness("key", "Escape");
    assert.equal(await evaluate(`${focused}?.tagName`), "H2");
    assert.equal(await evaluate(`(() => { const e = new Event('beforeunload', { cancelable: true }); dispatchEvent(e); return e.defaultPrevented; })()`), true,
      "the tab asks before it closes with unsaved changes");
    await harness("key", "Escape");
    await wait(`${question}?.querySelector('h2')?.textContent === 'Save changes?'`);
    assert.deepEqual(await evaluate(`[...${question}.children].slice(1, 3).map(el => el.textContent)`), ["notes.txt", "The file has changes that are not saved."]);
    assert.deepEqual(await choices(), [["Save", "Don't save", "Cancel"], "Save", ["Save"]]);
    const boxes = () => evaluate(`[${question}, ...${question}.querySelectorAll('button')].map(el => { const r = el.getBoundingClientRect(); return [r.left, r.right, r.top]; })`);
    const before = await boxes();
    assert.equal(before[0][1] - before[0][0], 480, "the dialogs' card width");
    assert.ok(Math.abs(before[0][1] - before[3][1] - 24) <= 1.5 && before[1][2] === before[3][2], `Cancel is at the right of one row: ${JSON.stringify(before)}`);
    await bothSizes("project-file-save-question", 1100, dark);
    await harness("key", "Tab");
    assert.deepEqual((await choices()).slice(1), ["Don't save", []]);
    assert.deepEqual(await boxes(), before, "the buttons keep their places when the focus moves");
    // On a phone a long path wraps, so the file's name stays in view.
    await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 700, deviceScaleFactor: 1, mobile: false });
    assert.ok(await evaluate(`(async () => {
      const card = ${question}, path = card.querySelector('.cb-file-question-path'), short = path.textContent;
      path.textContent = 'packages/workshop/reports/2026/december/weekly-summary/templates/preview-heading.ts';
      await new Promise(r => requestAnimationFrame(r));
      const box = card.getBoundingClientRect(), fits = path.scrollWidth <= path.clientWidth && card.scrollHeight <= card.clientHeight + 1 && box.left >= 0 && box.right <= 390;
      path.textContent = short;
      return fits;
    })()`), "a long path fits the card at 390 px");
    const heights = () => evaluate(`[...${question}.querySelectorAll('button')].map(b => b.getBoundingClientRect().height)`);
    assert.deepEqual(await heights(), [36, 36, 36], "a phone's buttons are easy to touch");
    await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
    await harness("key", "Escape"); // Cancel: the viewer and the edits stay.
    await wait(`!${question} && !!${node(".cb-file-viewer")} && !!${node(".cb-file-dirty")}`);

    // A member wrote the file: a bar above the text says so, as Tern does, and the focus stays in the text.
    const bar = node(".cb-file-notice");
    const click = label => evaluate(`[...${bar}.querySelectorAll('button')].find(b => b.textContent === ${JSON.stringify(label)}).click()`);
    await evaluate(`projectDisk['notes.txt'] = 'member\\n'; projectVersions['notes.txt'] = 'v9'; ${area}.focus()`);
    await harness("key", "Meta+s");
    await wait(`${bar}?.textContent.startsWith('This file changed on diskKeep your text, or load the version on disk.')`);
    assert.deepEqual(await evaluate(`[${bar}.getAttribute('role'), !!${bar}.querySelector('svg'), [...${bar}.querySelectorAll('button')].map(b => b.textContent), ${focused} === ${area}, !!${question}]`),
      ["alert", true, ["Keep mine", "Use disk version"], true, false]);
    await harness("key", "Meta+s");
    await wait("projectSaves.length === 3");
    assert.equal(await evaluate(`${root}.querySelectorAll('.cb-file-notice').length`), 1,"a second save keeps the one bar");
    await bothSizes("project-file-conflict", 1100, dark);
    await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 700, deviceScaleFactor: 1, mobile: false });
    await wait(`${bar}.scrollWidth <= ${bar}.clientWidth && [...${bar}.querySelectorAll('button')].every(b => b.getBoundingClientRect().right <= 390)`);
    await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
    // Closing asks; a save there that finds the file changed again keeps the viewer and the bar.
    await harness("key", "Escape");
    await harness("key", "Escape");
    await wait(question);
    await answer("Save");
    await wait(`projectSaves.length === 4 && !${question}`);
    await wait(`![...${node(".cb-file-viewer .cb-changes-bar")}.querySelectorAll('button')].some(b => b.textContent === 'Saving…')`);
    assert.deepEqual(await evaluate(`[!!${node(".cb-file-viewer")}, ${root}.querySelectorAll('.cb-file-notice').length]`), [true, 1]);
    await click("Keep mine");
    await wait("projectSaves.length === 5");
    assert.deepEqual(await lastSave(), { path: "notes.txt", base: "v9", text: "one\r\ntwo\r\nthree    x!" }, "Keep mine names the version on disk");
    await wait(`!${bar} && !${node(".cb-file-dirty")}`);

    // Use disk version drops the edits and reads the file again.
    await typeAtEnd("?");
    await evaluate(`projectVersions['notes.txt'] = 'v10'; projectDisk['notes.txt'] = 'theirs\\n'`);
    await harness("key", "Meta+s");
    await wait(bar);
    await click("Use disk version");
    await wait(`${area}?.value === 'theirs\\n' && !${node(".cb-file-dirty")} && !${bar}`);

    // A slow save: closing joins it rather than starting a second, and text typed meanwhile keeps the viewer open.
    const saving = `[...${node(".cb-file-viewer .cb-changes-bar")}.querySelectorAll('button')].some(b => b.textContent === 'Saving…')`;
    let saves = await evaluate("projectSaves.length");
    await typeAtEnd("held");
    await evaluate("saveGate = Promise.withResolvers()");
    await harness("key", "Meta+s");
    await wait(`projectSaves.length === ${saves + 1} && ${saving}`);
    await harness("key", "Escape");
    await harness("key", "Escape");
    await wait(question);
    await answer("Save");
    await wait(`!${question}`);
    await typeAtEnd(" more");
    await evaluate("saveGate.resolve(); saveGate = undefined");
    await wait(`!${saving}`);
    assert.deepEqual(await evaluate(`[projectSaves.length, projectDisk['notes.txt'], !!${node(".cb-file-viewer")}, !!${node(".cb-file-dirty")}, ${area}.value]`),
      [saves + 1, "theirs\nheld", true, true, "theirs\nheld more"], "the close waits for the one save and keeps what was typed after it");
    await harness("key", "Meta+s");
    await wait(`!${node(".cb-file-dirty")}`);

    // A reply lost after the save reached the disk: the viewer reads the file and does not write again.
    saves = await evaluate("projectSaves.length");
    const loads = await evaluate("projectLoads.length");
    await typeAtEnd("cut");
    await evaluate("cutSave = true");
    await harness("key", "Meta+s");
    await wait(`!${node(".cb-file-dirty")} && !${saving}`);
    assert.deepEqual(await evaluate(`[projectSaves.length, projectLoads.length, projectDisk['notes.txt'], !!${bar}]`),
      [saves + 1, loads + 1, "theirs\nheld morecut", false]);

    // Don't save closes without writing.
    await typeAtEnd("dropped");
    await harness("key", "Escape");
    await harness("key", "Escape");
    await wait(question);
    await answer("Don't save");
    await wait(`!${node(".cb-file-viewer")}`);
    assert.equal(await evaluate("projectDisk['notes.txt']"), "theirs\nheld morecut");
    assert.equal(await evaluate(`(() => { const e = new Event('beforeunload', { cancelable: true }); dispatchEvent(e); return e.defaultPrevented; })()`), false);

    // A refused save says why and keeps the edits; a file with both line ends is not edited.
    await openFile("locked.txt");
    await edit();
    await typeAtEnd("more");
    await harness("key", "Meta+s");
    await wait(`${bar}?.textContent === 'This file was not savedIt is read-only. Copy your changes, or allow writing to it.'`);
    assert.deepEqual(await evaluate(`[!!${node(".cb-file-dirty")}, ${bar}.getAttribute('role'), ${focused} === ${area}, !!${node(".cb-file-actions .cb-file-save-note")}]`), [true, "alert", true, false]);
    await bothSizes("project-file-save-failed", 1100, dark);
    // An unknown failure shows Collab's own words; a change on disk found by the next save takes the strip's place.
    await evaluate("saveError = new TypeError('Failed to fetch'); projectVersions['locked.txt'] = undefined");
    await harness("key", "Meta+s");
    await wait(`${bar}?.textContent === 'This file was not savedCheck the connection, then save again.file save · no reply'`);
    await evaluate("saveError = undefined; projectVersions['locked.txt'] = 'v7'; projectOpen = true");
    await harness("key", "Meta+s");
    await wait(`${bar}?.textContent.startsWith('This file changed on disk')`);
    assert.equal(await evaluate(`${root}.querySelectorAll('.cb-file-notice').length`), 1);
    await evaluate("projectOpen = false; delete projectVersions['locked.txt']");
    await harness("key", "Escape");
    await harness("key", "Escape");
    await wait(question);
    await answer("Don't save");
    await wait(`!${node(".cb-file-viewer")}`);
    // The connection ended for good: the text stays to copy, nothing is saved, and leaving the file leaves the page.
    await openFile("notes.txt");
    await edit();
    await typeAtEnd("kept");
    await evaluate("projectEnding.end()");
    await wait(`${bar}?.textContent.startsWith('Connection endedCopy your changes, then reconnect.')`);
    saves = await evaluate("projectSaves.length");
    await harness("key", "Meta+s");
    await harness("key", "Meta+a");
    assert.deepEqual(await evaluate(`[projectSaves.length, ${focused} === ${area}, ${area}.value.slice(${area}.selectionStart, ${area}.selectionEnd).endsWith('kept'),
      [...${node(".cb-file-viewer .cb-changes-bar")}.querySelectorAll('button')].find(b => b.textContent === 'Save').disabled]`), [saves, true, true, true]);
    await bothSizes("project-file-ended", 1100, dark);
    await click("Reconnect");
    await harness("key", "Escape");
    await harness("key", "Escape");
    await wait(question);
    assert.deepEqual([...await choices(), await evaluate("projectEnding.calls")], [["Don't save", "Cancel"], "Cancel", [], ["reconnect"]]);
    await bothSizes("project-file-ended-question", 1100, dark);
    await answer("Don't save");
    await wait(`!${node(".cb-file-viewer")} && projectEnding.calls.length === 2`);
    assert.deepEqual(await evaluate("[projectEnding.calls, projectSaves.length]"), [["reconnect", "leave"], saves]);
    await evaluate("projectEnding.reset()");

    await openFile("mixed.txt");
    assert.deepEqual(await evaluate(`[...${node(".cb-file-viewer .cb-file-actions")}.querySelectorAll('button, .cb-file-save-note')].map(el => el.textContent)`).then(list => list.filter(Boolean)),
      ["Mixed line endings: editing is off for this file."]);
    await harness("key", "Escape");
    await wait(`!${node(".cb-file-viewer")}`);
  }
  // The existing lexer is line-local, in both Source and Edit. Start a block comment above the viewport.
  const paint = node(".cb-file-colors");
  for (const dark of [false, true]) {
    await draw(dark);
    await evaluate(String.raw`(() => {
      window.colorLine = '\t' + ' '.repeat(496) + 'let visible = 42;';
      window.colorPrefix = '/* Start a block comment\n' + 'one line\n'.repeat(4998);
      projectDisk['colors.rs'] = colorPrefix + colorLine + '\n*/\n' + 'tail\n'.repeat(40);
    })()`);
    await openFile("colors.rs");
    // Page forward to Source line 5000, then read the actual theme color.
    for (let i = 0; i < 9; i++) {
      await evaluate(`${node(".cb-file-pages button:last-child")}.click()`);
      await wait(`${node(".cb-file-pages span")}?.textContent.startsWith('${(i + 1) * 500 + 1}–')`);
    }
    const sourceKeyword = node(".cb-file-viewer .cb-code .tk-keyword");
    const color = await evaluate(`getComputedStyle(${sourceKeyword}).color`);
    await edit();
    const keyword = node(".cb-file-colors .tk-keyword");
    await evaluate(`(() => {
      const a = ${area}; a.closest('.cb-file-editor').style.zoom = 1.1;
      a.scrollTop = 4996 * parseFloat(getComputedStyle(a).lineHeight); a.scrollLeft = a.scrollWidth;
    })()`);
    await wait(`${keyword}?.textContent === 'let'`);
    assert.equal(await evaluate(`getComputedStyle(${keyword}).color`), color);
    assert.equal(await evaluate(`${paint}.getAttribute('aria-hidden')`), "true");
    const point = await evaluate(`(() => {
      const token = ${keyword}.getBoundingClientRect(), a = ${area}.getBoundingClientRect();
      return { x: token.left + token.width / 3, y: token.top + token.height / 2,
        inside: token.left >= a.left && token.right <= a.right && token.top >= a.top && token.bottom <= a.bottom };
    })()`);
    assert.ok(point.inside, `line 5000, column 500 at 110%: ${JSON.stringify(point)}`);
    await send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", clickCount: 1, x: point.x, y: point.y });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, x: point.x, y: point.y });
    assert.equal(await evaluate(`${area}.selectionStart - colorPrefix.length`), 498, "the native caret lands after the first letter of let");
    if (shots) await capture(`project-file-colors-${dark ? "dark" : "light"}`);
    await evaluate(`${area}.setSelectionRange(colorPrefix.length + colorLine.length, colorPrefix.length + colorLine.length)`);
    await send("Input.insertText", { text: " const flag = true;" });
    await wait(`${node(".cb-file-colors .tk-constant")}?.textContent === 'true'`);
    await harness("key", "Meta+z");
    await wait(`${area}.value === projectDisk['colors.rs'] && !${node(".cb-file-dirty")}`);
    if (!dark) {
      await harness("preedit", "日本");
      await wait(`!${paint} && ${area}.value.includes('日本')`);
      await harness("preedit", "");
      await wait(`${paint} && ${area}.value === projectDisk['colors.rs']`);
      await send("Emulation.setEmulatedMedia", { features: [{ name: "forced-colors", value: "active" }, { name: "prefers-reduced-motion", value: "reduce" }] });
      await wait(`getComputedStyle(${paint}).visibility === 'hidden' && getComputedStyle(${area}).color !== 'rgba(0, 0, 0, 0)'`);
      await reduced(true);
    }
    await harness("key", "Escape");
    await harness("key", "Escape");
    await wait(`!${node(".cb-file-viewer")}`);
  }
  const webSource = '<!-- note\ncontinues -->\n<div title="&amp;">Open</div>\n<style>.x { color: red; }</style>\n<script>let n = 7; window.sourceRan = true;</script>';
  const sourceFiles = {
    "index.HTML": [webSource, "keyword", "let"],
    "main.css": [".x { color: red; }", "type", "color"],
    "config.toml": ['title = "Paper Kite"', "string", '"Paper Kite"'],
    "config.yml": ["enabled: true", "constant", "true"],
    "Dockerfile": ["FROM alpine:3.21", "keyword", "FROM"],
  };
  for (const dark of [false, true]) {
    await evaluate(`Object.assign(projectDisk, ${JSON.stringify(Object.fromEntries(Object.entries(sourceFiles).map(([name, [value]]) => [name, value])))})`);
    await draw(dark);
    for (const [name, [value, color, word]] of Object.entries(sourceFiles)) {
      await openFile(name);
      const found = (scope, token, text) => `[...${root}.querySelectorAll('${scope} .tk-${token}')].some(el => el.textContent === ${JSON.stringify(text)})`;
      await wait(found(".cb-file-viewer", color, word));
      assert.equal(await evaluate(`[...${root}.querySelectorAll('.cb-file-viewer .cb-lt')].map(el => el.textContent).join('\\n')`), value);
      if (shots) await capture(`project-source-${name}-${dark ? "dark" : "light"}`);
      if (name === "index.HTML") {
        assert.equal(await evaluate("window.sourceRan"), undefined, "project HTML is shown as text, never run");
        await wait(found(".cb-file-viewer", "type", "color"));
        await edit();
        await wait(found(".cb-file-colors", "keyword", "let"));
        await typeAtEnd("\n<!-- changed -->");
        await wait(found(".cb-file-colors", "comment", "<!-- changed -->"));
        if (shots) await capture(`project-source-html-edit-${dark ? "dark" : "light"}`);
        await harness("key", "Meta+z");
        await wait(`${area}.value === ${JSON.stringify(value)} && !${node(".cb-file-dirty")}`);
        await harness("key", "Escape");
      }
      await harness("key", "Escape");
      await wait(`!${node(".cb-file-viewer")}`);
    }
  }
  // Keys in a 1 MB file: from the key to the next frame.
  await draw(false);
  await openFile("build.rs");
  await edit();
  await evaluate(`(() => { const a = ${area}; a.setSelectionRange(5000, 5000); window.keyTimes = [];
    a.addEventListener('keydown', () => { const t = performance.now(); requestAnimationFrame(() => setTimeout(() => keyTimes.push(performance.now() - t))); }); })()`);
  for (let i = 0; i < 40; i++) {
    await harness("type", "a");
    await evaluate("new Promise(r => requestAnimationFrame(() => setTimeout(r)))");
  }
  await wait("keyTimes.length === 40");
  const times = (await evaluate("keyTimes")).sort((a, b) => a - b);
  console.log(`Chromium: key to frame in a 1 MB file: median ${times[20].toFixed(1)} ms, max ${times.at(-1).toFixed(1)} ms (40 keys)`);
  // Only the numbers in view are drawn, each beside its line.
  await evaluate(`(() => { const a = ${area}; a.scrollTop = 1000; a.dispatchEvent(new Event('scroll')); })()`);
  await wait(`${node(".cb-file-gutter > div")}.textContent.startsWith('48\\n')`);
  const aligned = await evaluate(`(() => {
    const a = ${area}, numbers = ${node(".cb-file-gutter > div")}, css = getComputedStyle(a), line = parseFloat(css.lineHeight);
    // Line 48's top in the text area, and the top of the number 48.
    const text = a.getBoundingClientRect().top + parseFloat(css.paddingTop) + 47 * line - a.scrollTop;
    return { drawn: numbers.textContent.split('\\n').length, offset: Math.abs(numbers.getBoundingClientRect().top - text) };
  })()`);
  assert.ok(aligned.drawn < 40 && aligned.offset < 1, JSON.stringify(aligned));
  await harness("key", "Escape");
  await harness("key", "Escape");
  await wait(question);
  await answer("Don't save");
  await wait(`!${node(".cb-file-viewer")}`);
  console.log("Chromium: a project file is edited and saved; unsaved changes and a changed file ask first");
}
