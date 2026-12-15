# Projects

The approved list is `/etc/kaylee/projects`, one `name /folder` per line, and belongs to root. `kaylee_t3_start_thread`
needs a project that T3 has too, with the same folder. For a worktree it must have a branch called `main`; there is no
setting for another name.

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
