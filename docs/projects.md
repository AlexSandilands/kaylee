# Projects

The approved list is `/etc/kaylee/projects`, one `name /folder` per line, and belongs to root. `kaylee_t3_start_thread`
needs a project that T3 has too, with the same folder. A new worktree starts from `origin/main` if the project has it, and
otherwise from `main`; there is no setting for another name.

1. `kaylee_projects_request` takes the name of a Git project in `~/Projects` and saves a request in
   `/var/lib/kaylee/requests`. That is all a remote caller can do.
2. `kaylee projects` on the host shows what is approved and requested.
3. `sudo /usr/bin/kaylee approve NAME` shows the real folder and asks you to type the name.
   With a folder after the name, it needs no request. The server picks the change up by itself.
4. To take a project off, delete its line with `/usr/bin/sudoedit /etc/kaylee/projects`. To drop a request, delete its
   file: `rm /var/lib/kaylee/requests/NAME`.

A request is untrusted text, as any program of yours could write one. Approval refuses odd names,
control characters, links in the path, and folders that are not the main folder of a Git project. The
server does not use a list, or a folder for it, that anyone but root could have written. All paths are
fixed in the programs. No setting moves them.

`approve`, like `tool`, is part of a [short script](../mcp/kaylee/kaylee) rather than part of the server, so that what runs as
root stays small enough to read. It comes with the signed package, which GitHub builds, not your own machine:
[what you trust](releases.md#what-you-trust). The server refuses to run as root, and so does everything else in Kaylee.

**This protects the list, and nothing more.** See the first risk in [Security and risks](security.md#risks).

## Leftover worktrees

T3 keeps a thread's worktree, and its branch, after the thread is deleted. `kaylee cleanup` on the host lists Kaylee's worktrees in
the approved projects, says which it would remove and why it keeps the others, and asks. After a yes it removes each worktree with
`git worktree remove`, never forced, and then its branch. It removes one only if all of these hold:

- Its branch starts with `kaylee/`, and Git has not locked it. Worktrees of T3's own `t3/…` branches are left alone.
- No thread in T3 works in it, settled threads too. A thread that has just started has no commits yet, so this is the check that
  keeps it.
- Its branch has no commits that `main` or `origin/main` lack.
- Nothing in it is changed or untracked. Files that Git ignores, such as build output or a local `.env`, do not count, and go
  with it.

It asks T3 about every thread of the project. If T3 does not answer, or the sign-in has ended, it removes nothing. If T3 has
no project with the approved folder, as after the folder moved, that project's worktrees all stay. It checks
again after the yes, and keeps what changed since the list. It needs a terminal, and has no option that skips the question. It
is not a tool, so no caller can run it, and it does not reach [other machines](other-machines.md).

Like `kaylee t3-login`, it needs no settings, unless you changed `KAYLEE_T3_URL`. Then run
`(set -a; . ~/.config/kaylee/kaylee.env; kaylee cleanup)`.
