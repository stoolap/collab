import { defineConfig } from "vite";
import { licenses } from "./src/build/licenses.ts";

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
    rollupOptions: {
      input: { main: "index.html", catalog: "catalog.html", frame: "frame.html", replay: "replay.html", tsp: "tsp.html", framework: "framework.html" },
      // Radix marks its modules "use client" for server rendering; a browser-only bundle has nothing to keep
      onwarn(warning, warn) { if (warning.code !== "MODULE_LEVEL_DIRECTIVE") warn(warning); },
    },
  },
});
