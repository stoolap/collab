import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const local = path => import(pathToFileURL(join(process.cwd(), path)).href);
const { createServer } = await local('node_modules/vite/dist/node/index.js');
const { chromium } = await local('node_modules/playwright-core/index.mjs');
const { onInterrupt } = await local('tools/chromium.mjs');
const { chromiumPath } = await local('tools/browser-setup.mjs');
export const { installKindPage } = await local('tools/kind-browser.mjs');
export const { corpusScene } = await local('tools/recording-browser.mjs');
export const { withScene } = await local('tools/today-browser.mjs');

export async function routeProjects(page, repo) {
  const [html, logo] = await Promise.all(['desktop/pages/projects.html', 'src/app/logo.svg']
    .map(file => readFile(join(repo, file), 'utf8')));
  const body = html.replace('<!-- live-styles -->', '<link rel="stylesheet" href="/src/pages/live.css">')
    .replace('<!-- collab-logo -->', () => logo);
  await page.route('**/projects.html*', route => route.fulfill({ contentType: 'text/html', body }));
  for (const file of ['projects.js', 'projects.css', 'shell.css', 'address-notice.js', 'context-menu.js', 'window-theme.js']) {
    await page.route(`**/${file}`, route => route.fulfill({ path: join(repo, 'desktop', 'pages', file) }));
  }
}

export async function withBrowser(repo, run) {
  let vite, browser, closing;
  const close = () => closing ??= Promise.all([browser?.close(), vite?.close()]);
  const stop = onInterrupt(close);
  try {
    vite = await createServer({ clearScreen: false, server: { host: '127.0.0.1', port: 0 } });
    await vite.listen();
    const base = `http://127.0.0.1:${vite.httpServer.address().port}`;
    browser = await chromium.launch({ executablePath: chromiumPath(chromium.executablePath(), repo) });
    return await run({ base, browser });
  } finally {
    await close();
    stop();
  }
}
