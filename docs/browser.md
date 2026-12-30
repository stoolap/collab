---
title: Browser workspace
---
# Browser workspace

## Open a group in a browser

In Tern, type `/web` and enter the code shown in the local window. Tern
and the browser show the same group. One tab can connect at a time. A
connected tab normally reconnects without a code after a reload or
`/restart`. Close the tab without stopping the group.

Without Tern, stop the terminal session with `/quit`, then run
`collab web serve [DIR]`. The conversation continues there. Open the
address printed in the terminal and enter its code. Press Enter for a
new code or Ctrl+C to stop the group. The group runs even without a tab.
See [Set up a group without a terminal](#set-up-a-group-without-a-terminal)
to start it from a service or another non-interactive environment.

You can also install the group as a desktop web app. Use **Install** in
Chrome or Edge, or **File → Add to Dock** in Safari on macOS Sonoma or later. The
app still needs a running group at the same address. A group keeps its port
across starts. To choose it, add `--port N` to `collab web serve`, or to
`collab` in Tern, where `/web` opens the page: Collab listens on
127.0.0.1:N, or stops with an error if the port is in use. Later starts
keep N. In a terminal without Tern, use `collab web serve --port N`. A new app window may
ask for a pairing code. If both a tab and the app connect, the last window
to complete authentication stays connected.

### Set up a group without a terminal

You can also run `collab web serve [DIR]` without a terminal, for example
from a service. Collab has a terminal only when both its standard input and
its standard output are one. Without a terminal:

- Collab prints the address and the pairing code to standard output. The
  code works once and expires in 2 minutes.
- The paired page asks the setup questions: the provider and its sign-in,
  the first commit, the Git identity and trust in the repository. The
  project opens on the same page after the last answer. Open sign-in links
  in your own browser; Collab does not open a browser on the host. If
  Claude Code or Antigravity gives you a code, enter it in the paired page.
  On a Windows host, the page shows how to sign in to these two providers
  there and does not start the sign-in itself.
- `/quit` on the page stops the group. On Linux and macOS, SIGTERM stops it
  in the same way.

The desktop app can [start a group on a host](desktop.md#start-a-group-on-the-host)
over SSH. Such a group prints no code.

## Work in the browser

- Use the tool rail to open a panel. Pin the rail to keep it open, drag a panel edge to resize it, or choose a light, dark or system theme. Focus outlines and tooltips identify controls when you use the keyboard.
- The member bar shows who is working, waiting or compacting. Open a member's details from the bar. Double-click a member to open its conversation.
- Open **Tasks** to see work grouped by state. Select a task to read its criteria, history, plan and review. From that view you can edit, drop or reopen the task. Use the branch history to inspect commits and copy a commit ID, or open changes to read the diff.
- Open **My messages** to read or search your conversations and pending decisions. Return to the composer without losing the draft. Plans, questions, permissions and polls have distinct cards. Press Ctrl+X to deny a permission; in a text field it still cuts selected text.
- The composer grows as you type, offers suggestions and lets you undo and redo edits. The stream does not jump to the newest message while you are reading older work. Open supported local images from Markdown links and copy code from code blocks.
- Open **Work Tape** to follow task stages and member steps. Load details for a time range or return to the live edge. The stream also shows commands, file changes, decision waits and turn receipts. Open a background job to see its owner, status and output. For costs and team activity, see [Usage](providers-and-sign-in.md#usage).

When the page reconnects, it can return to the previous view and reading position. Text typed while the page is disconnected is not sent.

### Search tasks

{% include release-note.html after="0.9.2" %}

Type in **Search tasks** at the top of the **Tasks** panel to find open and
old tasks by number, title, owner, author, criteria, note or handoff. Each
result shows the text that matched. The list has at most 50 tasks. When you
return from a task, the search and the scroll position are kept.

### Connection, composer, and reading position

- The rail shows **Slow connection** or **Very slow connection** with
  the measured delay. On a phone, use the connection icon. The notice
  does not move the composer or take focus from it.
- The composer wraps at spaces. After you add an image, it shows the
  pending upload and a **Cancel** button. A slow upload also shows a card
  that does not block the composer.
- Scroll up from the end to stop following new rows in the stream or a
  scrolling panel. Scroll back to the end to follow again. The stream
  keeps your place when a row above you grows.
- The last work block says **Working** while a member is working and
  **Worked** when that work ends.
- An action button that opens a web address uses your browser, not the
  browser on the host.

### Notifications

Turn on the bell and allow notifications in your browser. While the tab
is hidden or the window is not focused, a new message to you can notify
you even if a decision already waits. When the group becomes idle, an
idle notice can appear if no decision or message takes priority. Select a
notification to return to the tab.

## What pairing allows

The paired browser has the full authority of the group, including the power
to read and write project files and to approve tools. The server listens only on loopback and checks the origin.
The code works once and expires in two minutes. It is not in the address,
the group stream, or SDK recordings. Collab does not pass the code or
browser key to member commands, their environment, or logs. The local
endpoint keeps unrelated websites, remote machines and other local users
out; it does **not** protect against a program running as you that
deliberately targets Collab or the browser.

## Browser package

Release binaries include the browser page on Linux, macOS, and Windows.
They do not need Node.js or read the page from disk. The release archives
include `web-licenses.txt` for the page's third-party licenses.

On Linux and macOS, a source build under its repository's `target/` builds
the page from committed sources, not the current checkout. It uses `main`
when its Rust inputs match the running binary. If `main` no longer matches
when the server opens, Collab looks for a matching package in recent `main`
history. If there is no match, rebuild Collab from committed sources.
It uses Node.js 22.12 or later in 22.x, 24.x, or 26 and later, plus npm
and Perl. While the browser server runs in Collab's own source repository,
Collab rebuilds the page when one of its merges changes `web/` or the logo
on `main` and the Rust inputs still match. The paired tab reloads without a
new code or a group restart. If the build fails or the Rust inputs change,
Collab keeps serving the last working page. Rust test source changes also
count as Rust input changes. After a pull outside Collab, run `/web` again
for a compatible update, or rebuild and restart for an incompatible one.

## Use an HTTPS reverse proxy

Collab accepts only local browser requests by default. To allow one HTTPS
origin, start with `collab web serve [DIR] --allow-origin https://collab.example:8443`.
In Tern, start with `collab up [DIR] --allow-origin https://collab.example:8443`,
then use `/web`. Use the exact origin shown by the browser: a lowercase host,
no path, and no `:443` for the standard HTTPS port. The local address still works.

Keep Collab on loopback. Set up a dedicated TLS server in nginx and restrict
access to trusted users at the proxy. A paired tab can read and write project
files and approve tool calls. A pairing code expires in two minutes or after
five wrong attempts across connections. Do not rely on the code alone for
public access.

Put this block in the TLS `server` and replace `48123` with the local port
Collab prints. Do not proxy from a plain HTTP listener. Forward the original
`Host` and leave the browser's `Origin` header untouched, including for file
requests. The proxy may set a `Referrer-Policy`. Keep Collab's Content Security
Policy.

```nginx
location / {
    proxy_pass http://127.0.0.1:48123;
    proxy_set_header Host $http_host;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
}
```

## Forward a remote port

Without the app, or for an older Collab on the host, forward the printed
port to **127.0.0.1 only** on your own computer. For example, if the port is
48123:

```sh
ssh -L 127.0.0.1:48123:127.0.0.1:48123 YOUR_SERVER
```

Then open `http://127.0.0.1:48123/`. If forwarding stops, close that tab,
restore the forward, and request a new code before reconnecting. Do not
expose the port on a public or shared interface. The handshake does not
protect against a program that takes over the forwarded port and relays
live traffic.
