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

export function installColors() {
  const theme = readFileSync(new URL("../src/tsp/theme.css", import.meta.url), "utf8");
  const colors = theme.match(/--theme-page:\s*light-dark\((#[\da-f]{6}),\s*(#[\da-f]{6})\)\s*;/i);
  const brand = theme.match(/--theme-brand:\s*(#[\da-f]{6})\s*;/i)?.[1];
  if (!colors || !brand) throw new Error("Set --theme-page and --theme-brand in the theme.");
  return { light: colors[1], dark: colors[2], brand };
}

export function installIcons(svg: string) {
  const { brand, dark } = installColors();
  return iconSizes.map(({ path, size, maskable }) => ({ path, bytes: installIcon(svg, brand, dark, size, !!maskable) }));
}

export function installManifest() {
  const { light } = installColors();
  return {
    id: "/",
    name: "Collab",
    short_name: "Collab",
    start_url: "/",
    scope: "/",
    display: "standalone",
    theme_color: light,
    background_color: light,
    icons,
  };
}
