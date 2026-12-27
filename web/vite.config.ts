/// <reference types="vitest/config" />
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { defaultClientConditions, defineConfig } from "vite";
import { installColors, installIcons, installMacosIcon, installManifest, installThemeMeta, installWindowsIcons, manifestPath } from "./tools/install.ts";
import { consoleLicenses, licenses } from "./tools/licenses.ts";

const liveOnly = process.env.COLLAB_WEB_LIVE === "1";
const faviconPath = "assets/favicon.svg";
const logo = () => readFileSync(process.env.COLLAB_WEB_LOGO ?? new URL("../src/app/logo.svg", import.meta.url), "utf8");

function favicon() {
  const { brand } = installColors();
  return logo().replace('fill="currentColor"', `fill="${brand}"`);
}

export default defineConfig({
  cacheDir: ".vite",
  worker: { format: "es" },
  // Refractor's entity decoder must select its DOM-free worker export.
  resolve: { conditions: ["worker", ...defaultClientConditions] },
  // Vite's page scan does not follow worker entries. Prebundle their imports in dev
  // so opening the first source file does not optimize dependencies and reload the page.
  optimizeDeps: { include: ["refractor/core", "refractor/css", "refractor/markup", "refractor/toml", "refractor/yaml", "refractor/docker"] },
  plugins: [
    {
      name: "collab-logo",
      transformIndexHtml(html) {
        const slot = "<!-- collab-logo -->";
        return {
          // Inline the page logo so it can inherit currentColor.
          html: html.includes(slot) ? html.replace(slot, logo) : html,
          tags: [{ tag: "link", attrs: { rel: "icon", type: "image/svg+xml", href: `/${faviconPath}` }, injectTo: "head" }],
        };
      },
      configureServer(server) {
        server.middlewares.use((req, res, next) => {
          if (req.url !== `/${faviconPath}` && req.url !== "/favicon.ico") return next();
          res.setHeader("Content-Type", "image/svg+xml");
          res.end(favicon());
        });
      },
      generateBundle() {
        this.emitFile({ type: "asset", fileName: faviconPath, source: favicon() });
      },
    },
    {
      name: "collab-install",
      transformIndexHtml(html) {
        const slot = "<!-- install-theme-colors -->";
        return html.includes(slot) ? html.replace(slot, installThemeMeta()) : html;
      },
      configureServer(server) {
        const icons = new Map(installIcons(logo()).map(({ path, bytes }) => [`/${path}`, bytes]));
        server.middlewares.use((req, res, next) => {
          const icon = icons.get(req.url ?? "");
          if (icon) {
            res.setHeader("Content-Type", "image/png");
            return res.end(icon);
          }
          if (req.url !== `/${manifestPath}`) return next();
          res.setHeader("Content-Type", "application/manifest+json");
          res.end(JSON.stringify(installManifest()));
        });
      },
      generateBundle() {
        this.emitFile({ type: "asset", fileName: manifestPath, source: JSON.stringify(installManifest()) });
        for (const { path, bytes } of installIcons(logo())) this.emitFile({ type: "asset", fileName: path, source: bytes });
        // Only the macOS and Windows desktop builds ask for their app icons, at a path outside the page.
        if (process.env.COLLAB_MACOS_ICON) writeFileSync(process.env.COLLAB_MACOS_ICON, installMacosIcon(logo()));
        const windows = process.env.COLLAB_WINDOWS_ICONS;
        if (windows) for (const { name, bytes } of installWindowsIcons(logo())) writeFileSync(join(windows, name), bytes);
      },
    },
    {
      name: "licenses",
      generateBundle() {
        this.emitFile({ type: "asset", fileName: "licenses.txt", source: licenses(process.cwd()) });
        // Only the desktop build with the terminal tab asks for these, at a path outside the page.
        if (process.env.COLLAB_CONSOLE_DIR) writeFileSync(join(process.env.COLLAB_CONSOLE_DIR, "console-licenses.txt"), consoleLicenses(process.cwd()));
      },
    },
  ],
  // Each check runs in a new directory, so it never reuses an entry, and the shared node_modules grows.
  test: { fsModuleCache: false },
  build: {
    assetsInlineLimit: liveOnly ? 0 : undefined,
    rollupOptions: {
      input: liveOnly ? { live: "live.html" } : { framework: "framework.html", live: "live.html" },
    },
  },
});
