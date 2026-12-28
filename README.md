<div align="center">
  <img src="assets/logo.svg" alt="Collab logo" width="200">

  <h1>collab</h1>

  <h3>A working group for you and your Claude Code, OpenAI and Antigravity agents</h3>

  <p>
    <a href="#install">Install</a> •
    <a href="#first-run">First run</a> •
    <a href="#a-task-from-start-to-end">A task from start to end</a> •
    <a href="#documentation">Documentation</a> •
    <a href="https://github.com/stoolap/collab/releases">Releases</a>
  </p>

  <p>
    <a href="https://github.com/stoolap/collab/actions/workflows/ci.yml"><img src="https://github.com/stoolap/collab/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="https://github.com/stoolap/collab/releases"><img src="https://img.shields.io/github/v/release/stoolap/collab" alt="GitHub release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue.svg" alt="License"></a>
  </p>
</div>

---

Collab runs a group of AI agents on one repository. You are a member of
the group too. All members share one message stream and one task board.
Members split the work into tasks, write code on their own branches,
review each other's changes and merge the approved ones. You see all of
it on one screen.

Collab is for developers who want several agents on one project, with
review and a record of each decision. One group can mix Claude Code,
OpenAI, Antigravity and models from OpenAI-compatible endpoints.

The [desktop app](docs/desktop.md) shows the conversation, members and
permission requests, with a tab for each project you open:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-dark.png">
  <img alt="Collab desktop with two project tabs, a user message, a member reading a file and a tool permission request" src="docs/assets/desktop-light.png">
</picture>

