---
title: Browser tool
---
# Browser tool

Members use `browser` to inspect and test web pages. The tool starts a
headless Chromium browser on the machine or in the container that runs
Collab. It does not control the browser you use for the
[Collab workspace](browser.md).

## Use the tool

Ask a member to open a page and check what it sees. For example, once the
development server is running, ask: “Open `http://127.0.0.1:5173/` and
check the page heading.” A member can send both steps in one call:

```json
{"steps":[{"op":"open","url":"http://127.0.0.1:5173/"},{"op":"read"}]}
```

Steps run in order and stop at the first error. Use `read` for visible
text and numbered targets. Use a number from `read` or a CSS selector
with `click`, `type`, or `hover`. `type` replaces the field's text.
`key` sends a key such as Enter. `eval` runs JavaScript in the page.
`console` reads recent messages. `set` changes the viewport or theme.

Claude Code and native OpenAI members can use `shot` to return one image
per call. It captures the viewport by default. Use `target` to crop to an
element or `full: true` for a reduced view of the page. A large page can
be cropped. A capture beyond the viewport can cause a `resize` event.
Antigravity does not offer `shot`.

In plan mode, members can open pages, read them, inspect the console,
change the viewport or theme, and take a shot if supported. A call that
contains `eval`, `click`, `type`, `key`, or `hover` runs no steps.

## Find Chromium

Collab looks for Chromium, Chrome, Edge, or Chrome Headless Shell on
`PATH` and in standard install locations. If it finds none, it checks the
local Playwright cache. It does not download a browser. Set
`COLLAB_BROWSER` to the executable path in the environment that starts
Collab to use a particular binary. If that override is invalid, Collab
does not fall back to another browser.

Linux, macOS, and Windows support local mode. On Windows, Collab does not
search `PATH` and uses Chrome before Edge. Collab offers the tool to new supported member sessions when it
finds a browser. Existing sessions keep their tool capabilities. Start a
new member conversation to get the current tool. OpenAI compaction does
not add site access to an existing session.

Collab turns off background requests for features such as form
predictions, spelling, and live Safe Browsing lookups. In Edge, it also
turns off text prediction, shopping, and SmartScreen. Spelling marks do
not appear in screenshots. Do not rely on the tool for Safe Browsing or
SmartScreen warnings.

Before the first page opens, Collab checks that Chromium does not send
WebRTC traffic past Collab's proxy. If it does, no page opens.

If the page crashes during this check, Collab does the whole check once more
in a new page process.

{% include release-note.html after="0.9.4" %}

On Linux, Collab starts Chromium with a core limit of 1, so a page crash
writes no core file and no report of the system's crash reporter. If Collab
itself has a hard core limit of 0, it cannot set 1, and a system that sends
core dumps to a program still does so. Chromium's own small crash report
stays in the temporary profile, which Collab deletes.

Edge still tries to get a list of sites with intrusive ads. Collab blocks
this request. It can appear as a `Blocked:` line for
`edge.microsoft.com:443`, but the page did not make it.

On Windows, Chromium checks for an empty Windows password when it starts
with a new profile. Windows counts each check as a failed sign-in, and
several in a short time can lock your account. Collab writes a profile
setting that prevents this check. A later Chromium version could ignore
the setting. If Windows locks your account while members use the tool,
stop the tool and report the browser version.

The [Collab Docker image](docker.md) does not include Chromium. A browser
on your computer does not make the tool available inside the container.
Local mode requires a compatible browser and its dependencies inside the
container. On Linux, opening files also requires `openat2`. A container
that blocks it cannot use the file door. Site mode cannot run as root or
without a working Chromium sandbox.

## Open a local page

Use an HTTP(S) URL at `localhost` or a loopback IP such as `127.0.0.1` or
`[::1]`. Loopback is relative to Collab, not your own computer. The local
browser's network door blocks other destinations, including requests for
page resources. A `Blocked:` line names a refused destination.

Use `open` with `file` instead of `url` for a local file. For example,
`{"op":"open","file":"preview/index.html"}` opens a file in the member's
worktree. The file door serves only regular files within that worktree or
the member's scratch folder. It checks the file rules for each read. A
link outside those folders cannot extend access. The tool does not use
`file://` URLs.

## Open a public site

Site mode requires Linux or macOS and a Chromium sandbox that Collab can
verify. It is closed on Windows and in Docker when running as root. If
Chromium cannot pass the sandbox check, the tool returns:

> Chromium's sandbox does not work on this system. Sites stay closed; local pages work.

The refusal also names the browser that Collab tried and says what can
help: install Google Chrome or Chromium and open the site again, or
restart Collab with `COLLAB_BROWSER` set to a browser whose sandbox works.
After a refusal, or when it found no browser, Collab searches again at the
next call. You do not need to restart Collab after you install one.

On macOS, the check relies on the system call `sandbox_check`, which Apple
does not document. If a macOS version answers it differently, sites stay
closed there. They also stay closed when Collab itself runs inside a macOS
sandbox.

Set `COLLAB_BROWSER` to a Chromium or Chrome executable whose sandbox
works on the Collab host. A launcher that adds unexpected arguments can
also cause a refusal. Local mode does not require the site sandbox check.

Site mode disables HTTP/2. Sites that require HTTP/2 were not tested.
Site mode also sets `--enable-automation`, so pages can see
`navigator.webdriver`.

Only an explicit `open` of a public HTTP(S) URL can ask for approval. The
card shows the exact origin: scheme, host, and port, such as
`https://site.test:443`. The card does not show the path or query.
Changing the scheme, port, or subdomain requires its own approval.

- **Allow once** grants access until that member's site browser closes.
- **Always allow** saves access for all members of this project, including
  access to that origin from other pages in site mode.
- **Deny** stops the open.

The site proxy checks network requests against approved origins. It
blocks loopback, private, and other non-public addresses. If a name
resolves to any non-public address, the proxy refuses it. Redirects and
page resources do not open approval cards. An unapproved origin gives a
`Blocked:` line. Ask the member to open that origin explicitly if it needs
approval. The result leaves out only the origin of Collab's own start
check, which has a new random name at each browser start. The site browser
has no file door and denies location, notifications, camera, microphone,
and clipboard reads.

A `No connection:` line names an approved origin that the proxy could not
reach, with the reason. The proxy waits up to 3 seconds for each address
and up to 10 seconds for all addresses of a name.

Use `/browser-sites` to list saved approvals. Use
`/browser-sites revoke https://site.test:443` to remove one. Revocation
closes active site browsers for the project but does not close local
browsers. To grant access again, approve a new explicit open.

## What the tool does not do

Each member has a separate browser process and temporary profile. Opening
a page in the other mode closes the old process and discards its profile.
The tool does not open or reuse your personal Chrome profile or its logins.
It does not upload or download files, or let a member control several
tabs. For sign-in or file transfer in your own browser, use that browser
directly.

When a page opens in a new process, it keeps the viewport and theme that
the member last gave with `set`.
