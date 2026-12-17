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
      input: { framework: "framework.html" },
    },
  },
});
