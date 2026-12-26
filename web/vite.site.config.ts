import { readFileSync } from "node:fs";
import { join } from "node:path";
import { defaultClientConditions, defineConfig } from "vite";
import { checkPublicReplay } from "./tools/public-replay.ts";

export default defineConfig({
  base: "./",
  publicDir: false,
  resolve: { conditions: ["worker", ...defaultClientConditions] },
  plugins: [{
    name: "paper-kite-recordings",
    generateBundle(_, bundle) {
      const dir = process.env.COLLAB_SITE_RECORDINGS;
      if (!dir) throw new Error("Set COLLAB_SITE_RECORDINGS to the offline fixture directory.");
      for (const file of ["approve.jsonl", "send-back.jsonl"]) {
        const source = readFileSync(join(dir, file), "utf8");
        checkPublicReplay(file, source);
        this.emitFile({ type: "asset", fileName: file, source });
      }
      for (const file of Object.values(bundle)) {
        if (file.type === "chunk") checkPublicReplay(file.fileName, file.code);
        else if (/\.(?:html|js|css)$/.test(file.fileName)) checkPublicReplay(file.fileName, Buffer.from(file.source).toString("utf8"));
      }
    },
  }],
  build: {
    manifest: true,
    rollupOptions: {
      input: ["site-replay.html", "src/pages/site-replay.ts"],
      preserveEntrySignatures: "strict",
    },
  },
});
