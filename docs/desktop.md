---
title: Desktop app
---
# Desktop app

## Open a project

On the start screen, choose a recent project or select **Open Folder…**. If the folder is new to Collab, set up the group in its project tab. Use **Help** for the documentation or **What's New** for the release notes.

Each local project runs separately. You can stop or restart one project without quitting the app. Collab saves the window's position and size, not the open tabs or their order. On macOS, use the application menu or menu bar to reach the app. On Linux, **Quit Collab** is available on the projects screen.

### Search the guides on macOS

{% include release-note.html after="0.9.1" %}

Type in the search field of the **Help** menu. The guides and their sections that have your words are listed under Help Topics, and the one you choose opens in your browser.

### Recent projects and connections

The Projects screen lists local projects, SSH groups and saved addresses.
On macOS, **File → Open Recent** groups the entries by type, with the most
recent first in each group.

## Tabs

The desktop app has one window with a tab for each open project and remote
group. **+** opens the start screen in its own tab. When you close the tab
of a project, the app asks whether to keep the project running. When you
close the window, it asks once for all running projects. A dot on a tab
shows that members work, or that the project waits for you. Drag a tab to
move it along the row. If the tabs do not fit, the button at the end of the
row opens a list of all projects. The arrow at the start of the row hides the
tabs, and the same arrow in the page shows them again. Address and SSH tabs
show the working dot, and can hide the row, only if the remote group runs
Collab 0.9.0 or later. A hover tip identifies the tab and can show its shortcut or state. Wayland uses a web tooltip rather than a native one.

