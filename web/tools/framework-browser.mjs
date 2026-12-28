// sh web/browser.sh [FAMILY | --family NAME] [http://127.0.0.1:PORT] [corpus-dir shot-dir [kind ...]]
// READER_SHOTS=1 captures inline corpus recordings in Reader at two widths and in both themes.
// PALETTE_SHOTS=1 checks the palette and captures both themes. Pass the SDK corpus and shot directory.
// Without an address, start Vite in this process. No live account is needed.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { launchChromium, onInterrupt } from "./chromium.mjs";
import { browserArgs, browserCorpus, chromiumFamilies, chromiumPath, openChromium } from "./browser-setup.mjs";
import { verifyAddressedPosts } from "./addressed-browser.mjs";
import { verifyBranchSplit } from "./branch-browser.mjs";
import { verifyLiveDiffTail, verifyRecordedChanges } from "./changes-browser.mjs";
import { verifyCorpusTypography } from "./corpus-type-browser.mjs";
import { verifyCursors } from "./cursor-browser.mjs";
import { verifyDockMotion } from "./dock-browser.mjs";
import { verifyDockEdges } from "./dock-edge-browser.mjs";
import { verifyProjectFiles } from "./file-browser.mjs";
import { verifyFileOrigins } from "./file-origin-browser.mjs";
import { uploadFixture, verifyUploads } from "./upload-browser.mjs";
import { verifyInboxSearch, verifyInboxSearchKeys, verifyWebKitInboxGeometry } from "./inbox-search-browser.mjs";
import { verifyComposerActions, verifyEditing, verifyFlow, verifyWrappedField } from "./input-browser.mjs";
import { installKindPage } from "./kind-browser.mjs";
import { verifyActivityEnd, verifyClosingNotes, verifyFoldedLink, verifyReviewCards, verifyComposerLayout, verifyReaderLayout, verifyReviewHeader, verifySpendLayout, verifyWelcomeNotice } from "./layout-browser.mjs";
import { verifySignalCards } from "./notice-browser.mjs";
import { verifyPanelTips } from "./panel-tip-browser.mjs";
import { verifyLiveColors } from "./live-color-browser.mjs";
import { verifyMemberEfforts, verifyMembersPicker, verifyPickerPreviews } from "./member-browser.mjs";
import { verifyMemberSheet } from "./member-sheet-browser.mjs";
import { verifyMessageActions } from "./message-actions-browser.mjs";
import { verifyNotificationSwitch } from "./notify-browser.mjs";
import { ownedCwd } from "./owned-directory.mjs";
import { pageFault } from "./page-faults.mjs";
import { verifyQuestionCard } from "./question-browser.mjs";
import { verifyReading, verifySlowScroll } from "./reading-browser.mjs";
import { captureField, capturePreview, captureRecordings, installRecordingPage, verifyContent,
  verifyGestures, verifyReaderTypography, verifyReplyRhythm, verifyStandalone } from "./recording-browser.mjs";
import { verifyFocusRings, verifyTabbedRing } from "./ring-browser.mjs";
import { verifyScrolling, verifyThoughtScrolling, verifyThoughtSteps } from "./scroll-browser.mjs";
import { verifyTranscriptSelection } from "./selection-browser.mjs";
import { verifySheetMotion } from "./sheet-browser.mjs";
import { verifyApprovalLooks, verifyDeniedOutput, verifyStreamTips, verifyTaskList, verifyWorkPermission, verifyWorkRows, verifyWorkThoughts } from "./work-browser.mjs";
import { capturePalette, verifyDecisionButtons, verifyDisabledHover, verifyKindStyles, verifyRichSpans, verifyStyles } from "./style-browser.mjs";
import { verifyHoverGeometry } from "./hover-browser.mjs";
import { verifyTabRow } from "./tab-row-browser.mjs";
import { verifyNarrowTape } from "./tape-browser.mjs";
import { verifyTaskProgress, verifyTasksPanel } from "./tasks-browser.mjs";
import { verifyBackgroundDetail } from "./background-browser.mjs";
import { verifyThemeMeasures } from "./theme-browser.mjs";
import { verifyToolCopy } from "./tool-copy-browser.mjs";
import { verifyTrayModels } from "./tray-model-browser.mjs";
import { verifyTrayReturn } from "./tray-return-browser.mjs";

