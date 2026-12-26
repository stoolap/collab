import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { defaultClientConditions, defineConfig } from "vite";
import { installSiteIcons } from "./tools/install.ts";
import { checkPublicReplay } from "./tools/public-replay.ts";

const logo = process.env.COLLAB_WEB_LOGO ?? fileURLToPath(new URL("../src/app/logo.svg", import.meta.url));

export default defineConfig({
  base: "./",
  publicDir: false,
  resolve: {
    conditions: ["worker", ...defaultClientConditions],
    alias: [{ find: /^site-logo\.svg(?=\?)/, replacement: logo }],
  },
  plugins: [{
    name: "site-icons",
    // tests/site-check.sh copies the icons folder to the site root.
    generateBundle() {
      for (const { path, bytes } of installSiteIcons(readFileSync(logo, "utf8"))) {
        this.emitFile({ type: "asset", fileName: `icons/${path}`, source: bytes });
      }
    },
  }, {
    name: "paper-kite-recordings",
    generateBundle() {
      const dir = process.env.COLLAB_SITE_RECORDINGS;
      if (!dir) throw new Error("Set COLLAB_SITE_RECORDINGS to the offline fixture directory.");
      for (const file of ["opening.jsonl", "approve.jsonl", "send-back.jsonl"]) {
        const source = readFileSync(join(dir, file), "utf8");
        checkPublicReplay(file, source);
        this.emitFile({ type: "asset", fileName: file, source });
      }
    },
    writeBundle(_, bundle) {
      for (const file of Object.values(bundle)) {
        if (file.type === "chunk") checkPublicReplay(file.fileName, file.code);
        else if (/\.(?:html|js|css)$/.test(file.fileName)) checkPublicReplay(file.fileName, Buffer.from(file.source).toString("utf8"));
      }
    },
  }],
  build: {
    manifest: true,
    rollupOptions: {
      input: "site-replay.html",
    },
  },
});
