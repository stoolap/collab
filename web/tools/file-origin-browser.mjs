import assert from "node:assert/strict";

export async function verifyFileOrigins(base, engine, browser) {
  const page = await browser.newPage();
  const origin = new URL(base).origin;
  const version = "a".repeat(64);
  const replies = new Map([
    ["/files", { json: { entries: [], more: 0 } }],
    ["/file", { body: "text", headers: { "content-length": "4", "x-collab-version": version } }],
    ["/file-save", { json: { version } }],
    ["/image-preview", { body: "image", headers: { "content-length": "5" } }],
    ["/attachment", { status: 201, json: { path: "/project/fixture.png" } }],
  ]);
  const requests = [];
  try {
    await page.route(`${base}/file-origin-test`, route => route.fulfill({
      body: "<!doctype html><title>File Origin test</title>",
      contentType: "text/html", headers: { "referrer-policy": "no-referrer" },
    }));
    for (const [path, reply] of replies) {
      await page.route(`${base}${path}`, async route => {
        const request = route.request();
        const { origin, referer } = await request.allHeaders();
        requests.push({ path, method: request.method(), origin, referer });
        await route.fulfill(reply);
      });
    }
    const result = await page.goto(`${base}/file-origin-test`);
    assert.equal(await result.headerValue("referrer-policy"), "no-referrer");
    const exercise = await page.evaluate(async token => {
      const { projectFiles } = await import("/src/link/files.ts");
      const { readImagePreview } = await import("/src/link/image-preview.ts");
      const { Attachments } = await import("/src/pages/attachments.ts");
      const access = { token, max_bytes: 4096 }, { signal } = new AbortController();
      const files = projectFiles(access);
      await files.list("", signal);
      const { version } = await files.load("notes.txt", signal);
      await files.save("notes.txt", version, "new text");
      await files.image("fixture.png", signal);
      await readImagePreview(access, "fixture.png", signal);
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 1;
      const png = await new Promise(resolve => canvas.toBlob(resolve));
      const notices = [], inserted = [];
      await new Attachments(access, text => notices.push(text)).add("draft",
        [new File([png], "fixture.png", { type: "image/png" })], () => true, path => { inserted.push(path); return true; });
      return { notices, inserted };
    }, version);
    assert.deepEqual(exercise, { notices: [], inserted: ["/project/fixture.png"] });
    assert.deepEqual(requests.map(r => [r.path, r.method, r.origin]),
      ["/files", "/file", "/file-save", "/image-preview", "/image-preview", "/attachment"].map(path => [path, "POST", origin]),
      `${engine}: a document referrer policy must not suppress the file requests' Origin`);
    for (const { referer } of requests) assert.ok(!referer || referer === `${origin}/`, `${engine}: the referrer must not include the page path`);
    console.log(`${engine}: file POSTs keep their Origin under a no-referrer document policy`);
  } finally {
    await page.close();
  }
}
