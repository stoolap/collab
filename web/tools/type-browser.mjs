import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { readKind } from "./kind-browser.mjs";
import { visibleContrast } from "./theme-browser.mjs";

const node = (id, k, p, c = []) => ({ id, k, p: { key: id.split(".").at(-1), ...p }, c });
const button = (id, text, size, props) => node(id, "button", { text, size, actions: { click: "click" }, ...props });
const md = (id, text) => node(id, "md", { text });
const ask = (id, allow, deny) => node(id, "tool", { status: "ask", title: allow === "Approve" ? "Plan #7" : "Permission",
  confirm: "card", ask: { allow, deny, always: false }, actions: { allow: "allow", deny: "deny" } });

export function typographyRecording(panel) {
  const draft = "I checked the layout. The draft keeps its normal weight.";
  const main = node("main", "col", {}, [
    node("main.message", "message", { author: "@claude", side: "start" }, [md("main.message.text", "Check `panel.css` before you approve the plan.")]),
    node("main.bubble", "message", { side: "end", variant: "bubble" }, [md("main.bubble.text", "I will check `theme.css` too.")]),
    node("main.card", "card", { head: "Notes" }, [md("main.card.text", "The card also shows `theme.css`."),
      node("main.card.run", "text", { spans: [{ t: "theme.css", s: "code" }] })]),
    node("main.list", "list", {}, [node("main.list.item", "item", { label: "Files" }, [
      node("main.list.item.buttons", "row", { gap: "sm" }, [button("main.list.item.buttons.sm", "Details", "sm"),
        button("main.list.item.buttons.md", "Select", "md")]),
    ])]),
  ]);
  const editor = "dock.line.editor";
  const dock = node("dock", "col", {}, [ask("dock.permission", "Allow", "Deny"), node("dock.line", "col", { role: "collab.view.editor" }, [
    node(editor, "editor", { text: draft, cursor: draft.length }),
    node("dock.line.bar", "row", { role: "collab.view.composer.bar", align: "center", gap: "sm" }, [
      node("dock.line.bar.extras", "status", { role: "collab.view.composer.extras", transparent: true, grow: 1 }, [
        node("dock.line.bar.extras.messages", "seg", { text: "messages", icon: "inbox" }),
        node("dock.line.bar.extras.help", "seg", { text: "Help", icon: "keyboard" }),
      ]),
      node("dock.line.bar.stop", "text", { text: "", role: "collab.view.composer.stop", actions: { click: "click" } }),
    ]),
  ])]);
  const layer = node("layer", "col", {}, [node("layer.inbox", "overlay", { head: "@claude", side: "right", role: "collab.inbox",
    end: "layer.inbox.end", foot: "layer.inbox.reply" }, [
    md("layer.inbox.plan", "# Check the layout\n\n### Before approval\n\nUpdate **the rules** in `panel.css` without changing the text scale.\n\n```css\nbody { color: inherit; }\n```"),
    node("layer.inbox.form", "input", { variant: "field", placeholder: "Search" }),
    ask("layer.inbox.approve", "Approve", "Send back"),
    node("layer.inbox.end", "row", { gap: "sm" }, [button("layer.inbox.end.back", "← Back", "sm", { keys: ["esc"] }),
      button("layer.inbox.end.show", "Show in stream", "sm"), button("layer.inbox.end.width", "Expand", "sm"),
      button("layer.inbox.end.close", "", "sm", { aria: "Close", icon: "x", variant: "quiet" })]),
    node("layer.inbox.reply", "editor", { variant: "field", placeholder: "Reply to @claude" }),
  ])]);
  return [
    { dir: "out", verb: "q", body: { q: "hello", v: [1], app: "type-check", ver: "fixture", features: [] } },
    { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
    { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [
      ...[main, dock, ...(panel ? [layer] : [])].map(n => ["add", n.id, "s1", null, n]),
      ["focus", panel ? "layer.inbox.reply" : editor],
    ] } },
  ];
}

