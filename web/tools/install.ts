import { readFileSync } from "node:fs";
import { installIcon } from "./install-icon.ts";

export const manifestPath = "assets/manifest.webmanifest";
export const touchIcon = "assets/apple-touch-icon.png";
const iconSizes = [
  { path: touchIcon, size: 180 },
  { path: "assets/icon-192.png", size: 192 },
  { path: "assets/icon-512.png", size: 512 },
  { path: "assets/maskable-512.png", size: 512, maskable: true },
];

export const icons = [
  ...iconSizes.slice(1).map(({ path, size, maskable }) => ({
    src: `/${path}`, sizes: `${size}x${size}`, type: "image/png", purpose: maskable ? "maskable" : "any",
  })),
  { src: "/assets/favicon.svg", sizes: "any", type: "image/svg+xml", purpose: "any" },
];

export function installColors(theme = readFileSync(new URL("../src/tsp/theme.css", import.meta.url), "utf8")) {
  const page = theme.match(/--theme-page:\s*light-dark\((#[\da-f]{6}),\s*(#[\da-f]{6})\)\s*;/i);
  const panel = theme.match(/--theme-panel:\s*light-dark\((?:#[\da-f]{6}|var\(--theme-page\)),\s*(#[\da-f]{6}|var\(--theme-page\))\)\s*;/i);
  const dockedPanel = theme.match(/--theme-docked-panel:\s*light-dark\((#[\da-f]{6}),\s*var\(--theme-panel\)\)\s*;/i);
  const brand = theme.match(/--theme-brand:\s*(#[\da-f]{6})\s*;/i)?.[1];
  if (!page || !panel || !dockedPanel || !brand) throw new Error("Set --theme-page, --theme-panel, --theme-docked-panel and --theme-brand in the theme.");
  return {
    page: { light: page[1], dark: page[2] },
    dockedPanel: { light: dockedPanel[1], dark: panel[1].startsWith("#") ? panel[1] : page[2] },
    brand,
  };
}

export function installThemeMeta(theme?: string) {
  const { page, dockedPanel } = installColors(theme);
  const meta = ([scheme, color]: [string, string], mode = "") =>
    `<meta name="theme-color" content="${color}" media="${mode}(prefers-color-scheme: ${scheme})">`;
  return [
    ...Object.entries(page).map(entry => meta(entry, "(display-mode: window-controls-overlay) and ")),
    ...Object.entries(dockedPanel).map(entry => meta(entry)),
  ].join("\n");
}

export function installIcons(svg: string) {
  const { brand, page } = installColors();
  return iconSizes.map(({ path, size, maskable }) => ({ path, bytes: installIcon(svg, brand, page.dark, size, !!maskable) }));
}

export function installManifest(theme?: string) {
  const { page, dockedPanel } = installColors(theme);
  return {
    id: "/",
    name: "collab",
    short_name: "collab",
    start_url: "/",
    scope: "/",
    display: "standalone",
    display_override: ["window-controls-overlay"],
    theme_color: dockedPanel.light,
    background_color: page.light,
    icons,
  };
}
