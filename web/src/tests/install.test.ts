import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";
import { expect, test } from "vitest";
import { installIcons, installMacosIcon, installManifest, installThemeMeta, installWindowsIcons, touchIcon } from "../../tools/install.ts";

const logo = () => readFileSync(process.env.COLLAB_WEB_LOGO ?? new URL("../../../src/app/logo.svg", import.meta.url), "utf8");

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

test("the macOS app icon puts an 824 px tile in the middle of a clear 1024 px canvas", () => {
  const bytes = installMacosIcon(logo());
  expect([bytes.readUInt32BE(16), bytes.readUInt32BE(20)]).toEqual([1024, 1024]);
  const pixels = inflateSync(bytes.subarray(41, 41 + bytes.readUInt32BE(33)));
  const alpha = (x: number, y: number) => pixels[y * (1 + 1024 * 4) + 1 + x * 4 + 3];
  let top = 1024, bottom = -1, left = 1024, right = -1;
  for (let y = 0; y < 1024; y++) for (let x = 0; x < 1024; x++) if (alpha(x, y) > 127) {
    top = Math.min(top, y); bottom = Math.max(bottom, y); left = Math.min(left, x); right = Math.max(right, x);
  }
  // The tile's own 0.12% inset adds at most one pixel to Apple's 100 px margin.
  for (const margin of [top, left, 1023 - bottom, 1023 - right]) expect(margin === 100 || margin === 101).toBe(true);
  expect([alpha(0, 0), alpha(150, 150), alpha(512, 512)]).toEqual([0, 0, 255]);
});

test("the Windows app icon is the bare logo in six sizes and fills a clear canvas", () => {
  const files = installWindowsIcons(logo());
  expect(installWindowsIcons(logo())).toEqual(files);
  expect(files.map(({ name }) => name)).toEqual(["icon.ico", "notice-icon.png"]);
  const [icon, notice] = files.map(({ bytes }) => bytes);
  const sizes = [16, 24, 32, 48, 64, 256];
  expect([icon.readUInt16LE(0), icon.readUInt16LE(2), icon.readUInt16LE(4)]).toEqual([0, 1, sizes.length]);
  let offset = 6 + 16 * sizes.length;
  for (const [i, size] of sizes.entries()) {
    const at = 6 + 16 * i;
    const length = icon.readUInt32LE(at + 8);
    expect([icon[at], icon[at + 1], icon.readUInt16LE(at + 4), icon.readUInt16LE(at + 6), icon.readUInt32LE(at + 12)]).toEqual([size % 256, size % 256, 1, 32, offset]);
    const bytes = icon.subarray(offset, offset += length);
    if (size === 256) expect(bytes.equals(notice)).toBe(true);
    expect(bytes.toString("hex", 0, 8)).toBe("89504e470d0a1a0a");
    expect([bytes.readUInt32BE(16), bytes.readUInt32BE(20), bytes[24], bytes[25]]).toEqual([size, size, 8, 6]);
    const pixels = inflateSync(bytes.subarray(41, 41 + bytes.readUInt32BE(33)));
    const alpha = (x: number, y: number) => pixels[y * (1 + size * 4) + 1 + x * 4 + 3];
    expect([alpha(0, 0), alpha(size - 1, 0), alpha(0, size - 1), alpha(size - 1, size - 1)]).toEqual([0, 0, 0, 0]);
    let top = size, bottom = -1, left = size, right = -1;
    for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) if (alpha(x, y) > 0) {
      top = Math.min(top, y); bottom = Math.max(bottom, y); left = Math.min(left, x); right = Math.max(right, x);
    }
    // The logo is centred, and it is a little higher than it is wide.
    expect(Math.abs(top - (size - 1 - bottom))).toBeLessThanOrEqual(1);
    expect(Math.abs(left - (size - 1 - right))).toBeLessThanOrEqual(1);
    expect((bottom - top + 1) / size).toBeGreaterThanOrEqual(.92);
    // The canvas cuts no dot: an edge pixel is never full.
    for (let i = 0; i < size; i++) expect(Math.max(alpha(i, 0), alpha(i, size - 1), alpha(0, i), alpha(size - 1, i))).toBeLessThan(255);
    // Between the dots of the logo's middle.
    if (size === 256) expect(alpha(128, 128)).toBe(0);
  }
  expect(offset).toBe(icon.length);
});

test("a change to the Windows icon leaves the pixels of the other icons as they are", () => {
  const pixels = [...installIcons(logo()).map(({ bytes }) => bytes), installMacosIcon(logo())]
    .map(bytes => createHash("sha256").update(inflateSync(bytes.subarray(41, 41 + bytes.readUInt32BE(33)))).digest("hex").slice(0, 16));
  expect(pixels).toEqual(["01eb0675e458679b", "f4c34546660983e8", "8f128d83389911a7", "245cd05c3aac4061", "3ace3aa5a811b29d"]);
});

test("the title matches the overlay bar or the docked panel, with a standalone fallback", () => {
  const theme = `
    --theme-page: light-dark(#ffffff, #111111);
    --theme-panel: light-dark(var(--theme-page), #222222);
    --theme-docked-panel: light-dark(#eeeeee, var(--theme-panel));
    --theme-brand: #123456;
  `;
  expect(installThemeMeta(theme)).toBe([
    '<meta name="theme-color" content="#ffffff" data-light="#ffffff" data-dark="#111111" media="(display-mode: window-controls-overlay)">',
    '<meta name="theme-color" content="#eeeeee" data-light="#eeeeee" data-dark="#222222">',
  ].join("\n"));
  expect(installManifest(theme)).toMatchObject({
    id: "/", start_url: "/", scope: "/", display: "standalone", display_override: ["window-controls-overlay"],
    theme_color: "#eeeeee", background_color: "#ffffff",
  });
});