const palette = process.env.PALETTE_SHOTS === "1";
const caller = process.env.COLLAB_WEB_BROWSER_CALLER || process.cwd();
const ownWork = ownedCwd(7, "..");
const requests = [], faults = [];
const stop = new AbortController();
let vite, browser, closing, appProfile, scratch, preparing, corpusStatus;
const results = [];
function close() {
  return closing ??= (async () => {
    stop.abort();
    try { await Promise.all([preparing?.catch(() => {}), browser?.close(), vite?.close()]); }
    finally {
      if (appProfile) rmSync(appProfile, { recursive: true, force: true });
      if (scratch) rmSync(scratch, { recursive: true, force: true });
      ownWork?.remove();
    }
  })();
}
const offInterrupt = onInterrupt(close);
try {
  await runChecks(browserArgs(process.argv.slice(2), caller));
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
} finally {
  await close();
  offInterrupt();
  if (corpusStatus) console.log(corpusStatus);
  for (const { name, pass } of results) console.log(`${pass ? "PASS" : "FAIL"} ${name}`);
  if (results.length) {
    const passed = results.filter(({ pass }) => pass).length;
    console.log(`Browser checks: ${passed} passed, ${results.length - passed} failed`);
  }
}

async function check(name, test) {
  try {
    stop.signal.throwIfAborted();
    await test();
    results.push({ name, pass: true });
  } catch (error) {
    console.error(`${name}:`, error);
    results.push({ name, pass: false });
    process.exitCode = 1;
  }
}

async function runChecks({ family, address: base, corpus, shots, kinds }) {
  assert.ok(!palette || !family || family === "styles", "PALETTE_SHOTS belongs to the styles family");
  const checks = family ? [family] : palette ? ["styles"] : chromiumFamilies;
  if (base) assert.match(base, /^http:\/\/127\.0\.0\.1:\d+$/);
  const { chromium } = await import("playwright-core");
  process.env.CHROMIUM = chromiumPath(chromium.executablePath(), caller);
  console.log(`Chromium: ${process.env.CHROMIUM}`);
  const dock = family === "webkit" ? await dockBrowsers() : [];
  const upload = family === "uploads" ? uploadFixture() : undefined;
  assert.ok(!upload || !base, "The upload checks need their own Vite server.");
  if (!base) {
    const { createServer } = await import("vite");
    vite = await createServer({ clearScreen: false, server: { host: "127.0.0.1", port: 0 }, plugins: upload ? [upload.plugin] : [] });
    await vite.listen();
    base = `http://127.0.0.1:${vite.httpServer.address().port}`;
  }
  if (upload) return check(family, async () => {
    browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
    await verifyUploads(base, browser, upload, corpus, shots, stop.signal);
  });
  if (vite && (family === "today" || dock.length)) console.log(`Vite: ${base}`);
  if (family === "today") {
    return check(family, () => todayChecks({ base, corpus, shots, kinds, chromium }));
  }
  if (dock.length) {
    return check(family, async () => {
      for (const { name, driver, executablePath } of dock) {
        browser = await driver.launch({ executablePath });
        try {
          if (name !== "firefox") await check(`${name} transcript selection`, () => verifyTranscriptSelection(base, browser));
          await check(`${name} tabbed focus ring`, () => verifyTabbedRing(base, name, browser));
          await check(`${name} wrapped field`, () => verifyWrappedField(base, name, browser));
          await verifyFileOrigins(base, name, browser);
          await verifyLiveColors(base, name, browser, shots);
          await verifyDockMotion(base, shots, name, browser);
          if (name !== "firefox") await check(`${name} disabled tooltip`, () => verifyPanelTips(base, name, browser, shots));
          if (name !== "firefox") await verifyDockEdges(base, name, browser, shots);
          if (name !== "firefox") await verifyTabRow(base, name, browser, shots);
          if (name !== "firefox") await verifyReading(base, name, browser);
          if (name !== "firefox") await check(`${name} slow scroll`, () => verifySlowScroll(base, name, browser));
          await verifyTrayModels(base, name, browser, shots);
          if (name === "webkit" && corpus) await verifyWebKitInboxGeometry(base, browser, corpus);
        } finally { await browser.close(); browser = undefined; }
      }
    });
  }
  let send;
  try {
    send = await openChromium(() => {
      stop.signal.throwIfAborted();
      // Keep the profile next to the web root so pruning can recover it after SIGKILL.
      return launchChromium({ profileRoot: ownWork?.path, timeout: 60000, onEvent(message) {
        if (message.method === "Network.requestWillBeSent") requests.push(message.params.request.url);
        const fault = pageFault(message);
        if (fault) faults.push(fault);
      } });
    }, resource => { browser = resource; });
  } catch (error) {
    results.push(...checks.map(name => ({ name, pass: false })));
    throw error;
  }
  if (corpus === undefined && checks.some(name => ["styles", "layout", "recordings"].includes(name))) {
    const repo = process.env.COLLAB_WEB_BROWSER_REPO || resolve("..");
    const cache = process.env.COLLAB_WEB_BROWSER_CACHE || "/tmp";
    scratch = mkdtempSync(join(ownWork?.path ?? cache, "browser-checks-"));
    preparing = browserCorpus(repo, cache, scratch, stop.signal);
    try { ({ dir: corpus, status: corpusStatus } = await preparing); }
    catch (error) { corpusStatus = `Corpus: ${error.message}`; }
    stop.signal.throwIfAborted();
    if (shots === undefined) {
      shots = join(scratch, "shots");
      mkdirSync(shots);
    }
  }
  // The lifecycle check waits for this line before checking the live browser profile.
  if (vite) console.log(`Vite: ${base}`);
  for (const name of checks) await check(name, async () => {
    if (preparing && ["styles", "layout", "recordings"].includes(name)) await preparing;
    await chromiumChecks({ base, corpus, shots, kinds, send, family: name });
  });
}

