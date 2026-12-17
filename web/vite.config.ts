import { defineConfig } from "vite";
import { licenses } from "./src/build/licenses.ts";

const liveOnly = process.env.COLLAB_WEB_LIVE === "1";

export default defineConfig({
  cacheDir: ".vite",
  plugins: [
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
