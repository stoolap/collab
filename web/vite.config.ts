import { defineConfig } from "vite";

export default defineConfig({
  cacheDir: ".vite",
  build: {
    rollupOptions: {
      input: { main: "index.html", catalog: "catalog.html" },
      // Radix marks its modules "use client" for server rendering; a browser-only bundle has nothing to keep
      onwarn(warning, warn) { if (warning.code !== "MODULE_LEVEL_DIRECTIVE") warn(warning); },
    },
  },
});
