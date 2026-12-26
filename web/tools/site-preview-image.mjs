// Draw the picture that a link to the site shows: node tools/site-preview-image.mjs NEW.png
// The colours, the font and the mark are the product's own. Set CHROMIUM to the browser.
import { readFile } from "node:fs/promises";
import { chromium } from "playwright-core";

const [output] = process.argv.slice(2);
if (!output) throw new Error("Usage: node tools/site-preview-image.mjs NEW.png");
const theme = await readFile(new URL("../src/tsp/theme.css", import.meta.url), "utf8");
const mark = await readFile(process.env.COLLAB_WEB_LOGO ?? new URL("../../src/app/logo.svg", import.meta.url), "utf8");

const browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
try {
  const page = await browser.newPage({ viewport: { width: 1200, height: 630 }, colorScheme: "dark" });
  await page.setContent(`<!doctype html>
<html lang="en"><style>${theme}</style><style>
  /* The end of the theme's own stack: on many Linux systems system-ui is the wide DejaVu Sans. */
  :root { color-scheme: dark; --tsp-sans: "Helvetica Neue", Arial, sans-serif; }
  body { box-sizing: border-box; height: 630px; margin: 0; padding: 84px 88px; display: flex; flex-direction: column; justify-content: space-between; background: var(--theme-page); color: var(--theme-text); font-family: var(--theme-sans); }
  p { display: flex; align-items: center; gap: 24px; margin: 0; font-size: 52px; font-weight: 650; letter-spacing: -.018em; }
  svg { width: 108px; height: 102px; color: var(--theme-brand); }
  h1 { margin: 0; font-size: 76px; line-height: 1.175; letter-spacing: -.022em; font-weight: 650; }
  em { display: block; font-style: normal; color: var(--theme-brand); }
</style><p>${mark}collab</p><h1>Your own development team. <em>You decide what merges.</em></h1></html>`);
  await page.screenshot({ path: output });
} finally {
  await browser.close();
}
