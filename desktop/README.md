# Collab Desktop

Run `sh desktop/check.sh` from the repository root to check the desktop pages and Rust crate. If the locked Web dependencies are not cached, run `sh web/check.sh` first, or set `COLLAB_WEB_DEPS_CACHED_ONLY=0` so that the desktop check installs them. On Windows, run it in Git Bash.

Page sources are in `desktop/pages/`. The build keeps their names at the root of the embedded Web package.

## Linux

This crate builds separately from the CLI. Install the WebKitGTK 4.1 and GTK 3 development packages, `pkg-config`, and the Node.js, npm and Perl versions used by `web/build.sh`. The build embeds the same Web package from that script. It does not start a development server.

```sh
cargo run --locked --manifest-path desktop/Cargo.toml
cargo nextest run --locked --manifest-path desktop/Cargo.toml
sh desktop/package/package.sh /tmp/collab-desktop.deb
```

The window tests need `Xvfb`. Each one starts its own display, so no window opens on your screen. The SSH tests need `/usr/sbin/sshd`; without it they pass and test nothing. On Ubuntu, `sudo apt install libgtk-3-dev libwebkit2gtk-4.1-dev openssh-server pkg-config xvfb` installs all of them.

The unsigned local package adds **Collab** to your applications menu. It puts `collab-desktop` in `/usr/bin` and its private CLI in `/usr/lib/collab-desktop`. If `/usr/bin/collab` does not exist, the package links it to that CLI, so `collab` works in a new terminal.

On each system, the package script builds the app first and then embeds the app's Web page in the CLI. The packaged `collab` can do what the release CLI can do, `collab web serve` included. The script then runs `tests/release-smoke.sh` on that CLI: it starts a trial group in a temporary folder and compares each file of the page over loopback. The check needs Git and `curl`; on Windows it uses the Git Bash of Git for Windows. Package builds also need Python 3 to generate `rust-licenses.txt` for the app and CLI. On Windows, the build can take a file already generated for that target with `-RustLicenses FILE` instead.

The Linux app does not attach dropped files; paste them into the composer instead.

### The terminal command

An installed app keeps `collab` in a terminal on the CLI of the package, so that both use one version. It checks this at each start:

- On macOS, an app in `/Applications` or `~/Applications` links `~/.local/bin/collab` to its CLI. If a new terminal does not have that folder on `PATH`, Collab adds one line, marked `# added by Collab`, to the settings file of your zsh, bash or fish. An app in another place changes nothing and asks you to move it.
- On Linux, the app replaces `~/.local/bin/collab` only if a Collab CLI from `install.sh` is there, because that file comes before `/usr/bin/collab`.
- The earlier CLI stays beside the link as `collab.before-desktop`. A newer CLI, a file that is not from Collab and your own link stay as they are.

The start window shows what changed. **Undo** puts the earlier CLI back, or removes the link and the line, and later starts do not link it again. After you dismiss the card, **Terminal command…** in the start window opens it again. On Windows, the app does not change the terminal command.

To remove Collab from a Mac, choose **Undo** first, quit Collab, and then move the app to the Trash. If you delete the app without **Undo**, `~/.local/bin/collab` points to a missing file. Then delete that link and the marked line yourself. To get the earlier CLI back, rename `~/.local/bin/collab.before-desktop` to `collab`. On Linux, also choose **Undo** before you remove the package if the app linked `~/.local/bin/collab`. Your projects and settings stay in `~/.collab`.

### Linux release package

On x86-64, build the package and its separate checksum record. Sign the record from the maintainer's terminal with the approved release key; the package build does not use a signing key. The Desktop record is separate from the standalone CLI archives' `SHA256SUMS`.

```sh
deb=collab-desktop-x86_64-unknown-linux-gnu.deb
sh desktop/package/package.sh --release "$deb" &&
minisign -S -s "$RELEASE_SIGNING_KEY" -m "$deb.sha256"
```

Before installing or upgrading, verify the signature with a trusted Collab release public key, then check the package against the signed record. Install or upgrade with the system package manager; Collab does not launch it.

```sh
minisign -V -P "$RELEASE_PUBLIC_KEY" -m "$deb.sha256" &&
sha256sum --strict --check "$deb.sha256" &&
sudo apt install "./$deb"
```

## macOS local package

Use the native Rust toolchain, Apple command-line tools, Node.js, npm and Perl. Install the bundler in a local directory and put it on `PATH`:

```sh
npm install --prefix "$PWD/desktop/target/bundler" --save-exact @tauri-apps/cli@2.12.6
PATH="$PWD/desktop/target/bundler/node_modules/.bin:$PATH" sh desktop/package/package-macos.sh
```

The result is `desktop/target/macos/release/bundle/macos/Collab.app`. It has an ad hoc signature for local use, not a distribution signature or notarization ticket. The bundle contains `Contents/MacOS/collab-desktop` and its private `Contents/MacOS/collab` CLI. Its icon, `Contents/Resources/Collab.icns`, is drawn from the Collab logo on Apple's 1024 px grid: an 824 px tile with a clear margin. The script takes it from the build script output of the same `cargo build`. To open a specific project and see startup errors, run `Collab.app/Contents/MacOS/collab-desktop PROJECT` from the bundle's parent directory.

### macOS release package

