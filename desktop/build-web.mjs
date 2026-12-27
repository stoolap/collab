import '../web/tools/check-node.mjs';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

// build.rs writes its desktop files beside the Web build and names them here. Any other new file builds again.
const [out, ...desktopNames] = process.argv.slice(2);
const desktopFiles = new Set(desktopNames);
const root = fileURLToPath(new URL('../', import.meta.url));
const source = join(root, 'web');
const logo = 'src/app/logo.svg';
const windows = process.env.CARGO_CFG_TARGET_OS === 'windows';
const macos = process.env.CARGO_CFG_TARGET_OS === 'macos';
// build.rs names this directory, outside the Web page, for an app with the terminal tab.
const terminal = process.env.COLLAB_CONSOLE_DIR;
const dest = join(out, 'web');
const stamp = join(out, 'web-build-key');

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
    ...files.map(name => join('web', name))], [process.version, process.platform, process.arch, windows, macos, Boolean(terminal), ...environment]);
}

function record(key) {
  const files = readdirSync(dest).filter(name => !desktopFiles.has(name)).map(name => join('web', name));
  if (windows) files.push('icon.ico', 'notice-icon.png');
  if (macos) files.push('icon-macos.png');
  if (terminal) files.push(relative(out, terminal));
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
}

const files = webFiles();
const key = inputKey(files);
if (!cached(key)) {
  // Tauri watches the generated files. Reuse them on Cargo's next check if the bytes still match.
  rmSync(stamp, { force: true });
  rmSync(dest, { recursive: true, force: true });
  // The package scripts bundle these app icons. They stay out of the Web package.
  if (macos) process.env.COLLAB_MACOS_ICON = join(out, 'icon-macos.png');
  if (windows) process.env.COLLAB_WINDOWS_ICONS = out;
  if (terminal) {
    rmSync(terminal, { recursive: true, force: true });
    mkdirSync(terminal);
  }
  if (windows) buildWindows(files);
  else execFileSync('sh', [join(source, 'build.sh'), dest], { stdio: 'inherit' });
  if (key === inputKey(webFiles())) {
    const tmp = `${stamp}.tmp`;
    writeFileSync(tmp, record(key));
    renameSync(tmp, stamp);
  }
}