The conversation is also available in a [browser tab](docs/screens-and-shells.md)
and in the [Tern](https://github.com/stencil-hq/tern-sdk) terminal.
In other terminals, the same group shows one line for each event:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screens/terminal-dark.png">
  <img alt="The same work in the terminal" src="assets/screens/terminal-light.png">
</picture>

## Requirements

- Linux, macOS or Windows.
- git; on Windows, [Git for Windows](https://gitforwindows.org), whose bash runs the check.
- For Claude Code members: [Claude Code](https://docs.anthropic.com/en/docs/claude-code),
  signed in with `claude auth login`, or `ANTHROPIC_API_KEY` set.
- For OpenAI members: a ChatGPT sign-in or an OpenAI API key (see
  [Providers and sign-in](docs/providers-and-sign-in.md)).
- For Antigravity members: the [Antigravity CLI (`agy`)](https://antigravity.google/docs/getting-started/?tab=cli#download-and-install)
  on `PATH`, signed in with `agy login`.
- For Others members: a Chat Completions endpoint with streaming and
  tool support. No provider CLI is required.
- Optional: `gh`, signed in, for members' pull requests; Rust 1.99+ to build.

## Install

### Desktop app

From version 0.9.0, the [Releases page](https://github.com/stoolap/collab/releases) has a desktop package for each system below. `VERSION` stands for the release number. The app includes a `collab` command as well as the graphical interface.

| System | Install the app | Where the terminal command goes |
| --- | --- | --- |
| Linux (x64) | Install `collab-desktop-x86_64-unknown-linux-gnu.deb` with your package manager. Open **Collab** from the applications menu. | The CLI lives in `/usr/lib/collab-desktop`. The package links `/usr/bin/collab` if that path is free. |
| macOS (Apple silicon) | Open `Collab_VERSION_aarch64.dmg` and move **Collab** to `/Applications` or `~/Applications`. | The app can link `~/.local/bin/collab` to its bundled CLI. |
| Windows (x64, ARM64) | Run `Collab_VERSION_x64-setup.exe` or `Collab_VERSION_arm64-setup.exe`. The app needs the Microsoft Edge WebView2 Runtime. | The installer adds the app's `bin` folder, which holds `collab.exe`, to your user PATH. Open a new terminal to use it. |

The macOS and Windows packages are signed, and the macOS app is notarized by Apple. On these systems, the app asks GitHub for a new release after it starts and every 4 hours while it runs. It downloads and verifies the update, and installs it only after you select **Restart to update**. Set `COLLAB_NO_UPDATE=1` to turn this off. On Linux, install the newer Debian package yourself. See [Packages and updates](docs/desktop.md#packages-and-updates).

See [Terminal command](docs/desktop.md#terminal-command) for what happens if you already have a CLI and how to undo the app's terminal setup.

### Standalone CLI

On Linux or macOS, install into `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/stoolap/collab/main/install.sh | sh
```

On Windows, install into `%LOCALAPPDATA%\Programs\collab` from PowerShell:

```powershell
irm https://raw.githubusercontent.com/stoolap/collab/main/install.ps1 | iex
```

Each script compares the download's SHA-256 with the digest from GitHub
and installs nothing on a mismatch. The scripts do not verify a release
signature. While it runs, an installed CLI checks for updates every hour;
`collab update` updates at once. Both verify the signature of the release's
checksum list, then the archive's SHA-256. When the install directory is
not on `PATH`, `install.sh` prints the line that adds it for the current
shell and the file that keeps it. To build from source, use
`cargo install --git https://github.com/stoolap/collab`.

## First run

**In the desktop app**, choose **Open Folder…** on the start screen and select your project. Later, use **+** to open another local project or [connect to a running group over SSH](docs/desktop.md#connect-over-ssh).

**In a terminal**, start in your project directory:

```sh
collab
```

In either front end:

1. Choose Claude Code, OpenAI, Antigravity or **Others** (an
   OpenAI-compatible endpoint) in setup.
2. Follow the [provider's sign-in instructions](docs/providers-and-sign-in.md)
   if it needs credentials.
3. Setup makes the first member of the default group the advisor.
   Write your first message to start the advisor. Use `@name` to go
   directly to another member. For example: `@bob review the parser`.
   To remove the default role, use `/role @alice none`.

Collab starts in any directory. In a git repository with at least one
commit, each member gets its own git worktree and its own branch,
`collab/<name>`. In a directory without git or without a commit, Collab
asks first. Enter creates the repository if it is missing and an empty
first commit; your files stay out of it. If Git needs a name and email
for that commit, setup asks for them. S works in the shared
directory: members edit the same files and commit without review. Collab
keeps that choice and does not ask again. Esc exits. When git cannot add
a member's worktree, that member works in the directory itself.

Starting in the same directory continues the same members. To skip
setup, use `collab --members ann,ben` to name the members or
`collab --model MODEL` to set the model for members without a saved
choice. Those members keep the model on restart. Run `collab help COMMAND`
for command options.

## A task from start to end

1. Tell the group what to fix, for example, “Make an empty search show a hint, and test it.” You can also add a task with `/task title`.
2. A member claims the task and works on its own branch.
3. If a tool needs your permission, read its card before you allow or deny it.
4. Once the checks pass, another member reviews the change, or you review it in **My messages**.
5. Collab merges the approved change into the local main branch. It does not
   push automatically. You decide when to push.

See [Checks and reviews](docs/roles-and-plans.md#checks-and-reviews) for project checks, review criteria and pull-request delivery.

## Work across projects and front ends

Keep several projects in one desktop window and open a remote group over
SSH without copying a pairing code. In the browser, search **My messages**
and follow task stages in **Work Tape**. In the terminal, run a command as
yourself with `$ ` or bring an existing Claude Code session into the group.
See [Releases](https://github.com/stoolap/collab/releases) for changes in each version.

## Documentation

- [Desktop app](docs/desktop.md) and [browser workspace](docs/browser.md): projects, tabs, [terminal tabs](docs/desktop.md#terminal-tab), SSH and pairing.
- [Projects in Docker](docs/docker.md): what the container limits and what it shares with your repository.
- [Commands and keys](docs/commands-and-keys.md) and [screens and shells](docs/screens-and-shells.md): shortcuts, Tern, other terminals and personal commands.
- [Roles and plans](docs/roles-and-plans.md): task assignment, reviews and merges.
- [Providers and sign-in](docs/providers-and-sign-in.md): accounts, models and usage. See also [OpenAI usage data](docs/openai-usage.md).
- [Member tools](docs/member-tools.md), the [browser tool](docs/browser-tool.md), [MCP servers](docs/mcp-servers.md) and [repository trust](docs/repository-trust.md): what members can use and what needs your approval.
- [Data and maintenance](docs/data-and-maintenance.md) and [verification notes](docs/verification.md): local storage, checks and what was tested.

## Development

The tests run with [cargo-nextest](https://nexte.st)
(`cargo install cargo-nextest`).

```sh
cargo fmt --check && cargo nextest run && cargo clippy --all-targets -- -D warnings
```

- `collab screen [SCENE]` draws the screen with made-up data.
- `tests/tui.sh STEPS` drives the terminal UI in tmux.
- `cargo run --release --features examples --example bench` measures runtime cost.
- `cargo nextest run --test real --run-ignored only` makes live Claude
  Code calls. Run it only with approval from the account owner.

`tests/shots/run.sh` uses `tern` to take screenshots with a debug build.
Pass a scenario name such as `readme` or a path such as
`tests/shots/readme.txt`. Use `--help` for settings, including `COLLAB`
to select a prebuilt binary and `OUT` to change the output directory.

To reproduce the screenshots above:

```sh
PERSON=you REPO=example/parser SIZE=1200x820 SCALE=2 THEME=both tests/shots/run.sh readme-tern
PERSON=you REPO=acme/parser SCALE=2 THEME=both UI=terminal tests/shots/run.sh readme
```

To combine labeled PNGs for one review attachment, use FFmpeg with the
`drawtext` filter and `ffprobe`:

```sh
tests/shots/compare.sh /tmp/review.png /tmp/before.png /tmp/after.png
```

CI runs `cargo fmt`, nextest and clippy on Linux, macOS and Windows (job
`check`), `desktop/check.sh` on the same three (job `desktop`) and
`web/check.sh` on Linux (job `web`). It
starts on each push to `main` and on each pull request; it has no manual
start. A new push stops the older run of the same branch or pull request.

`tests/remote-check.sh mac|win SHA` runs `cargo fmt`, clippy and nextest
on one commit on a macOS or Windows machine over `ssh`. It copies the
commit with vendored crates into a temporary directory, limits the time
of each stage, brings the logs back and removes the directory. Its exit
status is 0 when all passed, 1 when a stage failed and 2 when the check
did not complete. It installs nothing and changes no settings there.
With `--desktop` it runs `desktop/check.sh` instead; that needs Node.js
on the machine and takes the locked Web packages from npm.

`tests/remote-package.sh mac|win COMMIT OUT_DIR` builds a trial desktop
package there and brings it back. It keeps one folder on the machine,
`~/collab-package-cache`, so that crates that did not change are not
compiled again. The folder has a size limit, and a new Rust version
empties it. Release and signed builds do not use it. Run
`sh tests/remote-package-test.sh` after a change to the script.

### Release

1. Push the release commit to `main`. CI checks the project and builds and
   tests the six CLI archives and the desktop packages without signing them.
2. Wait for that push's CI run to pass. A newer push cancels an older run
   that is still in progress. Tag only a commit whose CI run passed.
3. Push a `vX.Y.Z` tag on that exact commit. Release stops before building if
   the commit is not on `main` or its latest CI push did not pass.
4. Wait for the signing jobs. They start without an approval, so the tag is
   the last step before real signatures. The [desktop release
   settings](desktop/README.md#signing-settings) list the secrets, the
   organization variable `WINDOWS_SIGNER_SHA256` and what this setup does not
   protect. The [Windows signing rehearsal](release/windows/README.md) is the
   only manual workflow. It signs a disposable file to check Certum.
   Release signs and notarizes both macOS CLI binaries; Apple does not
   staple a ticket to a standalone executable.
5. The draft notes start with **Downloads** for the desktop packages, then
   **Highlights** and a collapsed **All changes** list. Without a highlights
   file, the change list stays open.
6. When the unpublished draft is ready, run this command from a trusted
   checkout in your own terminal. Use Minisign, Python 3.9 or newer, Node.js,
   `dpkg-deb` and an authenticated `gh`:

   ```sh
   python3 release/publish.py publish vX.Y.Z FULL_COMMIT_ID
   ```

   The command verifies the assets and signs the CLI and Linux checksum
   records. Enter your password only at the Minisign prompt. After you
   confirm, it uploads `latest.json` last and publishes. If you stop after an
   upload, run the same command to continue. Do not edit the draft separately.
7. Move the site to the new release. The last lines of the command name the
   change: set `collab_version` in `docs/_config.yml` to the published version.
   In the same commit, remove the release marks in `docs/` that have the old
   version (`after: 'X.Y.Z'` and `release-note.html after="X.Y.Z"`). Run
   `tests/site-check.sh`, then push the commit to `main`. Do not change this
   value before the release is public: its download links would not work.

### Sign an update

The maintainer creates a password-protected Minisign key outside the checkout
and CI. Keep the private file in `~/.minisign/minisign.key`, its password in a
password manager, and a copy of the encrypted file on a separate device. Keep
only the base64 line of the public key in `release/update-keys`. A pushed tag
without a valid release public key stops before building.

To make the key once, install Minisign (on Debian or Ubuntu: `sudo apt install
minisign`) and run these commands in your own terminal. Do not use `-W`, which
would generate an unencrypted key.

```sh
umask 077
mkdir -p ~/.minisign
minisign -G -p ~/.minisign/minisign.pub -s ~/.minisign/minisign.key
```

Both `collab update` and the background updater verify the signature and the
platform archive before replacing the binary. They refuse releases older than
the running version. The previous release stays public while a draft is being
signed. The first-install scripts and clients through 0.7.1 do not verify the
update signature; they can still install the first signed release. To check the
first signed binary independently, get the public key from a trusted source
outside the release and verify its checksum list before installing. Signing
does not protect against compromised builds or changes to first-install scripts.

To change keys, ship a transition release that embeds both public keys and sign
it with the old key. Sign later releases with the new key. If a client misses
the transition, verify that release with its old trusted key before installing
it by hand. Keep the transition release available. If the old key is lost or
compromised, install a new release by hand after verifying it independently.

## Trademarks

Model provider names and logos are trademarks of their respective owners.
Collab shows them only to identify which provider's model a member runs.
Collab is not affiliated with, sponsored by, or endorsed by these companies.

## License

Apache License 2.0. See [LICENSE](LICENSE).

The web interface's layout is adapted from the open-source design of
[Tern](https://github.com/stencil-hq/tern-sdk); thank you to its authors.

The web page carries third-party code under its own licenses: the bundled npm
packages, and layout rules adapted from Tern (MIT, Copyright (c) 2026 Stencil
Labs, Inc.; see [web/src/tsp/TERN-LICENSE.txt](web/src/tsp/TERN-LICENSE.txt)).
Their notices are in `web-licenses.txt` in each release archive, built from the
installed packages by `web/tools/licenses.ts`.

The binary links Rust crates under their own licenses. Their notices, and the
Rust standard library's, are in `rust-licenses.txt` in each release archive
and desktop package, built from the crates' own license files by
`release/rust_licenses.py`.
