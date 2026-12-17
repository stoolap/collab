import { readFileSync } from "node:fs";
import { defineConfig } from "vite";
import { licenses } from "./tools/licenses.ts";

const liveOnly = process.env.COLLAB_WEB_LIVE === "1";
const faviconPath = "assets/favicon.svg";
const logo = () => readFileSync(process.env.COLLAB_WEB_LOGO ?? new URL("../src/tui/logo.svg", import.meta.url), "utf8");

function favicon() {
  const theme = readFileSync(new URL("./src/tsp/theme.css", import.meta.url), "utf8");
  const brand = theme.match(/--theme-brand:\s*(#[\da-f]{6})\s*;/i)?.[1];
  if (!brand) throw new Error("Set the SVG favicon color in --theme-brand.");
  return logo().replace('fill="currentColor"', `fill="${brand}"`);
}

export default defineConfig({
  cacheDir: ".vite",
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
      name: "licenses",
      generateBundle() {
        this.emitFile({ type: "asset", fileName: "licenses.txt", source: licenses(process.cwd()) });
      },
    },
  ],
  build: {
    assetsInlineLimit: liveOnly ? 0 : undefined,
    rollupOptions: {
      input: liveOnly ? { live: "live.html" } : { framework: "framework.html", live: "live.html" },
    },
  },
});