| Tab shortcut | macOS | Windows and Linux |
|---|---|---|
| new tab | ⌘N | Ctrl+N |
| tab 1 to 9 | ⌘1 … ⌘9 | Ctrl+1 … Ctrl+9 |
| next tab | ⇧⌘] | Ctrl+Tab |
| previous tab | ⇧⌘[ | Ctrl+Shift+Tab |
| close the tab | ⌘W | Ctrl+W |
| last project you used | ⇧⌘P | |

The app keeps these keys: in the tab of a project, Ctrl+W does not delete a
word as it does in a terminal. A [terminal tab](#terminal-tab) on Linux and
Windows has other keys for a new tab and to close the tab.

Drop files into the composer on macOS or Windows. On Linux, paste them instead. The Linux editor supports dead keys and input methods. On macOS and X11, right-click selected text for the native selection menu.

## Terminal tab

{% include release-note.html after="0.9.1" %}

A tab can run your own shell on this computer. On Windows this is PowerShell
7 (`pwsh`) if it is on your PATH, else Windows PowerShell. The shell starts
in the folder of the local project in front. If the tab in front is not a
local project, it starts in your home folder. No terminal tab runs a shell on
a remote host or in a container. You can start `ssh` in it, as in any
terminal.

To open one, press ⌘T on macOS or Ctrl+Shift+T on Linux and Windows. **New
Terminal** is also in the **File** menu on macOS, and in the list of projects
that the row shows when the tabs do not fit. While an update installs, no new
terminal opens.

| In a terminal tab | macOS | Linux and Windows |
|---|---|---|
| new terminal | ⌘T | Ctrl+Shift+T |
| new tab | ⌘N | Ctrl+Shift+N |
| close the tab | ⌘W | Ctrl+Shift+W |
| copy, paste | ⌘C, ⌘V | Ctrl+Shift+C, Ctrl+Shift+V |
| find | ⌘F | Ctrl+Shift+F |
| clear | ⌘K | right-click, **Clear** |
| settings | ⌘, | right-click, **Settings…** |
| open a link | ⌘ and click | Ctrl and click |

The three keys with Shift for a new terminal, a new tab and to close the tab
work in every tab on Linux and Windows. In a terminal, Ctrl+N and Ctrl+W go
to the shell. The keys that switch tabs stay the same.

On macOS and Linux, Ctrl+C goes to the shell, even when text is selected. On
Windows, Ctrl+C copies the selected text, and goes to the shell when nothing
is selected. Ctrl+V pastes there too.

When you select text with the mouse, the terminal copies it. A right-click
opens a menu to copy, paste, select all, clear, find and open the settings. A
program that uses the mouse, such as `vim` or `htop`, gets your clicks itself.
To select text there, hold Option on macOS or Shift on Linux and Windows
while you drag. To open the menu there, hold Shift and right-click.

If the shell ends with exit code 0, its tab closes. If it ends with another
code, by a signal or within two seconds of its start, the tab stays and
offers **Restart** and **Close Tab**.

### Terminal settings

**Settings…** opens a panel in the tab. A change applies to every open
terminal at once and does not restart a shell. **Reset to defaults** restores
all of them. Collab saves only these settings, in
`~/.collab/desktop-terminal.json`. It does not save what you type or what the
terminal shows.

| Setting | Values | Default |
|---|---|---|
| Color scheme | Collab choices and ready-made schemes | Collab |
| Font | monospaced fonts | Default |
| Font weight | Light (300), Regular (400), Medium (500), Semibold (600). Bold uses the selected weight plus 100, or 700 if the two weights look the same. If 700 also looks the same, bold is not distinct. | Light (300) |
| Size | 8 to 32 | 13 |
| Line height | 1.0 to 2.0 | 1.2 |
| Cursor | block, bar, underline | block |
| Blink | on or off | off |
| Scrollback | 1,000 to 100,000 | 10,000 |
| Copy on select | on or off | on |

The scheme **Collab** follows the theme of the app. **Collab Light**,
**Collab Dark**, and the ready-made schemes do not change with it. The three
Collab choices come first. The other schemes are grouped by background
(**Dark** and **Light**) and sorted by name within each group.

The font **Default** is the app's own. The list then has the monospaced fonts
of your computer. If your computer does not have the saved font, the terminal
uses **Default**. If the font does not have the selected weight, the terminal
uses the nearest available weight. Scrollback is a number of lines.

### Close a terminal that runs something

If a command or a background job still runs, the app asks before the tab
closes. It also asks if the system does not tell what runs. **Quit** and an
update ask once for all terminals, and nothing ends before you agree. If an
update cannot reopen the app on macOS, **Reopen Collab** asks again. If you
close the window and keep your projects running, the terminals stay open too.

Closing the tab ends the shell and its jobs, as closing a terminal window
does. These cases are different:

- A process that you detached lives on: the server of `tmux`, a process that
  you started with `nohup` or `setsid`, or a job after `disown`. Collab does
  not look for it.
- A shell with a helper process that always runs, as some prompt themes have,
  asks at every close.
- After `exec COMMAND`, the command takes the place of the shell. Collab then
  sees no command, and the tab closes without a question. The same is true
  for a loop that has only commands of the shell itself.
- `dash` does not end its background jobs when its terminal closes. They live
  on.
- If you close the tab in the moment after a command starts or ends, `bash`
  can leave a background job running. This is rare.

On Windows, these cases are different too:

- Collab sees only the programs that the shell started. A command of
  PowerShell itself, such as `Copy-Item`, a loop or a `.ps1` script, is not
  one. The tab closes without a question and ends it.
- A program with its own window that you started from the shell stays open.
  While it runs, the tab asks at every close.

### What the terminal does not have yet

- shells that live on after you quit, or tabs and output that come back after
  a restart
- split panes
- the import of color schemes, ligatures, and images in the terminal
- programs that write to your clipboard (OSC 52)
- Option as Meta on macOS
- files that you drop into the terminal
- a warning before you paste several lines
- a mark on the tab for work or for the bell

Not measured: the drawing speed on a real graphics card, input methods for
languages such as Chinese or Japanese, and how a terminal closes on versions
before Windows 11 24H2.

## Start in Docker

On Linux and macOS, **Start in Docker…** runs the group of a folder in a
container on your computer. The agents see no other folder of yours, but
the files they write are on your computer. See
[Projects in Docker](docker.md) for what the container limits, what it
shares with your repository, and what **Remove** deletes.

## Connect over SSH

The desktop app connects to a group on a remote host by itself. The host
needs Collab 0.9.0 or later. On the start screen, select **Connect over SSH…**
and type the host as for `ssh`: a name from your SSH settings,
`user@host` or `ssh://user@host:port`. Then select a running group or
[start one](#start-a-group-on-the-host). The group stays in the start screen's list. Removing it from the list deletes
only that entry.

- The app starts the `ssh` of your system: `/usr/bin/ssh`, or on Windows
  `%SystemRoot%\System32\OpenSSH\ssh.exe`. Your keys and SSH settings apply.
- If `ssh` asks for a password, a key passphrase or a one-time code, the app
  shows the question and gives your answer to `ssh`. It never saves the
  answer, so `ssh` can ask again when you reconnect.
- For an unknown host, the app shows the fingerprint of its key. Compare it
  before you select **Trust and connect**. If the key of a known host
  changed, the app does not connect.
- You do not enter a pairing code. The app gives it to the page and never
  saves it. It saves the host, the folder, the local port and the time.
- If Collab on the host is too old, the app says so. Run `collab update`
  there and restart the group.
- `ssh` ends with the tab and with the app. The group keeps running. If
  the connection ends first, the tab offers **Reconnect**. Unsaved text in
  the file editor stays there, so you can copy it. The app notices a network
  that is cut after about a minute. You can reconnect before the host
  notices it too.
- If your SSH settings have a `LocalForward` for this host, the app's `ssh`
  holds that port too while the tab is open.
- The SSH server must allow the forward to a Unix socket. These settings
  refuse it: `AllowTcpForwarding no`, `AllowStreamLocalForwarding no`,
  `DisableForwarding yes`, a `PermitOpen` limit, and `restrict` or
  `no-port-forwarding` on your key.

### Reconnect to an SSH group

After a connection drops, select **Reconnect** in the disconnected tab.
If several tabs lose their connection, each reconnects to its own group.
If a group does not open, the dialog names the group and explains why.
Select **Try again** to retry that group.

On macOS, external links from a remote tab open in your system browser.

### Sign in to ChatGPT from an SSH tab

When you select **Open sign-in page** for ChatGPT in the tab, the browser
returns to an address on your computer. The app listens there, only on
`127.0.0.1` and only while that sign-in waits, for at most 10 minutes. It
gives the return to the group on the host. If the sign-in window still
tells you to copy the address, paste it there: the port is in use, Collab
on the host is older, or you used **Copy sign-in link**.

### Start a group on the host

You need no terminal on the host. In **Connect over SSH…**, select
**Start a group…** below the list of groups. If no group runs there, the
app asks for the folder at once. Type a path that starts with `/` or `~/`,
for example `~/projects/kite`, and select **Start**. The folder must exist
on the host. If its group already runs, the app opens that group.
If that group is connected in another window, the app shows the list
instead. Select the group there to disconnect the other window.

The desktop app and Collab on the host must both be 0.9.1 or later.
If only the host is older, the app says
`Collab on trial cannot start a group yet`, with the name of your host. Run
`collab update` there, or start the group there with `collab web serve DIR`.

The tab then asks only what is still missing, in this order:

1. **Set up Collab**: the provider, and its installation or sign-in. No
   browser opens on the host. You open the sign-in page on your own
   computer. See [Providers and sign-in](providers-and-sign-in.md).
2. **Create the first commit**, if the folder has no git repository or no
   commit.
3. **Set your Git identity**, if Git has no name or email on the host.
4. **Trust this repository?**, if its files can run programs when members
   start.

The project then opens in the same tab. If you select **Exit** in a
step, the start ends. Start the group again to continue.

The group keeps running after the SSH connection ends. To stop it, enter
`/quit` in the tab. A Linux host can change this in two ways:

- With `KillUserProcesses=yes` in the `logind` settings, the system ends
  the group with the SSH session.
- Not measured: some hosts remove `/run/user/UID` when your last session
  ends. The group's socket can be in that folder. The group then runs, but
  the app cannot reach it. **Start a group…** says
  `kite is still starting on trial`, and **Try again** does not help. Stop
  the group's `collab` process on the host, then start the group again.

## Open a group by address

The desktop app can also open a running group's address in a tab. On the start screen,
select **Open Address…** and enter `http://127.0.0.1:48123` or the group's
HTTPS address. Then enter the code from the terminal of the group. The
address stays under **Saved addresses**. Removing it from the list deletes only that entry.
Closing the tab does not stop the group.

- For an address, the app does not start the SSH forward. Keep `ssh` running.
- Each opened tab needs a new code. The app saves the address, but not
  the code or the key.
- An HTTPS address that redirects to a sign-in page on another site does not
  open. Use a browser for it.
- To get system notifications from the group, turn on the bell of its page.
  The app shows them while the tab is not in front, with the address as
  their title. If none come, allow Collab in the notification settings of
  your system: the page cannot tell that they are off there.
- If a file in the tab has unsaved changes, the app asks before the tab
  closes and before it quits.

If the group is on another host and you use [manual SSH forwarding](browser.md#forward-a-remote-port), keep that forward running. A paired tab has the [full authority of the group](browser.md#what-pairing-allows).

## Notifications and wait counts

In a background project, a new message to you can produce a notification
even if a decision already waits. When the group finishes a stretch of
work, it sends one notice, such as **All members are idle** or
**All work finished**. The latter means the task board is clear and at
least one task finished. Collab does not send these notices for the tab
you are using. Select a notice to return to the project and see what it
reported. Your system notification settings still apply.

### Count waits from remote tabs

The Dock and tray count waits for your permission, answers to questions,
plan approvals, and votes in polls. Finished tasks do not count. Both
the app and the remote group must support the count. Each tab counts
separately, even if it shows the same group as another tab. A remote tab
counts at most 99. Closing a tab or losing the connection removes its
count. On Linux the app shows waits in its tabs and project list, without
a system tray badge.

## Packages and updates

From version 0.9.0, the [Releases page](https://github.com/stoolap/collab/releases) has these desktop packages. `VERSION` stands for the release number.

| System | Package | Signature |
|---|---|---|
| macOS on Apple silicon | `Collab_VERSION_aarch64.dmg` | The app and the disk image are signed with an Apple Developer ID. Apple notarizes the app. |
| Windows on x64 | `Collab_VERSION_x64-setup.exe` | The installer, the app, the bundled CLI and the uninstaller have an Authenticode signature. |
| Windows on ARM64 | `Collab_VERSION_arm64-setup.exe` | The same as on x64. |
| Debian-based Linux on x64 | `collab-desktop-x86_64-unknown-linux-gnu.deb` | The package itself is not signed. Its checksum file, `collab-desktop-x86_64-unknown-linux-gnu.deb.sha256`, has a Minisign signature in the `.minisig` file next to it. |

There is no desktop package for Intel Macs or for Linux on ARM64. Use the [standalone CLI](https://github.com/stoolap/collab#standalone-cli) there.

On macOS and Windows, the app finds updates and installs them when you agree:

1. The app asks GitHub for a new release a few seconds after it starts and every 4 hours while it runs. This check shows nothing unless there is an update. To check at once and see the result, select **Check for Updates…** on the start screen, or in the application menu on macOS.
2. If there is a newer release, the app downloads it and verifies its update signature and version. This signature is separate from the ones in the table. The app does not install a package that fails this check, or an older release. The start screen then shows that the update is ready. If it is not in view, a system notification can tell you.
3. Select **Restart to update** to install it and reopen Collab, or **Cancel update** to drop it. If projects still run, or a terminal session uses the bundled CLI, the app asks you to stop them first. After **Cancel update**, the app does not offer that version by itself again until you restart Collab.

On Linux, the app does not look for updates. Install the newer Debian package yourself.

An update of the app includes its bundled `collab` command, so `collab update` refuses to run from that CLI. The standalone CLI is separate: while it runs, it checks for updates every hour and installs a new release by itself, and `collab update` updates it at once. `COLLAB_NO_UPDATE=1` in the environment turns off the hourly check of the CLI and all update checks of the app, also **Check for Updates…**.

### Update dialog and Windows recovery

When you select **Check for Updates…**, a dialog shows the check and its result. **Cancel** stops the check. **Later** keeps an available update on the start screen.

On Windows, if an update stops before replacing any files, setup closes without asking you to retry and tries to reopen the installed version. This can happen if a bundled CLI session still holds the package lock or if another program holds the bundled CLI file open for 30 seconds. If another installer holds the lock or Collab cannot open the lock, the app might not reopen until that problem is resolved. When the old version opens again, it checks for the update after a few seconds. It does not try to install it again until you select **Restart to update**.

## Terminal command

- **Linux:** The Debian package links `/usr/bin/collab` if the path is free. If an earlier `install.sh` CLI in `~/.local/bin` takes precedence, the app can link that path to the bundled CLI instead.
- **macOS:** Run the app from `/Applications` or `~/Applications` to set up `~/.local/bin/collab`. If needed, the app adds a marked PATH line to your zsh, bash or fish settings. An app outside those folders asks you to move it and makes no changes.
- **Windows:** The installer adds the bundled `bin` directory to the user's PATH. The app itself does not change your terminal command.

On Linux and macOS, a replaced Collab CLI stays next to the link as `collab.before-desktop`. The app leaves a newer CLI, an unrelated file or a custom link alone. Open **Terminal command…** from the start screen to see what was set up. Choose **Undo** before removing an app that changed your terminal command. The packaged CLI does not run the standalone CLI updater.

## Project data

Opening a project in the app or with `collab` uses the same saved group.
Stop the project in one front end before opening it in the other. The data
stays in `~/.collab` on Linux and macOS and `%USERPROFILE%\.collab` on Windows.
See [Data and maintenance](data-and-maintenance.md) for the storage layout.
