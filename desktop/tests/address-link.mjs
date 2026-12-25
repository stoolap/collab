import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

function page() {
  const location = new URL("https://group.example/live");
  const calls = [];
  const handlers = new Map();
  class HTMLAnchorElement extends URL {
    constructor(href, target) {
      super(href, location);
      this.rawHref = href;
      this.target = target;
    }
    getAttribute() { return this.rawHref; }
  }
  const script = readFileSync(new URL("../pages/address-link.js", import.meta.url), "utf8");
  runInNewContext(script, {
    // A prose link stops the bubbling click, so only capture receives it.
    document: { addEventListener: (type, handler, capture) => { if (capture) handlers.set(type, handler); } },
    window: { open: (...args) => calls.push(args) }, location, HTMLAnchorElement,
  });
  function press(type, button, href, { target = "_blank", isTrusted = true, canceled = false } = {}) {
    const event = {
      type, button, isTrusted, defaultPrevented: canceled,
      composedPath: () => href === null ? [{}] : [{}, new HTMLAnchorElement(href, target)],
      preventDefault() { this.defaultPrevented = true; },
    };
    handlers.get(type)?.(event);
    return event.defaultPrevented;
  }
  return { press, calls };
}

test("left and middle presses on external links each request one new window", () => {
  const { press, calls } = page();
  assert.equal(press("click", 0, "https://target.example/a"), true);
  assert.equal(press("auxclick", 1, "http://target.example/b"), true);
  assert.deepEqual(calls, ["https://target.example/a", "http://target.example/b"].map(url => [url, "_blank", "noopener,noreferrer"]));
});

test("other events and destinations keep the page's normal handling", () => {
  const { press, calls } = page();
  const outside = "https://target.example/a";
  assert.equal(press("click", 0, outside, { isTrusted: false }), false);
  assert.equal(press("click", 0, outside, { canceled: true }), true);
  assert.equal(press("click", 0, outside, { target: "_self" }), false);
  assert.equal(press("click", 1, outside), false);
  assert.equal(press("auxclick", 2, outside), false);
  for (const href of [null, "", "#item", "/another-page", "https://group.example:443/other", "file:///tmp/file", "mailto:hi@example.com", "blob:https://target.example/id"]) {
    assert.equal(press("click", 0, href), false, href);
  }
  assert.deepEqual(calls, []);
});
