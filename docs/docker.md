---
title: Projects in Docker
after: '0.9.0'
---
# Projects in Docker

{% include release-note.html %}

Collab Desktop can run a project's group in a container on your computer.
The members' processes then see the project's folder and none of your other
folders. You need no terminal and no Collab in the container.

This works in Collab Desktop on Linux and macOS, not on Windows.
It was tried in real containers only with Podman
5.7 without root, on Linux. See [Not measured](#not-measured).

## What the container limits

The container limits the agents' processes, not the files they write.

- **Agents see this folder only.** Docker shows them no other folder of
  yours. The project also has its own Docker volume, for sign-ins, the
  group's history and the members' worktrees.
- **Their files are on your computer.** If you run a file they wrote, it
  runs on your computer, with your rights. This includes a build script, a
  `Makefile` and the scripts of `npm install`.
- **The network stays open.** Collab sets no limit on what the agents can
  reach.

Agents have no root in the container and do not get the Docker socket. The
container starts with a seccomp profile, a list of the system calls that it
allows. The profile refuses new user namespaces, and Collab Desktop checks
this each time it makes a container. If the check fails, the project does
not start.
A tool that makes its own sandbox, such as `bwrap`, `codex sandbox` or
Chromium, does not work there. Use the tool's own option to run without a
sandbox: the container is the limit.

## Start a project

1. Install Docker or Podman and start it. Collab Desktop uses `docker`, or
   `podman` if there is no `docker`. The engine must run on this computer:
   Collab refuses a remote `DOCKER_HOST`, a remote context and a remote
   Podman connection.
2. On the start screen, select **Start in Docker…** and choose the folder.
   For a repository, choose its top folder. A linked worktree or a submodule
   does not work, because its repository is in another folder.
3. Select **Start**. The first start builds an image and takes a few
   minutes. It downloads Debian packages, and the Linux `collab` of the same
   version, whose signature the app checks.
4. Answer the questions in the tab: provider and sign-in, first commit, Git
   identity and repository trust. If the folder had no repository, the app
   makes a new container after the first commit, so that it can protect the
   new repository. The tab connects again by itself.

Sign-in is per project. A new project asks for it again, and one project
does not see the sign-in of another.

When you select **Open sign-in page** for ChatGPT, the browser returns to an
address on your computer. The app listens there, only on `127.0.0.1` and only
while that sign-in waits, for at most 10 minutes. It gives the return to the
group in the container. Keep the tab open until the sign-in ends: the app
stops listening when the tab closes, also with **Keep running**. If the
sign-in window still tells you to copy the address, copy it from your browser
and paste it there: the port is in use, or you used **Copy sign-in link**.

The project stays under **In Docker** on the start screen. Select it to open
it again.

## Your repository

The folder is the same on both sides, so its `.git` folder is shared too.
Git can run programs that its settings and hooks name. Collab Desktop
therefore protects some parts of `.git`, but not everything.

### What Collab closes

For the agents, these parts are read-only while the container runs:

- `.git/config` and `.git/hooks`
- `.git/commondir`, which names the folder that Git reads its settings from
- `.git/config.worktree`, if it exists when the container starts
- the records of your own worktrees in `.git/worktrees`

The agents also cannot move or replace `.git` itself. The app does not start
a project if one of these parts is a symbolic link.

### What Collab does not close

- **Other repositories inside the folder.** Submodules, a worktree or a
  repository in a subfolder are not protected, also if the agents made
  them. If you run Git in that subfolder, Git uses its settings.
- **Hook folders that the repository tracks**, such as `.husky`, if your
  settings use them.
- **Files that your Git settings include**, if an `include` path leads into
  the folder.
- **Worktrees that you add while the container runs.** They are protected
  from the next new container.
- **An unfinished Git operation.** The steps of a rebase can hold commands,
  and `git rebase --continue` runs them. Do not continue a rebase that you
  did not start.
- **A repository that the agents make** in a folder that you opened with
  **Use shared directory**. It has no protection during that run.

### Not protected

Some Git commands on your computer write a new `.git/config` in the place of
the old one. The running container then loses the protection of that file.
These commands do it:

- `git push -u`
- `git remote add`
- `git branch -d` and `git branch -m`
- the first `git switch` to a branch that tracks a remote one

`git status`, `commit`, `fetch`, `pull`, `stash`, `switch -c`, `gc`, `push`
without `-u` and `worktree add` or `remove` did not.

The app shows a notification, and **Not protected** on the project's row.
Nothing stops by itself. Until you select **Restart**, the agents can write
the file. **Restart** stops the members and starts a new container with the
protection. Files and sign-ins stay. A change of your Git settings is sure
to reach the group only in a new container.

### What you see in Git

- The members work on the branches `collab-docker/NAME`. A group outside
  Docker uses `collab/NAME`.
- `git worktree list` shows the members' worktrees with paths that start
  with `/home/collab/`. They are locked with the reason `Collab in Docker`.
  The lock keeps them safe from `git worktree prune`. Do not remove them
  while the project is in Docker.
- Collab Desktop writes a file that Git does not make here:
  `.git/commondir`, with one dot in it. Git then works as before. Other
  programs that read repositories, such as `libgit2` and editors, are not
  measured with it.
- If they are missing, it also makes an empty `.git/hooks` folder and an
  empty `.git/config`.

A repository has one side at a time: a group in Docker, or groups outside
Docker. The second side does not start, and says what you must stop. Collab
uses a file lock for this, `collab.lock` in the `.git` folder. On macOS, it
is not measured whether the lock passes between the container and the
computer. Do not start `collab` in a folder there while its project runs in
Docker.

## Stop and remove

A project in Docker follows the rules of a local project. When you close its
tab, the app asks whether to keep it running. When you quit Collab Desktop,
the project stops too. If the app crashes, the container goes on, and the
row shows **Running** the next time you open the app.

| Action | What goes | What stays |
|---|---|---|
| **Stop** | The container and its network | The folder, the volume and the row |
| **Remove**, the × of a stopped row | The row, and `.git/commondir` as described below | The folder, the volume and the `collab-docker/NAME` branches |
| **Remove** with **Also delete its Docker volume** | Also the sign-ins, the group's history, the members' work that is not merged, and the records of their worktrees | The folder and the `collab-docker/NAME` branches |

- **Stop not confirmed** on a row means that the engine did not confirm that
  the container is gone. Select **Stop** again.
- If you keep the volume and start the same folder in Docker again, the
  group continues with its sign-ins and history.
- If you delete the volume and there is no `git` on your computer, the
  worktree records stay. The app then shows the commands that remove them.
- If the project was started on another Docker engine, **Remove** takes only
  the row away.

**Remove** deletes `.git/commondir` only if it is still the same file that
Collab Desktop made, with the same text. These parts stay:

- a `.git/commondir` that was there before, that an older version of the app
  made, or that the app could not record as its own, for example because the
  file system gives no creation time
- an empty `.git/hooks` and an empty `.git/config` that the app made

They do no harm. To delete them by hand, first stop every group of the
repository. Then look at them in its top folder:

```sh
ls -ld .git/commondir .git/hooks .git/config
cat .git/commondir
```

If `.git/commondir` holds anything but one dot, another program made it: keep
it. Each of these commands deletes its part only if it is what the app
leaves, a file with one dot, an empty folder or an empty file:

```sh
[ ! -L .git/commondir ] && [ "$(cat .git/commondir)" = . ] && rm .git/commondir
rmdir .git/hooks
find .git/config -maxdepth 0 -type f -size 0 -delete
```

The `collab-docker/NAME` branches hold the members' commits. You can keep
them. This lists them:

```sh
git branch --list 'collab-docker/*'
```

To delete one that you do not need, use `git branch -d collab-docker/NAME`.
Git refuses if the branch holds work that is not merged.

## Limits

- **Servers in the container.** Your browser cannot reach a server that an
  agent starts there, such as `localhost:3000`.
- **Memory and disk.** Collab sets no limit. The limits of your Docker engine
  apply. If the tab says that the project stopped with `exit 137`, the
  container was killed, often because the memory was full.
- **The volume grows** with worktrees, build output and tools. The app does
  not show its size.
- **Versions.** Collab in the container follows Collab Desktop, so
  `collab update` changes nothing there. The Debian packages of the image
  stay as they were built until the next version of Collab Desktop.
- **Remote repositories.** The app does not pass your SSH keys or your Git
  sign-in to the container. Run `git push`, and `git fetch` from a private
  repository, on your computer. The agents can read each key, token or
  password that is in a file of the project's folder, also one in a remote
  address in `.git/config`.
- **Folder name and place.** If you move or rename the folder, it is a new
  project with a new volume. A path with a comma, a double quote or a line
  break does not work.

## Not measured

- Docker itself, on Linux and with Docker Desktop on macOS. This includes
  the protection of `.git`, the loss of it after a Git command on the
  computer, and the end of a build that you cancel. The check for new user
  namespaces runs on Docker too, and a project that fails it does not start.
- A container on macOS, with Docker or Podman.
- A sign-in with a real provider account in a container.
- An update of Collab Desktop with a volume from an older version.
