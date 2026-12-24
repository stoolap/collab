The paired browser has the full authority of the group, including the power
to read and write project files and to approve tools. The server listens only on loopback and checks the origin.
The code works once and expires in two minutes. It is not in the address,
the group stream, or SDK recordings. Collab does not pass the code or
browser key to member commands, their environment, or logs. The local
endpoint keeps unrelated websites, remote machines and other local users
out; it does **not** protect against a program running as you that
deliberately targets Collab or the browser.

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

#### Use an HTTPS reverse proxy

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

### Open a group in a browser

In Tern, type `/web` and enter the code shown in the local window. Tern
and the browser show the same group. One tab can connect at a time. A
connected tab normally reconnects without a code after a reload or
`/restart`. Close the tab without stopping the group. Double-click a member
in the top bar to show only that member; do it again to show the group.

Without Tern, stop the terminal session with `/quit`, then run
`collab web serve [DIR]`. The conversation continues there. Open the
address printed in the terminal and enter its code. Press Enter for a
new code or Ctrl+C to stop the group. The group runs even without a tab.

You can also install the group as a desktop web app. Use **Install** in
Chrome or Edge, or **File → Add to Dock** in Safari on macOS Sonoma or later. The
app still needs a running group at the same address. A group keeps its port
across starts. To choose it, add `--port N` to `collab web serve`, or to
`collab` in Tern, where `/web` opens the page: Collab listens on
127.0.0.1:N, or stops with an error if the port is in use. Later starts
keep N. In a terminal without Tern, use `collab web serve --port N`. A new app window may
ask for a pairing code. If both a tab and the app connect, the last window
to complete authentication stays connected.

