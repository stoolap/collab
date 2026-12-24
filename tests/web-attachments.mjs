import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export async function verifyAttachments({ url, root, dir, group, send, dom, key, click, until, shot, post, ask, read }) {
  const mainId = "dock.line.ed", replyId = "layer.inbox.foot", answerId = "dock.question.body.other";
  const field = id => `${root}?.querySelector('[data-id="${id}"]')`;
  const text = id => dom(`${field(id)}?.querySelector('.cb-ed-text')?.textContent ?? ''`);
  const attached = id => until(`image in ${id}`, async () => (await text(id)).includes("[image image.png"));
  // Each upload is `attachments/<24 hex>/image.<kind>`; the mark shows only `image.png`, so the paths come from the posts.
  const saved = /[a-f0-9]{24}\/image\.(?:png|jpeg)/g;
  const posted = () => [...read().matchAll(/([a-f0-9]{24}\/image\.(?:png|jpeg)) \(open it with Read\)/g)].map(match => match[1]);
  const file = path => readFileSync(join(group, "attachments", path));
  const fromBase64 = url => Buffer.from(url.split(",")[1], "base64");
  const drawn = label => dom(`(() => {
    const canvas = document.createElement('canvas'); canvas.width = 320; canvas.height = 180;
    const ctx = canvas.getContext('2d'); ctx.fillStyle = 'white'; ctx.fillRect(0,0,320,180);
    ctx.fillStyle = 'black'; ctx.font = '24px sans-serif'; ctx.fillText(${JSON.stringify(label)}, 16, 65);
    return canvas.toDataURL();
  })()`);
  const uri = await drawn("Attachment fixture");
  const original = fromBase64(uri), second = fromBase64(await drawn("Second fixture")), third = fromBase64(await drawn("Third fixture"));
  const fixture = join(dir, "fixture.png"), invalid = join(dir, "broken.png");
  const secondFile = join(dir, "second.png"), thirdFile = join(dir, "third.png");
  writeFileSync(fixture, original);
  writeFileSync(invalid, original.subarray(0, 32));
  writeFileSync(secondFile, second);
  writeFileSync(thirdFile, third);
  await dom(`window.addEventListener('drop', event => {
    const target = event.composedPath().find(node => node.matches?.('.cb-editor[data-id]'));
    window.attachmentDrop = { files: event.dataTransfer.files.length, target: target?.dataset.id };
  }); null`);
  const drop = async (id, files, duringDrag) => {
    await dom("window.attachmentDrop = null");
    const point = () => dom(`(() => { const field = ${field(id)}; const r = field.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + 2 }; })()`);
    const data = { items: [], files, dragOperationsMask: 1 };
    await send("Input.dispatchDragEvent", { type: "dragEnter", ...await point(), data });
    await send("Input.dispatchDragEvent", { type: "dragOver", ...await point(), data });
    if (duringDrag) {
      assert(await dom(`${field(id)}.hasAttribute('data-file-drop')`));
      await duringDrag();
    }
    await send("Input.dispatchDragEvent", { type: "drop", ...await point(), data });
    const delivered = await until("Chromium delivers the drop", () => dom("window.attachmentDrop"));
    assert.deepEqual(delivered, { files: files.length, target: id });
  };
  const paste = async (id, flavor, content) => {
    await click(field(id));
    await send("Browser.grantPermissions", { origin: new URL(url).origin, permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"] });
    await dom(`(async () => {
      const image = new Blob([Uint8Array.from(atob(${JSON.stringify(original.toString("base64"))}), c => c.charCodeAt(0))], { type: 'image/png' });
      const type = ${JSON.stringify(flavor)};
      const extra = new Blob([${JSON.stringify(content)}], { type });
      await navigator.clipboard.write([new ClipboardItem({ 'image/png': image, [type]: extra })]);
    })()`);
    await dom(`window.pastedBytes = new Promise(resolve => ${root}.addEventListener('paste', event => {
      const types = Array.from(event.clipboardData.types), image = event.clipboardData.files[0];
      if (!image) return resolve({ types });
      const reader = new FileReader(); reader.onload = () => resolve({ types, uri: reader.result });
      reader.readAsDataURL(image);
    }, { capture: true, once: true })); null`);
    for (const type of ["rawKeyDown", "keyUp"]) {
      await send("Input.dispatchKeyEvent", { type, key: "v", code: "KeyV", windowsVirtualKeyCode: 86, modifiers: 2 });
    }
    const { types, uri } = await dom("window.pastedBytes");
    assert(types.includes(flavor), `Clipboard has its ${flavor} flavor`);
    assert(uri, "Clipboard also has its image");
    return fromBase64(uri);
  };
  const dimensions = (width, height) => send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  const theme = value => send("Emulation.setEmulatedMedia", { features: value ? [{ name: "prefers-color-scheme", value }] : [] });
  const notice = () => dom("document.querySelector('#notice').textContent");

  await dimensions(360, 740);
  await theme("light");
  // Slow only the attachment POST. Leave the WebSocket and its repaints untouched.
  await send("Network.emulateNetworkConditionsByRule", { offline: false, matchedNetworkConditions: [{
    urlPattern: `${new URL(url).origin}/attachment`, latency: 250, downloadThroughput: -1, uploadThroughput: -1,
  }] });
  await paste(mainId, "text/plain", "Mixed clipboard text");
  await until("plain text takes priority over the image", async () => (await text(mainId)) === "Mixed clipboard text");
  for (const type of ["rawKeyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "a", code: "KeyA", windowsVirtualKeyCode: 65, modifiers: 2 });
  await key("Backspace", 8);
  await until("clipboard text removed", async () => !(await text(mainId)).includes("Mixed clipboard text"));
  await click(field(mainId));
  await send("Input.insertText", { text: "@cam Main attachment message " });
  await until("draft before dropping images", async () => (await text(mainId)).includes("Main attachment message"));
  // A long draft raises the dock. One insert is a key per character, more than the program's
  // queue holds at once: the whole draft arrives and the connection stays.
  const dockHeight = () => dom(`${root}.querySelector('.cb-dock').getBoundingClientRect().height`);
  const shortDock = await dockHeight();
  const long = "with a long draft that wraps over several lines on a narrow screen ";
  await send("Input.insertText", { text: long });
  await until("the long draft", async () => (await text(mainId)).endsWith(long));
  // The page draws the keys ahead; the program's frames come after them.
  await new Promise(resolve => setTimeout(resolve, 500));
  assert((await text(mainId)).endsWith(long), "the program kept the whole long draft");
  assert(await dom("document.querySelector('#status').offsetParent === null"), "the page is still connected");
  assert((await dockHeight()) > shortDock + 20, "the long draft raises the dock");
  const dark = () => until("dark attachment view", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === 'dark'`));
  await drop(mainId, [fixture, invalid, secondFile], async () => {
    await shot("attachment-drag-light");
    await theme("dark");
    await dark();
    await shot("attachment-drag-dark");
    await theme("light");
    await until("light attachment view", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === 'light'`));
  });
  await key("Enter", 13);
  assert.match(await notice(), /Wait for the image to finish uploading/);
  assert(!read().includes("Main attachment message"));
  const draft = await until("two accepted images with a rejected image between them", async () => {
    const value = await text(mainId);
    return value.match(/\[image image\.png(?: #\d+)?\]/g)?.length === 2 && value;
  }).catch(async error => {
    throw new Error(`${error.message}; draft ${JSON.stringify(await text(mainId))}; notice ${await dom("document.querySelector('#notice').textContent")}`);
  });
  assert.match(await notice(), /broken\.png: Could not decode/);
  // The notice stays above the dock: the composer, Send and Stop remain uncovered.
  const noticeClear = () => dom(`(() => {
    const note = document.querySelector('#notice').getBoundingClientRect();
    const dock = ${root}.querySelector('.cb-dock').getBoundingClientRect();
    return !document.querySelector('#notice').hidden && note.top >= 0 && note.bottom <= dock.top;
  })()`);
  // The notice moves before the next paint; a check in the same frame as the draft's new line would see the old place.
  await until("notice stays above the dock at 360px", noticeClear, 1000).catch(async error => {
    throw new Error(`${error.message}: ${await dom(`JSON.stringify({ note: document.querySelector('#notice').getBoundingClientRect(),
      docks: [...${root}.querySelectorAll('.cb-dock')].map(dock => dock.getBoundingClientRect()), height: innerHeight })`)}`);
  });
  await shot("attachment-two-and-reject-light");
  await theme("dark");
  await dark();
  await shot("attachment-two-and-reject-dark");
  await dimensions(1100, 700);
  await until("notice stays above the dock at 1100px", noticeClear);
  await shot("attachment-two-and-reject-dark-1100");
  await theme("light");
  await until("light 1100 attachments", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === 'light'`));
  await shot("attachment-two-and-reject-light-1100");
  await dimensions(360, 740);
  await theme("dark");
  await dark();
  await until("refusal notice expires", () => dom("document.querySelector('#notice').hidden"));
  await shot("attachment-two-dark");
  await theme("light");
  await until("light attachments", () => dom(`${root}.querySelector('.cb-surface').dataset.theme === 'light'`));
  await shot("attachment-two-light");
  assert.match(draft, /\[image image\.png\] \[image image\.png #2\] $/, "two image marks stay apart");
  // Two different images share a name. Deleting the second mark and adding a third image sends the first and third files.
  const kept = draft.slice(0, draft.indexOf("[image image.png #2]"));
  for (let left = draft.length - kept.length; left > 0 && await text(mainId) !== kept; left--) {
    const before = await text(mainId);
    await key("Backspace", 8);
    await until("one character deleted", async () => (await text(mainId)) !== before);
  }
  assert.equal(await text(mainId), kept);
  await drop(mainId, [thirdFile]);
  // The deleted mark took its image with it, so its number is free again.
  await until("the third image takes the free mark", async () => (await text(mainId)) === draft);
  const before = new Set(posted());
  await key("Enter", 13);
  const names = await until("posted attachment paths", () => {
    const fresh = posted().filter(path => !before.has(path));
    return read().includes("Main attachment message") && fresh.length === 2 && fresh;
  });
  assert.equal(new Set(names).size, 2);
  assert.deepEqual(names.map(file), [original, third]);

  await dimensions(1120, 700);
  await theme();
  post("@robin Attachment reply fixture");
  const inbox = `${root}?.querySelector('[data-id="layer.inbox"]')`;
  await click(`${root}.querySelector('[data-id="dock.line.bar.extras.unread"]')`);
  const row = `[...(${inbox})?.querySelectorAll('[role="option"]') ?? []].find(n => n.textContent.includes('Attachment reply fixture'))`;
  await until("attachment reply in Messages", () => dom(`Boolean(${row})`));
  await click(row);
  await until("reply editor", () => dom(`Boolean(${field(replyId)})`));
  const pasted = await paste(replyId, "text/html", '<img alt="Attachment fixture">');
  await attached(replyId);
  await drop(replyId, [invalid]);
  await until("refusal in Messages", async () => /broken\.png: Could not decode/.test(await notice()));
  assert(await dom(`(() => {
    const note = document.querySelector('#notice').getBoundingClientRect();
    return [...${root}.querySelectorAll('.cb-dock, .cb-ov-foot')].every(part => note.bottom <= part.getBoundingClientRect().top);
  })()`), "notice stays above the open panel's reply and the dock");
  await shot("attachment-reject-in-messages");
  // A panel without a foot: the notice keeps clear of the focused field itself, measured on its drawn box.
  const foot = `${root}.querySelector('.cb-ov-foot')`;
  await dom(`${foot}.classList.replace('cb-ov-foot', 'test-no-foot')`);
  await until("notice hides", () => dom("document.querySelector('#notice').hidden"), 8000);
  await drop(replyId, [invalid]);
  await until("notice clears the focused reply field", () => dom(`(() => {
    const note = document.querySelector('#notice'), box = note.getBoundingClientRect();
    const focused = ${root}.querySelector('.cb-editor.focused').getBoundingClientRect();
    return !note.hidden && box.top >= 0 && (box.bottom <= focused.top || box.top >= focused.bottom);
  })()`), 1000);
  await dom(`${root}.querySelector('.test-no-foot')?.classList.replace('test-no-foot', 'cb-ov-foot')`);
  // In a short window the notice still covers neither the reply nor the dock.
  await dimensions(1120, 300);
  await until("notice at the top edge of a short window", () => dom(`(() => {
    const note = document.querySelector('#notice').getBoundingClientRect();
    return !document.querySelector('#notice').hidden && note.top >= 0 && [...${root}.querySelectorAll('.cb-dock, .cb-ov-foot')]
      .every(part => { const box = part.getBoundingClientRect(); return note.bottom <= box.top || note.top >= box.bottom; });
  })()`), 1000).catch(async error => {
    throw new Error(`${error.message}: ${await dom(`JSON.stringify({ note: document.querySelector('#notice').getBoundingClientRect(),
      parts: [...${root}.querySelectorAll('.cb-dock, .cb-ov-foot')].map(part => part.getBoundingClientRect()) })`)}`);
  });
  await shot("attachment-reject-short-window");
  await dimensions(1120, 700);
  const replied = new Set(posted());
  await key("Enter", 13);
  const [replyName] = await until("sent reply attachment", () => {
    const fresh = posted().filter(path => !replied.has(path));
    return fresh.length === 1 && fresh;
  });
  assert.deepEqual(file(replyName), pasted);
  await key("Escape", 27);
  await key("Escape", 27);
  await until("Messages closed", () => dom(`!${inbox}`));

  ask();
  const question = `${root}.querySelector('[data-id="dock.question"]')`;
  const other = `[...${question}?.querySelectorAll('.q-label') ?? []].find(n => n.textContent.trim() === 'Other…')?.closest('button')`;
  await until("Other answer button", () => dom(`Boolean(${other})`));
  await click(other);
  await until("free answer editor", () => dom(`Boolean(${field(answerId)})`)).catch(async error => {
    await shot("attachment-question-diagnostic");
    const details = await dom(`(() => { const q = ${question}; const button = ${other}; const r = button?.getBoundingClientRect();
      return { ids: [...q?.querySelectorAll('[data-id]') ?? []].map(el => el.dataset.id), chosen: button?.getAttribute('aria-checked'),
        hit: r && ${root}.elementFromPoint(r.x + r.width/2, r.y + r.height/2)?.outerHTML.slice(0,180), y: r?.y }; })()`);
    throw Error(`${error.message}: ${JSON.stringify(details)}`);
  });
  const gif = join(dir, "fixture.gif"), webp = join(dir, "fixture.webp"), jpeg = join(dir, "fixture.jpeg");
  writeFileSync(gif, Buffer.from("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7", "base64"));
  const encode = type => dom(`(async () => {
    const canvas = document.createElement('canvas'); canvas.width = 8; canvas.height = 8;
    const ctx = canvas.getContext('2d'); ctx.fillStyle = 'red'; ctx.fillRect(0, 0, 8, 8);
    return canvas.toDataURL(${JSON.stringify(type)});
  })()`);
  const jpegBytes = fromBase64(await encode("image/jpeg"));
  writeFileSync(webp, fromBase64(await encode("image/webp")));
  writeFileSync(jpeg, jpegBytes);
  await drop(answerId, [fixture, gif, webp, jpeg]);
  const answerNames = await until("four image paths in free answer", async () => {
    const matches = (await text(answerId)).match(saved);
    return matches?.length === 4 && matches;
  });
  assert.deepEqual(file(answerNames[0]), original);
  for (const name of answerNames.slice(1, 3)) assert.deepEqual(file(name).subarray(0, 8), original.subarray(0, 8));
  assert.deepEqual(file(answerNames[3]), jpegBytes);
  await click(`${root}.querySelector('[data-id="dock.question.foot.save"]')`);
  // The label is followed by its ⏎ key.
  const submit = `[...${question}.querySelectorAll('button')].find(n => n.textContent.trim().startsWith('Send answers'))`;
  await until("saved image answer", () => dom(`Boolean((${submit}) && (${submit}).getAttribute('aria-disabled') !== 'true')`));
  await click(submit);
  await until("posted free-answer attachment", () => {
    const posts = read();
    return answerNames.every(name => posts.includes(name));
  });
  if (process.env.COLLAB_WEB_TEST_ATTACHMENT_TIMING === "1") {
    const large = join(dir, "large.png");
    const largeBytes = fromBase64(await dom(`(() => {
      const canvas = document.createElement('canvas'); canvas.width = 2600; canvas.height = 1550;
      const ctx = canvas.getContext('2d'); ctx.fillStyle = 'white'; ctx.fillRect(0,0,2600,1550);
      const pixels = ctx.createImageData(2600, 940); let x = 73;
      for (let i = 0; i < pixels.data.length; i += 4) {
        x ^= x << 13; x ^= x >>> 17; x ^= x << 5;
        pixels.data[i] = x & 255; pixels.data[i+1] = (x >>> 8) & 255; pixels.data[i+2] = (x >>> 16) & 255; pixels.data[i+3] = 255;
      }
      ctx.putImageData(pixels, 0, 610); ctx.fillStyle = 'black'; ctx.font = '40px sans-serif';
      ctx.fillText('Read this line after downscaling', 20, 100); return canvas.toDataURL();
    })()`));
    assert(largeBytes.length >= 8 * 2 ** 20 && largeBytes.length < 10 * 2 ** 20, `Fixture has ${largeBytes.length} bytes`);
    writeFileSync(large, largeBytes);
    await dom(`window.uploadStage = ''; const originalFetch = window.fetch;
      window.fetch = async (...args) => {
        if (args[0] !== '/attachment') return originalFetch(...args);
        window.uploadStage = 'upload';
        try { return await originalFetch(...args); } finally { window.uploadStage = ''; }
      }; null`);
    const measure = async token => {
      await dom(`window.attachmentPaint = new Promise(resolve => {
        const box = ${field(mainId)}; let start;
        box.getRootNode().addEventListener('input', () => { start = performance.now(); }, { capture: true, once: true });
        const observer = new MutationObserver(() => {
          if (start === undefined || !box.querySelector('.cb-ed-text')?.textContent.includes(${JSON.stringify(token)})) return;
          observer.disconnect();
          requestAnimationFrame(() => requestAnimationFrame(() => resolve(performance.now() - start)));
        });
        observer.observe(box, { subtree: true, childList: true, characterData: true });
      }); null`);
      await send("Input.insertText", { text: token });
      return dom("window.attachmentPaint");
    };
    const clear = async () => {
      await click(field(mainId));
      for (const type of ["rawKeyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "a", code: "KeyA", windowsVirtualKeyCode: 65, modifiers: 2 });
      await key("Backspace", 8);
      await until("empty measurement draft", async () => !(await text(mainId)).includes("Latency scene"));
    };
    const baseline = [], baselineSecond = [], converting = [], uploading = [];
    for (const withImage of [false, true]) {
      for (let i = 0; i < 5; i++) {
        await clear();
        if (withImage) await drop(mainId, [large]);
        (withImage ? converting : baseline).push(await measure("Latency scene"));
        if (!withImage) {
          baselineSecond.push(await measure("Second keystroke"));
          continue;
        }
        await until("large image in flight", () => dom("window.uploadStage === 'upload'"));
        uploading.push(await measure("Second keystroke"));
        await until("large image was converted", async () => (await text(mainId)).includes("[image image."));
        const folders = readdirSync(join(group, "attachments")).filter(name => /^[a-f0-9]{24}$/.test(name))
          .map(name => ({ name, at: statSync(join(group, "attachments", name)).mtimeMs })).sort((a, b) => b.at - a.at);
        const latest = readdirSync(join(group, "attachments", folders[0].name))[0];
        const image = file(`${folders[0].name}/${latest}`);
        assert(image.length <= 2 ** 21 && image.length < largeBytes.length);
        if (i === 0) {
          const size = await dom(`(async () => {
            const blob = new Blob([Uint8Array.from(atob(${JSON.stringify(image.toString("base64"))}), c => c.charCodeAt(0))]);
            const image = await createImageBitmap(blob); return [image.width, image.height];
          })()`);
          assert.equal(Math.max(...size), 2048);
        }
      }
    }
    console.log(JSON.stringify({ sourceBytes: largeBytes.length, baseline, baselineSecond, converting, uploading }));
    await clear();
  }

  await click(field(mainId));
  await send("Input.insertText", { text: "@ann web smoke: permission" });
  await until("permission fixture in the composer", async () => (await text(mainId)).includes("web smoke: permission"));
  await key("Enter", 13);
  const stop = `${root}.querySelector('[data-role="collab.view.composer.stop"]')`;
  await until("Stop while the fixture member works", () => dom(`Boolean(${stop})`));
  await click(field(mainId));
  await send("Input.insertText", { text: "Keep this draft" });
  await until("draft before Stop", async () => (await text(mainId)) === "Keep this draft");
  await drop(mainId, [fixture]);
  await click(stop);
  await until("upload cancellation notice", async () => (await notice()).includes("Image upload stopped"));
  assert.equal(await text(mainId), "Keep this draft");
  console.log("Chromium: packaged image worker and real drop/paste in composer, Messages reply and free answer");
}