`--release` builds `Collab.app` with the updater turned on, a `.dmg` for the first installation, and `Collab.app.tar.gz` with its `.sig` for updates. The update address and public key are in `desktop/updater.conf.json`. The script stops before the build while the key is empty. It takes the Developer ID identity, the Apple notary account and the update key from Tauri's environment variables: `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`, `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Set `APPLE_CERTIFICATE` and `APPLE_CERTIFICATE_PASSWORD` when the certificate is not in the keychain.

```sh
sh desktop/package/package-macos.sh --release &&
sh desktop/package/verify-macos.sh VERSION "$APPLE_TEAM_ID"
```

`verify-macos.sh` checks that the app, its CLI, the `.dmg` and the updater package hold the same version, that the update signature matches the public key and that version, and that both binaries have the team's Developer ID signature, the hardened runtime and a notarization ticket.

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
.\desktop\package\package-windows.ps1
```

The script places the NSIS installer under `desktop/target/windows/<host>/release/bundle/nsis/`. It packages the CLI as `bin\collab.exe`, uses the Collab icon, and leaves WebView2 installation to the user. The installer puts only that `bin` folder on the user's PATH, so a new terminal finds `collab`. If `%LOCALAPPDATA%\Programs\collab` from `install.ps1` is on PATH, `bin` takes its place unless that CLI is newer; its file stays. The uninstaller takes the entry back and restores the earlier one if nobody changed it since. It does not run the installer, sign it, or build an updater.

The release build passes `-StageDirectory` to collect the unsigned binaries and relocatable NSIS inputs in a new directory. It supplies the stage's file names and SHA-256 hashes to the signing job separately from the files. `prepare-windows-nsis.ps1` verifies the portable compiler and the Tauri plugin before the signing session. `sign-windows-nsis.ps1` also pins the relocated Tauri NSIS program and its generated includes; Collab's includes must match the release checkout. It signs the desktop executable and packaged CLI, signs the uninstaller as NSIS generates it, and signs `nsis-output.exe` last. It does not build the CLI or desktop, install a dependency, or sign an updater artifact. The separately distributed CLI is not the packaged CLI: it keeps its own updater. When Tauri changes the NSIS program, review the generated program before updating its pin, then run `tests/windows-nsis-signing.ps1` with an unsigned stage and the verified NSIS toolset.

## Release draft

From v0.9.0, a pushed `v*` tag starts one release workflow. It opens one draft
after all six standalone CLI archives, the arm64 Mac `.dmg` and updater package,
the x64 Linux `.deb`, and the x64 and ARM64 Windows installers are ready.
The Linux package has its own checksum record; the CLI `SHA256SUMS` covers only
the six archives.

Before tagging, set the desktop public key in `desktop/updater.conf.json` and
check the [signing settings](#signing-settings).

The signing job signs both architectures in one session without access to the
updater key. Separate jobs with no signing credentials verify the installer and
standalone CLI signatures. Each job runs a silent installation on a disposable
runner to check the installed binaries and uninstaller. The updater job signs
the verified installer bytes for Tauri. If an expected file, signer, timestamp,
version, or updater signature is wrong, the workflow stops without opening a draft.

On the maintainer's machine, `release/publish.py publish` verifies the draft and
signs the CLI and Linux checksum records with Minisign. After confirmation it
uploads `latest.json` last and publishes. The command needs Node.js and `dpkg-deb`
in addition to the CLI release tools. CI never publishes.

### Signing settings

| Name | Where it is set on GitHub |
| --- | --- |
| `CERTUM_ACCOUNT`, `CERTUM_TOTP_SEED` | organization secrets that this repository can read |
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_TEAM_ID`, `APPLE_ID`, `APPLE_PASSWORD` | organization secrets that this repository can read |
| `WINDOWS_SIGNER_SHA256` | organization variable: the SHA-256 fingerprint of the Authenticode signing certificate |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | secrets of this repository only |

A repository or environment value with the same name replaces the organization
value. Do not add one. Never put a secret in a variable, and never copy the
update private key to a signing machine.

No signing job asks for an approval. The jobs still name the environments
`windows-signing` and `desktop-release`. If one does not exist, GitHub creates
it at the first run, with no secrets and no rules.

This setup does not protect against someone who can push to this repository:

- The secrets are available to every workflow in the repository, on every
  branch. Anyone with write access can push a workflow that reads them, or push
  a `v*` tag that signs with them. A pull request from a fork gets no secrets.
- A leaked Certum or Apple credential can be revoked. A leaked update key
  cannot: every installed app trusts it until a new version replaces its key.

An owner can add two separate things under Settings → Environments. Neither
needs a workflow change:

- **An approval:** add a required reviewer to the environment. Only the jobs
  that name that environment then wait. Any other workflow can still read the
  secrets.
- **Protection of the secrets:** put each secret in the environment of the job
  that uses it, and allow only `v*` tags there. Then delete the repository
  copy and take away this repository's access to the organization copy. The
  Windows signing rehearsal runs on `main`, so the tag rule stops its `sign`
  job.

The desktop build reuses generated Web files only if the inputs and generated files still match. After changing Node versions, run `cargo clean --manifest-path desktop/Cargo.toml` to make Cargo run the build script again.

To compare build cost, use the same toolchain, pinned build CPUs and an empty `CARGO_TARGET_DIR` for each `time cargo build --release --locked` run. Repeat with `--manifest-path desktop/Cargo.toml` and a separate empty target for the desktop. Measure the warm CLI project check separately. Use `stat -c %s` for each release binary and the `.deb`.
