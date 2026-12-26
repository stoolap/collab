import { readFileSync } from "node:fs";
import { bareIcon, ico, installIcon } from "./install-icon.ts";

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
  const meta = ({ light, dark }: typeof page, mode = "") =>
    `<meta name="theme-color" content="${light}" data-light="${light}" data-dark="${dark}"${mode}>`;
  return [
    meta(page, ' media="(display-mode: window-controls-overlay)"'),
    meta(dockedPanel),
  ].join("\n");
}

export function installIcons(svg: string) {
  const { brand, page } = installColors();
  return iconSizes.map(({ path, size, maskable }) => ({ path, bytes: installIcon(svg, brand, page.dark, size, !!maskable) }));
}

// The macOS app icon: Apple's 1024 px grid puts an 824 px tile in its middle.
export function installMacosIcon(svg: string) {
  const { brand, page } = installColors();
  return installIcon(svg, brand, page.dark, 1024, false, 824);
}

// The Windows app icon in the sizes that Windows asks for, and the picture of its notifications.
export function installWindowsIcons(svg: string) {
  const { brand } = installColors();
  const images = [16, 24, 32, 48, 64, 256].map(size => ({ size, bytes: bareIcon(svg, brand, size) }));
  return [
    { name: "icon.ico", bytes: ico(images) },
    { name: "notice-icon.png", bytes: images[images.length - 1].bytes },
  ];
}

// The site's bitmap icons, at their paths under the site root.
export function installSiteIcons(svg: string) {
  const { brand } = installColors();
  return [
    { path: "favicon.ico", bytes: ico([16, 32, 48].map(size => ({ size, bytes: bareIcon(svg, brand, size) }))) },
    ...installIcons(svg).filter(({ path }) => path === touchIcon),
  ];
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
