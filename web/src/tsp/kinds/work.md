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

The work-kind renderers handle a node's own collapse and timers. Grouping a
transcript's work (and using `at` to time a run) belongs to the chat-lane
rendering, not an individual tool card. Tern's host-level copy flash, file
opener, image viewer and window shortcuts are not implemented by these cards.
The previews clamp their rendered body; an embedded output kind still owns
its own controls and preview. Local collapse follows the mounted node; a
deleted node does not keep its collapse state if the program adds a new ID.

Checklist progress is derived from the current items, with dropped items
counting as finished. The browser skips Tern's one-time completion animation.
