import { build } from 'vite';
import { publishLive } from './live-package.mjs';

const [stage, dest] = process.argv.slice(2);
process.env.COLLAB_WEB_LIVE = '1';
await build({ build: { outDir: stage, emptyOutDir: true } });
publishLive(stage, dest);