async function todayChecks({ base, corpus, shots, kinds, chromium }) {
  assert.ok(corpus && shots, "Pass the Paper Kite recording directory and the screenshot directory.");
  const captures = ["--rail", "--panels", "--avatars", "--member-bar", "--stream-filter", "--titlebar", "--activity", "--queue", "--usage", "--focus", "--surfaces", "--poll", "--branch", "--connection", "--paired-title", "--working-mark", "--shell-result", "--external"];
  assert.ok(!kinds.length || kinds.length === 1 && captures.includes(kinds[0]),
    `Pass only one today capture after the screenshot directory: ${captures.join(", ")}.`);
  if (kinds[0] === "--titlebar") {
    assert.ok(process.platform === "linux" && process.env.DISPLAY, "--titlebar needs Linux Chromium on an X11 display (use Xvfb for an isolated display)");
    const { verifyTitlebar } = await import("./titlebar-browser.mjs");
    appProfile = mkdtempSync(join(tmpdir(), "collab-titlebar-"));
    browser = await chromium.launchPersistentContext(join(appProfile, "profile"), { executablePath: process.env.CHROMIUM, headless: false,
      env: { ...process.env, XDG_DATA_HOME: join(appProfile, "data") },
      viewport: null, reducedMotion: "reduce", args: ["--window-size=960,720", "--force-device-scale-factor=1"] });
    return verifyTitlebar(base, browser, corpus, shots);
  }
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  if (kinds[0] === "--working-mark") {
    const { verifyWorkingMark } = await import("./working-mark-browser.mjs");
    return verifyWorkingMark(base, browser, corpus, shots);
  }
  if (kinds[0] === "--connection") {
    const { verifyConnection } = await import("./connection-browser.mjs");
    return verifyConnection(base, browser, corpus, shots);
  }
  if (kinds[0] === "--paired-title") {
    const { verifyPairedTitle } = await import("./connection-browser.mjs");
    return verifyPairedTitle(base, browser);
  }
  if (kinds[0] === "--branch") {
    const { verifyCommitIds } = await import("./branch-browser.mjs");
    return verifyCommitIds(base, browser, corpus, shots);
  }
  if (kinds[0] === "--usage") {
    const { verifyContextLegend, verifyMemberDay, verifyUsageTabs } = await import("./usage-browser.mjs");
    await verifyContextLegend(base, browser, corpus, shots);
    await verifyUsageTabs(base, browser, corpus, shots);
    return verifyMemberDay(base, browser, corpus, shots);
  }
  if (kinds[0] === "--activity") {
    const { verifyActivityStream } = await import("./activity-stream-browser.mjs");
    await verifyActivityStream(base, browser, corpus, shots);
    const { verifyActivity } = await import("./activity-browser.mjs");
    return verifyActivity(base, browser, corpus, shots);
  }
  if (kinds[0] === "--queue") {
    const { verifyQueue } = await import("./queue-browser.mjs");
    return verifyQueue(base, browser, corpus, shots);
  }
  if (kinds[0] === "--focus") {
    const { verifyFocusReturn } = await import("./focus-browser.mjs");
    return verifyFocusReturn(base, browser, corpus, shots);
  }
  if (kinds[0] === "--shell-result") {
    const { verifyShellResult } = await import("./shell-result-browser.mjs");
    return verifyShellResult(base, browser, corpus, shots);
  }
  if (kinds[0] === "--external") {
    const { verifyExternal } = await import("./external-browser.mjs");
    return verifyExternal(base, browser, corpus, shots);
  }
  if (kinds[0] === "--surfaces") {
    const { verifySurfaceEdges } = await import("./surface-browser.mjs");
    return verifySurfaceEdges(base, browser, corpus, shots);
  }
  const { captureToday } = await import("./today-browser.mjs");
  return captureToday(base, browser, corpus, shots, kinds[0]);
}

