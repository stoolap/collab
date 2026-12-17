# Work kinds in a browser

The work renderers use the props and classes documented for Tern 0.9.59.
They draw recorded output; they do not run a command, invoke a lens, read
a file by path, or grant permission on the browser's behalf. Approval
controls send the selected action and scope to the program.

The browser chooses Native output when the producer supplied it. Raw output
comes from the recorded ANSI child, not a terminal grid the browser can
inspect. The Native/Raw choice is local, and switching mounts only the chosen
child. Copy in this block uses the recorded text instead of reconstructing a
terminal at its capture width. The browser does not use Tern's global
Native command output preference or restore its choice across sessions.

The work-kind renderers handle a node's own collapse and timers. The main
region groups consecutive work and uses `at` and `took` to time the run.
`mountTsp` defaults to `foldWork: true` and `foldThinking: false`. Work and
thought controls stay in the browser; they do not send program events.
The run heading opens older rows when there are more than five steps.
For shorter runs, Tern's heading toggles only its chevron. The browser
instead shows a plain label and leaves any step controls available.
The browser does not copy Tern's read gallery, Spotlight comparisons, or
the combined diff review. The fold uses only supplied metadata and does not
open host files or synthesize changes. Tern's host-level copy flash, file
opener, image viewer and window shortcuts are not implemented by these cards.
The previews clamp their rendered body; an embedded output kind still owns
its own controls and preview. Local collapse follows the mounted node; a
deleted node does not keep its collapse state if the program adds a new ID.

Checklist progress is derived from the current items, with dropped items
counting as finished. The browser skips Tern's one-time completion animation.
