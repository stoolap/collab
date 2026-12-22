// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { expect, test, vi } from "vitest";

const script = readFileSync("public/assets/theme-preference.js", "utf8");
const key = "collab-web.1 theme";

function start(dark: boolean, stored: string | null = null, blocked = false, windowTheme = false) {
  const page = document.implementation.createHTMLDocument();
  page.head.innerHTML = '<meta name="theme-color" data-light="#eeeeee" data-dark="#222222">';
  const system = Object.assign(new EventTarget(), { matches: dark });
  const storage = {
    getItem: vi.fn(() => stored),
    setItem: vi.fn(() => { if (blocked) throw new Error("Storage blocked"); }),
  };
  const browser = Object.assign(new EventTarget(), { matchMedia: () => system, collabWindowTheme: windowTheme });
  Object.defineProperty(browser, "localStorage", { get() { if (blocked) throw new Error("Storage blocked"); return storage; } });
  runInNewContext(script, { document: page, window: browser });
  const theme = (browser as unknown as Window).collabTheme;
  return { theme, storage,
    color: () => page.documentElement.dataset.liveTheme,
    meta: () => page.querySelector("meta")?.content,
    systemChange(dark: boolean) {
      system.matches = dark;
      system.dispatchEvent(new Event("change"));
    },
    tabChange(changeKey: string | null, newValue: string | null) {
      browser.dispatchEvent(Object.assign(new Event("storage"), { key: changeKey, newValue, storageArea: storage }));
    },
  };
}

test.each([[true, "light", "dark"], [false, "dark", "light"]] as const)("cycles from system dark=%s", (dark, first, second) => {
  const { theme, storage } = start(dark);
  expect(theme.snapshot()).toEqual({ choice: "system", dark, next: first });
  for (const choice of [first, second, "system"]) {
    theme.advance();
    expect(theme.snapshot().choice).toBe(choice);
    expect(storage.setItem).toHaveBeenLastCalledWith(key, choice);
  }
  expect(theme.snapshot().dark).toBe(dark);
});

test.each([[true, ["light", "dark", "system"]], [false, ["dark", "light", "system"]]] as const)("reaches each theme when the window takes the choice, system dark=%s", (dark, order) => {
  const { theme, color, systemChange } = start(dark, null, false, true);
  for (const choice of [...order, ...order]) {
    theme.advance();
    expect(theme.snapshot().choice).toBe(choice);
    systemChange(choice === "system" ? dark : choice === "dark");
    expect(color()).toBe(choice === "system" ? (dark ? "dark" : "light") : choice);
  }
});

test.each([[false, "dark", "light"], [true, "light", "dark"]] as const)("offers System next when the system changes to the chosen theme, system dark=%s", (dark, choice, other) => {
  const { theme, systemChange } = start(dark);
  theme.advance();
  expect(theme.snapshot()).toMatchObject({ choice, next: other });
  systemChange(!dark);
  expect(theme.snapshot()).toMatchObject({ choice, next: "system" });
});

test("sets the document and title color before the live page starts", () => {
  const { theme, color, meta, systemChange } = start(true, "light");
  expect(theme.snapshot()).toEqual({ choice: "light", dark: false, next: "dark" });
  expect(color()).toBe("light");
  expect(meta()).toBe("#eeeeee");
  systemChange(false);
  systemChange(true);
  expect(color()).toBe("light");
  expect(meta()).toBe("#eeeeee");
});

test("falls back to System and follows tab changes and a cleared store", () => {
  const { theme, color, meta, systemChange, tabChange } = start(false, "sepia");
  const changed = vi.fn();
  const stop = theme.subscribe(changed);
  expect(theme.snapshot().choice).toBe("system");
  systemChange(true);
  expect(color()).toBe("dark");
  expect(meta()).toBe("#222222");
  tabChange("other preference", "light");
  expect(changed).toHaveBeenCalledTimes(1);
  tabChange(key, "light");
  expect(color()).toBe("light");
  tabChange(key, "dark");
  expect(color()).toBe("dark");
  systemChange(false);
  expect(color()).toBe("dark");
  stop();
  changed.mockClear();
  tabChange(null, null);
  expect(theme.snapshot().choice).toBe("system");
  expect(color()).toBe("light");
  expect(changed).not.toHaveBeenCalled();
});

test("works in this tab when storage is blocked", () => {
  const { theme, color } = start(true, null, true);
  expect(color()).toBe("dark");
  theme.advance();
  expect(theme.snapshot().choice).toBe("light");
  expect(color()).toBe("light");
});
