import assert from "node:assert/strict";
import { readJsonl } from "./kind-browser.mjs";
import { scrollScene } from "./scroll-scene.mjs";

export async function verifyProjectFiles({ evaluate, send, shots, capture }, { clickKind, harness }) {
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const node = selector => `${root}.querySelector(${JSON.stringify(selector)})`;
  const row = name => `.sf-file-row[title=${JSON.stringify(name)}]`;
  const wait = async assertion => assert.ok(await evaluate(`(async () => {
    for (let i = 0; i < 90; i++) {
      if (${assertion}) return true;
      await new Promise(r => requestAnimationFrame(r));
    }
    return false;
  })()`), assertion);
  const rootPath = "/home/member/workspaces/team/experiments/paper-kite", key = `project-files-test:${rootPath}`;
  const scene = scrollScene(80);
  scene[1].body.ops[0][4].c.push({ id: "file-note", k: "message", p: { author: "Member" }, c: [{ id: "file-prose", k: "md", p: {
    text: `Read \`${rootPath}/build.rs:612:4\`, docs/README.md and [this file](build.rs:12). Not \`/outside/build.rs\` or \`../build.rs\`.

Time 13:45, 2/3 tests, v0.9.60 and 1.5 ms. Open missing.txt or /tmp/preview.png.`,
  } }] }, { id: "file-tool", k: "tool", p: { name: "read", target: "build.rs:7-20,88-", targetKind: "path", status: "done" } });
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
    reader: true, imagePath: window.existingImage, roles: ${active ? "projectRoles" : "undefined"}, fileView: ${active ? "projectView" : "undefined"}
  })`);
  await evaluate(String.raw`(async () => {
    const { projectFolder } = await import('/src/tsp/kinds/files.tsx');
    const provider = {
      list(path, signal) {
        projectCalls.push('list:' + path);
        if (path === 'slow') return new Promise((_, reject) => signal.addEventListener('abort', () => {
          projectCalls.push('cancel:' + path); reject(signal.reason);
        }, { once: true }));
        return Promise.resolve(path === 'docs' ? { entries: [{ name: 'README.md' }, { name: 'manual.md' }], more: 0 }
          : { entries: [{ name: 'docs', dir: true }, { name: 'slow', dir: true }, { name: 'build.rs' },
            { name: 'empty.txt' }, { name: 'missing.txt' }], more: 6 });
      },
      async read(path) {
        projectCalls.push('read:' + path);
        if (path === 'missing.txt') throw new Error('Not found or not readable.');
        if (path === 'empty.txt') return '';
        if (path.endsWith('.md')) return '# Paper Kite\n\nA guide to the project.\n\n![Local](../art/logo.png)\n\n![Absolute](/outside.png)\n\n![Remote](https://example.invalid/tsp-test-load.png)\n\n![Outside](../../outside.png)';
        return '// Build the sample project.\n' + 'fn render() { println!("paper kite"); }\n'.repeat(1024 * 1024 / 39);
      },
      async image(path) { projectCalls.push('image:' + path); throw new Error('Fixture image'); }
    };
    window.projectCalls = [];
    window.existingImage = async path => { projectCalls.push('existing-image:' + path); throw new Error('Fixture image'); };
    window.projectRoles = { 'fixture.project-folder': projectFolder(provider, 'project-files-test') };
    window.projectView = { folder: 'folder', provider };
    localStorage.removeItem(${JSON.stringify(key)});
  })()`);
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
  await draw(false, false);
  assert.equal(await evaluate(`!!${node(".sf-file-link")}`), false);
  assert.ok(await evaluate(`${node('[data-id="file-prose"]')}.textContent.includes('docs/README.md')`));
  await clickKind("folder");
  assert.deepEqual(await evaluate("kindEvents.filter(event => event.ev === 'action')"), [{ ev: "action", sf: "scroll-scene", id: "folder", act: "copy" }]);
  assert.deepEqual(await evaluate("projectCalls"), []);
  for (const width of [1100, 360]) for (const dark of [false, true]) {
    const name = `${width}-${dark ? "dark" : "light"}`;
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`localStorage.removeItem(${JSON.stringify(key)}); projectCalls.length = 0`);
    await draw(dark);
    await wait(`(() => {
      const button = ${trigger}, icon = button.querySelector('svg').getBoundingClientRect();
      const rect = button.getBoundingClientRect();
      return !button.classList.contains('sf-drop') && button.tabIndex === 0 &&
        button.getAttribute('aria-label') === 'Project files' && icon.width > 0 &&
        icon.left >= rect.left && icon.right <= rect.right && rect.right <= ${width};
    })()`);
    if (shots) await capture(`project-folder-trigger-${name}`);
    const openLink = async (value, line) => {
      const selector = `.sf-file-link[title=${JSON.stringify(value)}]`;
      await evaluate(`${node(selector)}.focus()`);
      await harness("key", "Enter");
      await wait(`${node(".sf-file-viewer .sf-ln.mk .sf-gut")}?.textContent === '${line}'`);
      const visible = await evaluate(`(() => {
        const target = ${node(".sf-file-viewer .sf-ln.mk")}.getBoundingClientRect();
        const view = ${node(".sf-file-content")}.getBoundingClientRect();
        return target.top >= view.top && target.bottom <= view.bottom;
      })()`);
      assert.ok(visible, `${value} has put line ${line} inside the viewer`);
      if (shots && line === 612) await capture(`project-line-link-${name}`);
      await harness("key", "Escape");
      assert.equal(await evaluate(`${root}.activeElement === ${node(selector)}`), true);
    };
    assert.deepEqual(await evaluate(`[...${root}.querySelectorAll('.sf-file-link')].map(el => el.title)`),
      [`${rootPath}/build.rs:612:4`, "docs/README.md", "build.rs:12", "missing.txt", "build.rs:7-20,88-"]);
    await openLink(`${rootPath}/build.rs:612:4`, 612);
    await openLink("build.rs:12", 12);
    await openLink("build.rs:7-20,88-", 7);
    await clickKind('.sf-file-link[title="docs/README.md"]');
    await wait(`${node(".sf-file-viewer h1")}?.textContent === 'Paper Kite'`);
    await harness("key", "Escape");
    await clickKind('.sf-file-link[title="missing.txt"]');
    await wait(`${node(".sf-file-content [role=alert]")}?.textContent === 'Not found or not readable.'`);
    await harness("key", "Escape");
    await evaluate(`${node('.sf-path-image[title="/tmp/preview.png"]')}.focus()`);
    await harness("key", "Enter");
    await wait("projectCalls.includes('existing-image:/tmp/preview.png')");
    await harness("key", "Escape");
    await evaluate("projectCalls.length = 0");
    await clickKind("folder");
    await wait(node(row("docs")));
    assert.deepEqual(await evaluate("projectCalls"), ["list:"]);
    await evaluate(`${node(row("docs"))}.focus()`);
    await harness("key", "ArrowRight");
    await wait(node(row("README.md")));
    await harness("key", "ArrowRight");
    assert.equal(await evaluate(`${root}.activeElement.title`), "README.md");
    await harness("key", "ArrowLeft");
    assert.equal(await evaluate(`${root}.activeElement.title`), "docs");
    await harness("key", "Escape");
    await wait(`!${node(".sf-file-card")} && ${root}.activeElement === ${trigger}`);
    await harness("key", "Enter");
    await wait(node(row("README.md")));
    await evaluate(`${node(row("docs"))}.focus()`);
    const dims = await evaluate(`(() => {
      const p = ${node(".sf-file-card")}, box = p.getBoundingClientRect();
      return { left: box.left, right: box.right, spill: p.scrollWidth - p.clientWidth, notes: p.querySelector('.sf-file-note').textContent };
    })()`);
    assert.ok(dims.left < 24 && dims.right <= width && dims.spill <= 1, JSON.stringify(dims));
    assert.equal(dims.notes, "6 more");
    if (shots) await capture(`project-files-${name}`);
    await harness("key", "ArrowDown");
    await harness("key", "Enter");
    await wait(`${node(".sf-file-viewer h1")}?.textContent === 'Paper Kite'`);
    assert.equal(await evaluate(`${node(".sf-file-viewer")}.querySelectorAll('.sf-file-image').length`), 1);
    assert.deepEqual(await evaluate(`[...${node(".sf-file-viewer")}.querySelectorAll('.md-img-alt')].map(el => el.textContent.trim())`),
      ["▧ Absolute", "▧ Remote", "▧ Outside"]);
    if (shots) await capture(`project-markdown-${name}`);
    await clickKind(".sf-file-image");
    await wait("projectCalls.includes('image:art/logo.png')");
    await harness("key", "Escape");
    await clickKind(".sf-file-viewer .sf-changes-bar button:not([data-autofocus])");
    await wait(`${node(".sf-file-viewer .sf-ln")}?.textContent.includes('# Paper Kite')`);
    await harness("key", "Escape");
    assert.equal(await evaluate(`${root}.activeElement.title`), "README.md");
    await clickKind(row("build.rs"));
    await wait(`${node(".sf-file-viewer .sf-ln")}?.textContent.includes('Build the sample project')`);
    assert.equal(await evaluate(`${node(".sf-file-viewer")}.querySelectorAll('.sf-ln').length`), 500);
    if (shots) await capture(`project-code-${name}`);
    await clickKind(".sf-file-pages button:last-child");
    await wait(`${node(".sf-file-viewer .sf-gut")}?.textContent === '501'`);
    await harness("key", "Escape");
    await clickKind(row("empty.txt"));
    await wait(`${node(".sf-file-content")}?.textContent.includes('Empty file.')`);
    await harness("key", "Escape");
    await clickKind(row("missing.txt"));
    await wait(`${node(".sf-file-content [role=alert]")}?.textContent === 'Not found or not readable.'`);
    await harness("key", "Escape");
    await draw(dark); // Restore the panel and nested folder from storage, as on reload.
    await wait(node(row("README.md")));
    await clickKind('.sf-file-card [aria-label="Refresh folders"]');
    await wait("projectCalls.filter(call => call === 'list:docs').length === 4");
    await clickKind(row("slow"));
    await wait("projectCalls.includes('list:slow')");
    await clickKind('.sf-file-card [aria-label="Close project files"]');
    await wait("projectCalls.includes('cancel:slow')");
    assert.equal(await evaluate(`!!${node(".sf-file-card")}`), false);
    assert.deepEqual(await evaluate("kindEvents.filter(event => event.ev === 'action' || event.k !== undefined)"), []);
  }
  console.log("Chromium: project links open the same viewer as the tree, jump to source lines and restore focus; old image previews and providerless text stay intact");
}
