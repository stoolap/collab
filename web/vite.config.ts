import { readFileSync } from "node:fs";
import { defineConfig } from "vite";
import { licenses } from "./tools/licenses.ts";

const liveOnly = process.env.COLLAB_WEB_LIVE === "1";

export default defineConfig({
  cacheDir: ".vite",
  plugins: [
    {
      name: "collab-logo",
      transformIndexHtml(html) {
        const slot = "<!-- collab-logo -->";
        if (!html.includes(slot)) return html;
        // Inline the checked-in SVG so currentColor works without a new img-src allowance.
        const svg = readFileSync(process.env.COLLAB_WEB_LOGO ?? new URL("../src/tui/logo.svg", import.meta.url), "utf8");
        return html.replace(slot, () => svg);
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
