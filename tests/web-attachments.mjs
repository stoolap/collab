import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export async function verifyAttachments({ url, root, dir, group, send, dom, key, click, until, shot, post, ask, read }) {
  const mainId = "dock.line.ed", replyId = "layer.inbox.foot", answerId = "dock.question.body.other";
  const field = id => `${root}?.querySelector('[data-id="${id}"]')`;
  const text = id => dom(`${field(id)}?.querySelector('.sf-ed-text')?.textContent ?? ''`);
  const attached = id => until(`image in ${id}`, async () => (await text(id)).includes("[image image-"));
  const fromBase64 = url => Buffer.from(url.split(",")[1], "base64");
  const uri = await dom(`(() => {
    const canvas = document.createElement('canvas'); canvas.width = 320; canvas.height = 180;
    const ctx = canvas.getContext('2d'); ctx.fillStyle = 'white'; ctx.fillRect(0,0,320,180);
    ctx.fillStyle = 'black'; ctx.font = '24px sans-serif'; ctx.fillText('Attachment fixture', 16, 65);
    return canvas.toDataURL();
  })()`);
  const original = fromBase64(uri);
  const fixture = join(dir, "fixture.png"), invalid = join(dir, "broken.png");
  writeFileSync(fixture, original);
  writeFileSync(invalid, original.subarray(0, 32));
  await dom(`window.addEventListener('drop', event => {
    const target = event.composedPath().find(node => node.matches?.('.sf-editor[data-id]'));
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
  const dark = () => until("dark attachment view", () => dom(`${root}.querySelector('.sf-surface').dataset.theme === 'dark'`));
  await drop(mainId, [fixture, invalid, fixture], async () => {
    await shot("attachment-drag-light");
    await theme("dark");
    await dark();
    await shot("attachment-drag-dark");
    await theme("light");
    await until("light attachment view", () => dom(`${root}.querySelector('.sf-surface').dataset.theme === 'light'`));
  });
  await key("Enter", 13);
  assert.match(await notice(), /Wait for the image to finish uploading/);
  assert(!read().includes("Main attachment message"));
  const draft = await until("two accepted images with a rejected image between them", async () => {
    const value = await text(mainId);
    return value.match(/\[image image-[a-f0-9]+\.png\]/g)?.length === 2 && value;
  }).catch(async error => {
    throw new Error(`${error.message}; draft ${JSON.stringify(await text(mainId))}; notice ${await dom("document.querySelector('#notice').textContent")}`);
  });
  assert.match(await notice(), /broken\.png: Could not decode/);
  await shot("attachment-two-and-reject-light");
  await theme("dark");
  await dark();
  await shot("attachment-two-and-reject-dark");
  await until("refusal notice expires", () => dom("document.querySelector('#notice').hidden"));
  await shot("attachment-two-dark");
  await theme("light");
  await until("light attachments", () => dom(`${root}.querySelector('.sf-surface').dataset.theme === 'light'`));
  await shot("attachment-two-light");
  const names = [...draft.matchAll(/\[image (image-[a-f0-9]+\.png)\]/g)].map(match => match[1]);
  assert.equal(new Set(names).size, 2);
  for (const name of names) assert.deepEqual(readFileSync(join(group, "attachments", name)), original);
  await key("Enter", 13);
  await until("posted attachment paths", () => {
    const messages = read();
    return messages.includes("Main attachment message") && names.every(name => messages.includes(`${name} (open it with Read)`));
  });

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
  const replyName = (await text(replyId)).match(/image-[a-f0-9]+\.png/)[0];
  assert.deepEqual(readFileSync(join(group, "attachments", replyName)), pasted);
  await key("Enter", 13);
  await until("sent reply attachment", () => read().includes(`${replyName} (open it with Read)`));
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
    const matches = (await text(answerId)).match(/image-[a-f0-9]+\.(?:png|jpeg)/g);
    return matches?.length === 4 && matches;
  });
  const saved = name => readFileSync(join(group, "attachments", name));
  assert.deepEqual(saved(answerNames[0]), original);
  for (const name of answerNames.slice(1, 3)) assert.deepEqual(saved(name).subarray(0, 8), original.subarray(0, 8));
  assert.deepEqual(saved(answerNames[3]), jpegBytes);
  await click(`${root}.querySelector('[data-id="dock.question.foot.save"]')`);
  const submit = `[...${question}.querySelectorAll('button')].find(n => n.textContent.trim() === 'Send answers')`;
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
          if (start === undefined || !box.querySelector('.sf-ed-text')?.textContent.includes(${JSON.stringify(token)})) return;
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
        const name = await until("large image was converted", async () => (await text(mainId)).match(/image-[a-f0-9]+\.(?:png|jpeg)/)?.[0]);
        const image = readFileSync(join(group, "attachments", name));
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
  const stop = `${root}.querySelector('[data-role="omp.composer.stop"]')`;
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
