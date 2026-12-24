The desktop app also opens such an address in a tab. On the start screen,
select **Open Address…** and enter `http://127.0.0.1:48123` or the group's
HTTPS address. Then enter the code from the terminal of the group. The
address stays under **Saved addresses**. **Remove** deletes only that entry.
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

The desktop app has one window with a tab for each open project and remote
group. **+** opens the start screen in its own tab. When you close the tab
of a project, the app asks whether to keep the project running. When you
close the window, it asks once for all running projects. A dot on a tab
shows that members work, or that the project waits for you. Drag a tab to
move it along the row. If the tabs do not fit, the button at the end of the
row opens a list of all projects. The arrow at the start of the row hides the
tabs, and the same arrow in the page shows them again. Address and SSH tabs
show the working dot, and can hide the row, only if the remote group runs
Collab 0.9.0 or later.

| Tab shortcut | macOS | Windows and Linux |
|---|---|---|
| new tab | ⌘N | Ctrl+N |
| tab 1 to 9 | ⌘1 … ⌘9 | Ctrl+1 … Ctrl+9 |
| next tab | ⇧⌘] | Ctrl+Tab |
| previous tab | ⇧⌘[ | Ctrl+Shift+Tab |
| close the tab | ⌘W | Ctrl+W |
| last project you used | ⇧⌘P | |

The app keeps these keys: in the desktop app, Ctrl+W does not delete a word
as it does in a terminal.

The desktop app connects to a group on a remote host by itself. The host
needs Collab 0.9.0 or later and a running group, for example from
`collab web serve DIR`. On the start screen, select **Connect over SSH…**
and type the host as for `ssh`: a name from your SSH settings,
`user@host` or `ssh://user@host:port`. Then select the group. It stays in
the list of the start screen. **Remove** deletes only that entry.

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

