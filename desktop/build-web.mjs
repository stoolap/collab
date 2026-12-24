import '../web/tools/check-node.mjs';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const [out] = process.argv.slice(2);
const root = fileURLToPath(new URL('../', import.meta.url));
const source = join(root, 'web');
const logo = 'src/app/logo.svg';
const windows = process.env.CARGO_CFG_TARGET_OS === 'windows';
const macos = process.env.CARGO_CFG_TARGET_OS === 'macos';
const dest = join(out, 'web');
const stamp = join(out, 'web-build-key');
const desktopFiles = new Set(['shell.html', 'shell.css', 'shell.js', 'lost.html', 'lost.js', 'projects.html', 'projects.css', 'projects.js',
  'tabs.html', 'tabs.css', 'tabs.js', 'tab-state.js', 'tab-tip.html', 'tab-tip.css', 'tab-tip.js']);

function webFiles() {
  return ['package.json', 'package-lock.json', 'tsconfig.json', 'vite.config.ts',
    ...readdirSync(source).filter(name => name.endsWith('.html')), 'src', 'tools',
    ...['public', 'registry.json', 'fixtures'].filter(name => existsSync(join(source, name)))];
}

function fingerprint(base, paths, context = []) {
  const hash = createHash('sha256').update(JSON.stringify(context));
  function add(path) {
    const full = join(base, path);
    const kind = lstatSync(full);
    hash.update(JSON.stringify([path, kind.isDirectory()]));
    if (kind.isDirectory()) {
      for (const name of readdirSync(full).sort()) add(join(path, name));
    } else if (kind.isFile()) {
      hash.update(createHash('sha256').update(readFileSync(full)).digest());
    } else throw new Error(`Expected a regular build file or directory: ${full}`);
  }
  for (const path of paths.sort()) add(path);
  return hash.digest('hex');
}

function inputKey(files) {
  const environment = ['NODE_ENV', 'NODE_OPTIONS', 'BROWSERSLIST', 'BROWSERSLIST_ENV', 'BROWSERSLIST_CONFIG'].map(name => process.env[name]);
  return fingerprint(root, [logo, 'desktop/build.rs', 'desktop/build-web.mjs', 'web/build.sh', 'web/deps.sh',
    ...files.map(name => join('web', name))], [process.version, process.platform, process.arch, windows, macos, ...environment]);
}

function record(key) {
  const files = readdirSync(dest).filter(name => !desktopFiles.has(name)).map(name => join('web', name));
  if (windows) files.push('icon.ico');
  if (macos) files.push('icon-macos.png');
  return `${key}\n${fingerprint(out, files)}\n`;
}

function cached(key) {
  try {
    return readFileSync(stamp, 'utf8') === record(key);
  } catch {
    return false;
  }
}

function buildWindows(files) {
  const scratch = mkdtempSync(join(out, 'web-build-'));
  const work = join(scratch, 'source');
  try {
    mkdirSync(work);
    for (const name of files) cpSync(join(source, name), join(work, name), { recursive: true });
    // cmd receives only constants. Paths go through the working directory or the environment.
    process.env.npm_config_cache = join(out, 'npm-cache');
    execFileSync('cmd.exe', ['/d', '/c', 'npm.cmd', 'ci', '--ignore-scripts', '--include=dev', '--no-audit', '--no-fund'], { cwd: work, stdio: 'inherit' });
    process.env.COLLAB_WEB_LOGO = join(root, logo);
    execFileSync(process.execPath, ['tools/build-live.mjs', join(scratch, 'stage'), dest], { cwd: work, stdio: 'inherit' });
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }

  // One 192 × 192 PNG entry in an ICO directory. Keep it out of the Web package.
  const png = readFileSync(join(dest, 'assets', 'icon-192.png'));
  const header = Buffer.from([0, 0, 1, 0, 1, 0, 192, 192, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 22, 0, 0, 0]);
  header.writeUInt32LE(png.length, 14);
  writeFileSync(join(out, 'icon.ico'), Buffer.concat([header, png]));
}

const files = webFiles();
const key = inputKey(files);
if (!cached(key)) {
  // Tauri watches the generated files. Reuse them on Cargo's next check if the bytes still match.
  rmSync(stamp, { force: true });
  rmSync(dest, { recursive: true, force: true });
  // package-macos.sh bundles this app icon. It stays out of the Web package.
  if (macos) process.env.COLLAB_MACOS_ICON = join(out, 'icon-macos.png');
  if (windows) buildWindows(files);
  else execFileSync('sh', [join(source, 'build.sh'), dest], { stdio: 'inherit' });
  if (key === inputKey(webFiles())) {
    const tmp = `${stamp}.tmp`;
    writeFileSync(tmp, record(key));
    renameSync(tmp, stamp);
  }
}