export async function verifyTypography({ evaluate, send }) {
  for (const [file, selector] of [["kinds/layout.css", ".cb-surface"], ["../pages/live.css", ":root"]]) {
    const css = readFileSync(new URL(`../src/tsp/${file}`, import.meta.url), "utf8");
    assert.ok(css.split(`${selector} {`).some(rule => /-webkit-font-smoothing: antialiased;\s*-moz-osx-font-smoothing: grayscale;/.test(rule.split("}")[0])), file);
  }
  const viewport = async (width, touch = false) => {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await send("Emulation.setTouchEmulationEnabled", { enabled: touch });
  };
  const draw = (panel, dark) => evaluate(`window.drawKind(${JSON.stringify(typographyRecording(panel))}, ${dark}, 0, { height: 700, reader: true })`);
  const inspect = body => evaluate(`(() => {
    const host = document.querySelector('.tsp-surface');
    const root = host.shadowRoot;
    const pick = id => root.querySelector('[data-id="' + id + '"]');
    const box = node => node.getBoundingClientRect();
    const css = getComputedStyle;
    const type = node => [css(node).fontSize, css(node).fontWeight];
    const button = el => [box(el).height, ...type(el)];
    ${body}
  })()`);
  try {
    for (const width of [400, 360]) {
      await viewport(width);
      for (const dark of [false, true]) {
        await draw(true, dark);
        const panel = await inspect(`
          const title = root.querySelector('.cb-ov-title');
          const head = title.parentElement;
          const nav = [...head.querySelectorAll('button')];
          const ask = pick('layer.inbox.approve');
          const body = pick('layer.inbox.plan');
          const measure = node => [...type(node), css(node).lineHeight];
          return { title: [title.textContent, type(title), title.scrollWidth <= title.clientWidth + 1],
            room: [title.scrollWidth, title.clientWidth, box(head).width, css(head).gap, css(head).paddingInline, ...nav.map(el => box(el).width)],
            actions: nav.map(el => [el.textContent || el.getAttribute('aria-label'), ...button(el)]),
            fits: nav.every(el => box(el).right <= box(head).right && box(el).left >= box(title).right),
            plan: [...ask.querySelectorAll('.cb-tool-ask-btn')].map(button),
            prose: ['p', 'h3', 'strong'].map(selector => measure(body.querySelector(selector))),
            scaled: ['h1', 'p code', 'pre'].map(selector => css(body.querySelector(selector)).fontSize),
            fields: ['layer.inbox.reply', 'layer.inbox.form'].map(id => measure(pick(id).querySelector('.cb-ed-text'))),
            variants: [...ask.querySelectorAll('.cb-tool-ask-btn')].map(el => [css(el).backgroundColor, css(el).borderTopWidth]),
          };`);
        const label = `reply panel at ${width}px (${dark ? "dark" : "light"})`;
        assert.deepEqual(panel.actions, [["← Back", 22, "13px", "500"], ["Show in stream", 22, "13px", "500"],
          ["Expand", 22, "13px", "500"], ["Close", 22, "13px", "500"]], label);
        assert.deepEqual(panel.title, ["@claude", ["14px", "600"], true], `${label}: ${panel.room}`);
        assert.ok(panel.fits, label);
        assert.deepEqual(panel.plan, [[28, "14px", "500"], [28, "14px", "500"]], label);
        assert.deepEqual(panel.prose, [["14px", "400", "22px"], ["14px", "600", "22px"], ["14px", "600", "22px"]], label);
        assert.deepEqual(panel.scaled, ["19.25px", "12.6px", "12.25px"], label);
        assert.deepEqual(panel.fields, [["14px", "400", "22px"], ["14px", "400", "20px"]], label);
        assert.deepEqual(panel.variants.map(([bg, edge]) => [bg === "rgba(0, 0, 0, 0)", edge]), [[true, "0px"], [false, "0px"]], label);

        for (const white of dark ? [false] : [false, true]) {
          const panelCode = await inspect(`
            const pane = root.querySelector('.cb-ov-card');
            if (${white}) pane.style.background = '#fff';
            const code = pick('layer.inbox.plan').querySelector('code');
            return [css(code).backgroundColor, css(pane).backgroundColor,
              (${visibleContrast})(root).low.filter(row => JSON.stringify(row).includes('panel.css'))];`);
          assert.notEqual(panelCode[0], panelCode[1], label);
          assert.notEqual(panelCode[0], "rgba(0, 0, 0, 0)", label);
          assert.deepEqual(panelCode[2], [], label);
        }

        await draw(false, dark);
        const main = await inspect(`
          return { buttons: ['main.list.item.buttons.sm', 'main.list.item.buttons.md'].map(id => button(pick(id))),
            permission: [...pick('dock.permission').querySelectorAll('.cb-tool-ask-btn')].map(button),
            prose: ['main.message.text', 'dock.line.editor'].map(id => type(pick(id))),
            codes: [...root.querySelectorAll('code, .cb-t-code')].map(el => css(el).backgroundColor),
            contrast: (${visibleContrast})(root).low.filter(row => JSON.stringify(row).includes('.css')),
            smoothing: [...root.styleSheets, ...root.adoptedStyleSheets].some(sheet => [...sheet.cssRules].some(rule =>
              rule.selectorText === '.cb-surface' && rule.style.getPropertyValue('-webkit-font-smoothing') === 'antialiased')),
          };`);
        assert.deepEqual(main.buttons, [[22, "13px", "500"], [28, "14px", "500"]], label);
        assert.deepEqual(main.permission, [[28, "14px", "500"], [28, "14px", "500"]], label);
        assert.deepEqual(main.prose, [["16px", "400"], ["16px", "400"]], label);
        assert.equal(main.smoothing, true, "Chromium recognizes the surface declaration");
        assert.ok(main.codes.length === 4 && new Set(main.codes).size === 1 && main.codes[0] !== "rgba(0, 0, 0, 0)",
          `${label}: ${JSON.stringify(main.codes)}`);
        assert.deepEqual(main.contrast, [], label);
      }
    }
    await viewport(360, true);
    await draw(true, false);
    assert.deepEqual(await inspect(`return [...root.querySelectorAll('.cb-ov-head button')].map(el => box(el).height);`), [28, 28, 28, 28],
      "the compact size does not shrink the existing touch target");
    await viewport(400);
    await draw(true, false);
    await evaluate("window.focusOn('layer.inbox.end.close')");
    await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
    assert.deepEqual((await evaluate("window.kindEvents")).at(-1),
      { ev: "action", id: "layer.inbox.end.close", act: "click", sf: "s1" }, "Enter activates the focused icon-only button");
    assert.ok(await inspect(`
      host.style.setProperty('--theme-detail-size', '20px');
      host.style.setProperty('--theme-detail-line', '28px');
      const el = pick('layer.inbox.end.back');
      const label = el.querySelector('.cb-btn-label');
      return box(el).height >= 32 && box(label).top >= box(el).top && box(label).bottom <= box(el).bottom;
    `), "larger small-button text does not clip");
  } finally {
    await viewport(1000);
  }
  for (const [kind, selector, weight] of [["tray", '[data-role="collab.view.tray.name"]', "600"], ["picker", ".cb-picker-scopebtn", "500"]]) {
    await evaluate(`window.drawKind(${JSON.stringify(readKind(kind))}, false)`);
    assert.equal(await inspect(`return css(root.querySelector(${JSON.stringify(selector)})).fontWeight;`), weight, `${kind} keeps its weight`);
  }
  console.log("Chromium: compact buttons, regular text and inline code hold in the composer and reply panel");
}
