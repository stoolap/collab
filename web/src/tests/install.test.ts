import { readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";
import { expect, test } from "vitest";
import { installIcons, installManifest, installThemeMeta, touchIcon } from "../../tools/install.ts";

const logo = () => readFileSync(process.env.COLLAB_WEB_LOGO ?? new URL("../../../src/tui/logo.svg", import.meta.url), "utf8");

test("install icons are deterministic PNGs and the maskable mark stays in the safe circle", () => {
  const icons = installIcons(logo());
  expect(installIcons(logo())).toEqual(icons);
  expect(icons.map(({ path }) => path)).toEqual([touchIcon, "assets/icon-192.png", "assets/icon-512.png", "assets/maskable-512.png"]);
  for (const [{ path, bytes }, size] of icons.map((icon, i) => [icon, [180, 192, 512, 512][i]] as const)) {
    expect(bytes.toString("hex", 0, 8)).toBe("89504e470d0a1a0a");
    expect(bytes.toString("ascii", 12, 16)).toBe("IHDR");
    expect([bytes.readUInt32BE(16), bytes.readUInt32BE(20), bytes[24], bytes[25]]).toEqual([size, size, 8, 6]);
    if (!path.includes("maskable")) continue;
    expect(bytes.toString("ascii", 37, 41)).toBe("IDAT");
    const pixels = inflateSync(bytes.subarray(41, 41 + bytes.readUInt32BE(33)));
    const stride = 1 + size * 4;
    let marked = 0;
    for (let y = 0; y < size; y++) {
      expect(pixels[y * stride]).toBe(0);
      for (let x = 0; x < size; x++) {
        const at = y * stride + 1 + x * 4;
        if (pixels[at + 3] !== 255) throw new Error("Maskable background is not opaque.");
        // Background and edge colors are much darker than the mark's green channel.
        if (pixels[at + 1] > 100) {
          if (Math.hypot(x + .5 - size / 2, y + .5 - size / 2) > size * .4) throw new Error("Mark outside the maskable safe circle.");
          marked++;
        }
      }
    }
    expect(marked).toBeGreaterThan(0);
  }
});

test("the title matches the overlay bar or the docked panel, with a standalone fallback", () => {
  const theme = `
    --theme-page: light-dark(#ffffff, #111111);
    --theme-panel: light-dark(var(--theme-page), #222222);
    --theme-docked-panel: light-dark(#eeeeee, var(--theme-panel));
    --theme-brand: #123456;
  `;
  expect(installThemeMeta(theme)).toBe([
    '<meta name="theme-color" content="#ffffff" media="(display-mode: window-controls-overlay) and (prefers-color-scheme: light)">',
    '<meta name="theme-color" content="#111111" media="(display-mode: window-controls-overlay) and (prefers-color-scheme: dark)">',
    '<meta name="theme-color" content="#eeeeee" media="(prefers-color-scheme: light)">',
    '<meta name="theme-color" content="#222222" media="(prefers-color-scheme: dark)">',
  ].join("\n"));
  expect(installManifest(theme)).toMatchObject({
    id: "/", start_url: "/", scope: "/", display: "standalone", display_override: ["window-controls-overlay"],
    theme_color: "#eeeeee", background_color: "#ffffff",
  });
});
