# Collab Desktop

## Linux

This crate builds separately from the CLI. Install the WebKitGTK 4.1 and GTK 3 development packages, `pkg-config`, and the Node.js, npm and Perl versions used by `web/build.sh`. The build embeds the same Web package from that script. It does not start a development server.

```sh
cargo run --locked --manifest-path desktop/Cargo.toml
xvfb-run -a cargo nextest run --locked --manifest-path desktop/Cargo.toml
sh desktop/package.sh /tmp/collab-desktop.deb
```

The current window does not attach to a project. The unsigned local package puts `collab-desktop` in `/usr/bin` and its private CLI in `/usr/lib/collab-desktop`. It does not replace an installed `collab` command.

## macOS local package

Use the native Rust toolchain, Apple command-line tools, Node.js, npm and Perl. Install the bundler in a local directory and put it on `PATH`:

```sh
npm install --prefix "$PWD/desktop/target/bundler" --save-exact @tauri-apps/cli@2.12.6
PATH="$PWD/desktop/target/bundler/node_modules/.bin:$PATH" sh desktop/package-macos.sh
```

The result is `desktop/target/macos/release/bundle/macos/Collab.app`. It has an ad hoc signature for local use, not a distribution signature or notarization ticket. The bundle contains `Contents/MacOS/collab-desktop` and its private `Contents/MacOS/collab` CLI. Its icon, `Contents/Resources/Collab.icns`, is drawn from the Collab logo on Apple's 1024 px grid: an 824 px tile with a clear margin. The script takes it from the build script output of the same `cargo build`. To open a specific project and see startup errors, run `Collab.app/Contents/MacOS/collab-desktop PROJECT` from the bundle's parent directory.

## Windows native build

Use the native Rust MSVC toolchain, the Windows SDK, Node.js 22.12+, 24.x, or 26 and later, and npm on `PATH`. `ring` also needs LLVM's `clang` on `PATH` when building for Windows ARM64.

```powershell
cargo build --release --locked --manifest-path desktop/Cargo.toml
```

Cargo builds the same production Web package and embeds a Windows icon made from the Collab logo. It does not require GNU sh, Perl, or the Tauri CLI. npm installs from `web/package-lock.json` in a temporary copy under Cargo's build output directory. Its download cache is `npm-cache` in that output directory and is removed by `cargo clean --manifest-path desktop/Cargo.toml`. No files are written to `web/`. This command builds a native executable, not an installer.

For an unsigned local installer, run these commands in PowerShell from the repository root:

```powershell
npm.cmd install --prefix desktop/target/bundler --no-save --package-lock=false @tauri-apps/cli@2.12.6
$env:PATH = "$PWD\desktop\target\bundler\node_modules\.bin;$env:PATH"
.\desktop\package-windows.ps1
```

The script places the NSIS installer under `desktop/target/windows/<host>/release/bundle/nsis/`. It packages `collab.exe` beside `collab-desktop.exe`, uses the Collab icon, and leaves WebView2 installation to the user. It does not run the installer, sign it, or build an updater.

The desktop build reuses generated Web files only if the inputs and generated files still match. After changing Node versions, run `cargo clean --manifest-path desktop/Cargo.toml` to make Cargo run the build script again.

To compare build cost, use the same toolchain, pinned build CPUs and an empty `CARGO_TARGET_DIR` for each `time cargo build --release --locked` run. Repeat with `--manifest-path desktop/Cargo.toml` and a separate empty target for the desktop. Measure the warm CLI project check separately. Use `stat -c %s` for each release binary and the `.deb`.
