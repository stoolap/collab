import assert from "node:assert/strict";

export async function verifyThemeSwitch({ root, send, dom, click, key, until, shot }) {
  const theme = `${root}.querySelector('.cb-theme-switch')`;
  const bell = `${root}.querySelector('.cb-notify-switch')`;
  const rail = `${root}.querySelector('.cb-rail')`;
  const help = `${root}.querySelector('[data-id="dock.line.bar.extras.keys"]')`;
  const helpPanel = `${root}.querySelector('[data-role="collab.view.overlay.hotkeys"]')`;
  const motion = value => ({ name: "prefers-reduced-motion", value });
  const scheme = (value, reduced = "reduce") => send("Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-color-scheme", value }, motion(reduced)],
  });
  const size = (width, height) => send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  const label = (choice, next) => `Theme: ${choice}. Change to ${next}.`;
  const waitTheme = (choice, next, color) => until(`${choice} uses ${color} on the page and surface`, () => dom(`
    ${theme}?.getAttribute('aria-label') === ${JSON.stringify(label(choice, next))} &&
    getComputedStyle(document.documentElement).colorScheme === '${color}' &&
    ${root}.querySelector('.cb-surface').dataset.theme === '${color}'`));
  const activate = async () => {
    const enter = { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 };
    await send("Input.dispatchKeyEvent", { ...enter, type: "keyDown", text: "\r", unmodifiedText: "\r" });
    await send("Input.dispatchKeyEvent", { ...enter, type: "keyUp" });
  };
  const toggleRail = async expanded => {
    await dom(`${rail}.querySelector('.cb-rail-toggle').focus()`);
    await activate();
    await until(`the rail is ${expanded ? "open" : "closed"}`, () => dom(`${rail}.hasAttribute('data-expanded') === ${expanded} && !${rail}.dataset.moving`));
  };
  const away = () => send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 380, y: 2 });
  await size(1440, 900);
  await away();
  await until("the theme button is in the rail", () => dom(`Boolean(${theme}?.closest('.cb-rail-bottom'))`));
  assert.equal(await dom(`${theme}.previousElementSibling === ${bell} && ${theme}.nextElementSibling === ${help}`), true);
  const opened = await send("Runtime.evaluate", {
    expression: `window.themeTab = window.open('/licenses.txt', '_blank'); !!window.themeTab`, userGesture: true, returnByValue: true,
  });
  assert.equal(opened.result?.value, true, "Open another tab of this origin");
  try {
    // Install the same preference script in that tab without attaching a second live session.
    await until("the other tab is at the packaged origin", () => dom(`window.themeTab.location.pathname === '/licenses.txt' &&
      window.themeTab.document.readyState === 'complete'`));
    await dom(`new Promise((resolve, reject) => {
      const script = window.themeTab.document.createElement('script');
      script.src = new URL('/assets/theme-preference.js', location.href);
      script.onload = () => resolve(true);
      script.onerror = reject;
      window.themeTab.document.head.append(script);
    })`);
    await send("Page.bringToFront");
    const icons = new Set();
    for (const system of ["light", "dark"]) {
      await scheme(system);
      const cycle = system === "light" ? ["System", "Dark", "Light"] : ["System", "Light", "Dark"];
      for (const expanded of [false, true]) {
        if (expanded) await toggleRail(true);
        for (const [index, choice] of cycle.entries()) {
          const next = cycle[(index + 1) % cycle.length], color = choice === "System" ? system : choice.toLowerCase();
          await waitTheme(choice, next, color);
          if (expanded) assert.equal(await dom(`${theme}.querySelector('.cb-rail-value').textContent`), choice);
          else {
            await dom(`${bell}.focus()`);
            await key("Tab", 9);
            assert.equal(await dom(`${root}.activeElement === ${theme} && ${theme}.matches(':focus-visible')`), true);
            assert.deepEqual(await dom(`(() => {
              const tip = ${theme}.querySelector('[role=tooltip]');
              return [tip.textContent, getComputedStyle(tip).display, getComputedStyle(${theme}).outlineWidth];
            })()`), [`Theme · ${choice}`, "block", "2px"]);
          }
          icons.add(await dom(`${theme}.querySelector('svg').innerHTML`));
          await shot(`theme-${expanded ? "open" : "closed"}-${system}-system-${choice.toLowerCase()}`);
          if (expanded) { await click(theme); await away(); }
          else await activate();
          await until(`the button advances to ${next}`, () => dom(`window.collabTheme.snapshot().choice === '${next.toLowerCase()}'`));
          await until(`the other tab follows ${next}`, () => dom(`window.themeTab.collabTheme.snapshot().choice === '${next.toLowerCase()}'`));
        }
      }
      await toggleRail(false);
    }
    assert.equal(icons.size, 3, "Each theme choice has its own icon");
    await scheme("dark");
    await waitTheme("System", "Light", "dark");
    await click(theme);
    await scheme("light");
    await waitTheme("Light", "System", "light");
    await scheme("dark");
    await waitTheme("Light", "Dark", "light");
  } finally {
    await dom("window.themeTab.close(); delete window.themeTab");
  }

  // The narrow Help uses the same controls and preserves the Light choice.
  await click(help);
  await until("Help opens", () => dom(`Boolean(${helpPanel})`));
  await size(390, 844);
  await until("the narrow theme button follows the bell", () => dom(`!${rail} &&
    Boolean(${theme}?.closest('.cb-ov-head')) && ${theme}.previousElementSibling === ${bell}`));
  await waitTheme("Light", "Dark", "light");
  await click(theme);
  await waitTheme("Dark", "System", "dark");
  await shot("theme-help-390-dark");
  await click(theme);
  await waitTheme("System", "Light", "dark");
  await shot("theme-help-390-system");
  await click(theme);
  await waitTheme("Light", "Dark", "light");
  await shot("theme-help-390-light");
  await key("Escape", 27);
  await until("Help closes", () => dom(`!${helpPanel}`));
  await size(1440, 900);
  await waitTheme("Light", "Dark", "light");

  const before = await dom("performance.timeOrigin");
  await send("Page.reload");
  await until("Light is restored on reload", () => dom(`performance.timeOrigin > ${before} &&
    document.documentElement.dataset.liveTheme === 'light' && Boolean(${theme})`));
  await waitTheme("Light", "Dark", "light");
  await click(theme);
  await waitTheme("Dark", "System", "dark");
  await click(theme);
  await scheme("light", "no-preference");
  await waitTheme("System", "Dark", "light");
  console.log("Live web: theme rail and narrow Help, keyboard, both system cycles, two tabs and reload verified.");
}