async function dockBrowsers() {
  const { webkit, firefox, chromium } = await import("playwright-core");
  const browsers = Object.entries({ webkit, firefox, chromium }).map(([name, driver]) => ({
    name, driver, executablePath: (name === "chromium" && process.env.CHROMIUM) || driver.executablePath(),
  }));
  const missing = browsers.filter(({ executablePath }) => !existsSync(executablePath));
  if (!missing.length) return browsers;
  const engines = missing.map(({ name, executablePath }) => `${name} (${executablePath})`).join(", ");
  const install = [];
  if (missing.some(({ name }) => name !== "chromium")) install.push("Run npx -y playwright@1.66.1 install webkit firefox.");
  if (missing.some(({ name }) => name === "chromium")) {
    install.push("Set CHROMIUM to a Chromium executable or run npx -y playwright@1.66.1 install chromium.");
  }
  throw new Error(`Missing browser build: ${engines}. ${install.join(" ")}`);
}

async function chromiumChecks({ base, corpus, shots, kinds, send, family }) {
  const run = name => family === name;
  const evaluate = async expression => {
    const result = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
    return result.result.value;
  };
  const capture = async (name, clip) => {
    const { data } = await send("Page.captureScreenshot", { format: "png", clip });
    writeFileSync(join(shots, `${name}.png`), Buffer.from(data, "base64"));
  };
  // Block even a regression's requests before they leave the process. Count the attempts below.
  await send("Network.enable");
  await send("Log.enable");
  await send("Runtime.enable");
  // Chromium checks ARIA, as a screen reader would find it, only while its accessibility tree is on.
  await send("Accessibility.enable");
  await send("Network.setBlockedURLs", { urls: ["*tsp-test-load*"] });
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  await send("Emulation.setEmulatedMedia", { features: [] });
  await send("Page.navigate", { url: "about:blank" });
  requests.length = faults.length = 0;
  await send("Page.navigate", { url: `${base}/framework.html` });
  assert.ok(await evaluate(`(async () => {
    for (let i = 0; i < 100 && !document.querySelector('.tsp-surface'); i++) await new Promise(r => setTimeout(r, 20));
    return !!document.querySelector('.tsp-surface');
  })()`), "the framework page is ready before a family mounts its own surface");
  const ctx = { base, capture, corpus, evaluate, kinds, requests, send, shots };
  if (run("stream-tips")) {
    await installKindPage(ctx);
    return verifyStreamTips(ctx);
  }
  if (run("recordings") || palette) await verifyStandalone(ctx);
  if (run("styles")) await verifyStyles(ctx);
  if (run("styles") || run("layout") || run("recordings")) await installRecordingPage(evaluate);
  if (run("styles")) {
    await verifyDisabledHover(ctx);
    await verifyDecisionButtons(ctx);
    await verifyInboxSearch(ctx);
    await verifyThemeMeasures(evaluate);
    await verifyReaderTypography(ctx);
    await verifyCorpusTypography(ctx);
  }
  if (palette) await capturePalette(ctx);
  else {
    if (run("styles")) await verifyContent(evaluate);
    if (run("layout")) {
      await verifyActivityEnd(ctx);
      await verifyReviewCards(ctx);
      await verifyClosingNotes(ctx);
      await verifyWelcomeNotice(ctx);
      await verifyMemberSheet(ctx);
      await verifyMemberEfforts(ctx);
      await verifyPickerPreviews(ctx);
      await verifyAddressedPosts(ctx);
      await verifyTrayReturn(ctx);
      await verifyReaderLayout(ctx);
      await verifyReplyRhythm(ctx);
      await verifyQuestionCard(ctx);
    }
    const corpusRecords = run("recordings") ? await captureRecordings(ctx) : undefined;
    if (run("input")) await verifyFlow(evaluate);
    const gestures = await installKindPage(ctx);
    if (run("styles")) await verifyHoverGeometry(ctx, gestures);
    if (run("layout")) {
      await verifyStreamTips(ctx);
      await verifyTaskProgress(ctx, gestures);
      await verifyFoldedLink(ctx);
    }
    if (run("styles")) await verifyInboxSearchKeys(ctx, gestures);
    if (run("layout")) await verifySignalCards(ctx, gestures);
    if (run("layout") || run("files")) await verifyProjectFiles(ctx, gestures);
    if (run("styles")) {
      await verifyRichSpans(ctx);
      await verifyCursors(ctx);
      await verifyFocusRings(ctx);
    }
    if (run("recordings")) await capturePreview(ctx, gestures);
    if (run("layout")) {
      await verifyReviewHeader(ctx, gestures);
      await verifySpendLayout(ctx, gestures);
      await verifyMembersPicker(ctx, gestures);
      await verifyNotificationSwitch(ctx, gestures);
      await verifyBranchSplit(ctx, gestures);
      await verifyComposerLayout(ctx, gestures);
      await verifySheetMotion(ctx, gestures);
      await verifyNarrowTape(ctx, gestures);
      await verifyBackgroundDetail(ctx, gestures);
    }
    if (run("recordings")) await verifyGestures(ctx, gestures, corpusRecords);
    if (run("input")) await verifyComposerActions(ctx);
    if (run("layout")) {
      await verifyMessageActions(ctx, gestures);
      await verifyToolCopy(ctx, gestures);
      await verifyThoughtSteps(ctx);
      await verifyApprovalLooks(ctx);
      await verifyWorkRows(ctx);
      await verifyWorkPermission(ctx, gestures);
      await verifyWorkThoughts(ctx, gestures);
      await verifyDeniedOutput(ctx, gestures);
      await verifyRecordedChanges(ctx, gestures);
      await verifyLiveDiffTail(ctx);
      await verifyTaskList(ctx);
      await verifyThoughtScrolling(ctx);
      await verifyScrolling(ctx);
      await verifyTasksPanel(ctx, gestures);
    }
    if (run("input")) await verifyEditing(ctx, gestures);
    if (run("styles")) await verifyKindStyles(ctx, gestures);
    if (run("recordings")) await captureField(ctx);
    // Chromium reports the blocked @import in the hostile stylesheet as a warning.
    assert.deepEqual(faults.filter(fault => !fault.startsWith("javascript warning: @import rules are not allowed here.")), [],
      "the page logged a refused load, an accessibility warning or an error");
  }
}
