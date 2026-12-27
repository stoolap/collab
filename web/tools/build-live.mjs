import { build } from 'vite';
import { publishLive } from './live-package.mjs';

const [stage, dest] = process.argv.slice(2);
process.env.COLLAB_WEB_LIVE = '1';
await build({ build: { outDir: stage, emptyOutDir: true } });
publishLive(stage, dest);

// Only the desktop build with the terminal tab names this directory, outside the page. vite.config.ts writes the licences there.
if (process.env.COLLAB_CONSOLE_DIR) {
  await build({
    configFile: false,
    publicDir: false,
    build: {
      outDir: process.env.COLLAB_CONSOLE_DIR,
      emptyOutDir: false,
      rollupOptions: {
        input: 'tools/console-xterm.ts',
        preserveEntrySignatures: 'strict',
        output: { entryFileNames: 'console-xterm.js', assetFileNames: 'console-xterm[extname]' },
      },
    },
  });
}
