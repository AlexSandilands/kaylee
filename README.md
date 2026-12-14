# kaylee

Always-on Claude Code setup for one Linux machine. It is a personal setup, so expect to adapt
paths and names to your own.

## Layout

- `deploy/bin/` – runtime scripts: `rc-run.sh` (Remote Control supervisor loop),
  `rc-reap.sh` (kills a left-over `claude remote-control`), `rc-panelog.sh` (bounded pane log)
- `deploy/rc/` – one `<instance>.env` per Remote Control instance (folder, flags, session name)
- `deploy/systemd/` – user unit templates (`claude-rc@.service`)
- `deploy/install.sh`, `uninstall.sh`, `check.sh` – manage an instance (default: `kaylee`)
- `mcp/kaylee/` – Kaylee's MCP server, in Rust: T3 threads, Aboard tasks and read-only Proton mail
  for Claude Duet and Claude on the tailnet.
  [docs/kaylee-mcp.md](docs/kaylee-mcp.md) has the design and the setup steps
- `deploy/systemd/kaylee-mcp.service` – its user unit; `deploy/bin/unlock-mail.sh` and
  `deploy/systemd/protonmail-bridge.service.d/` – unlocking mail after a reboot;
  `deploy/bin/claude-mail.sh` – Claude Code with only the mail tools

## Remote Control service

`claude remote-control` runs as the systemd user unit `claude-rc@<instance>.service`,
inside tmux on its own socket (`tmux -L kaylee`, session `claude-rc-<instance>`).

```sh
deploy/install.sh            # link unit, daemon-reload, enable claude-rc@kaylee (does not start it)
systemctl --user start claude-rc@kaylee
deploy/check.sh              # unit state, tmux session, last 20 log lines; exits 1 on a problem
tmux -L kaylee attach -t =claude-rc-kaylee   # watch it (detach: C-b d)
deploy/uninstall.sh          # stop, disable, remove the unit link
```

All three scripts take an instance name (`deploy/install.sh other` uses `deploy/rc/other.env`).
None of them runs `sudo`.

### First start: the trust prompt

The first time Remote Control starts in a folder it stops at a one-time prompt,
`Trust <folder>? [y/N]`, and does nothing until it is answered. `deploy/check.sh`
reports this (and exits 1). Answer it once:

```sh
tmux -L kaylee attach -t =claude-rc-kaylee   # type y, Enter; detach with C-b d
```

### Running at boot and after logout (linger)

A user unit only runs while you are logged in unless lingering is on. `install.sh` and
`check.sh` show the current state; to turn it on, run this yourself:

```sh
sudo loginctl enable-linger "$USER"
```

### Restarts and the start limit

- `rc-run.sh` relaunches `claude remote-control` when it exits. A run shorter than 60 s
  counts as a failure; failures back off (15 s, 30 s, 60 s, 120 s) and after 5 in a row
  the script gives up. It also gives up at once when Claude Code is definitely signed out.
  At start it retries for a while if `claude auth status` gives no answer (e.g. network
  not up yet after a reboot).
- Giving up fails the unit, and systemd starts it again 10 s later. After 5 failed
  starts within an hour systemd stops trying and the unit stays `failed`. Fix the cause
  (`deploy/check.sh` shows the log; sign in again with `claude` and `/login` if that is
  it), then:

  ```sh
  systemctl --user reset-failed claude-rc@kaylee
  systemctl --user start claude-rc@kaylee
  ```

### Logs

- `logs/rc-<instance>.log` – the supervisor's own log (starts, exits, backoff).
- `logs/rc-<instance>.pane.log` – everything shown in the tmux pane, i.e. Claude's own
  output, including terminal escape sequences (`less -R`).
- Both are rotated to `<file>.1` when they pass 5 MiB (`RC_LOG_MAX_BYTES`).
- `journalctl --user -u claude-rc@kaylee` – unit start/stop and failures.

### Per-machine overrides: `<instance>.local.env`, PATH, environment

`deploy/rc/<instance>.local.env` is git-ignored and sourced after `<instance>.env`. Use
it for anything local to this machine: overriding `RC_FOLDER` / `RC_FLAGS` / `RC_NAME`,
the tunables listed at the top of `deploy/bin/rc-run.sh`, and environment for Claude.

The unit sets a minimal `PATH` (`~/.local/bin:/usr/local/bin:/usr/bin:/bin`), and at boot
there is no `SSH_AUTH_SOCK`, so sessions do not see `~/.cargo/bin`, Go, version managers
or an SSH agent unless you add them:

```sh
# deploy/rc/kaylee.local.env
export PATH="$HOME/.cargo/bin:$HOME/go/bin:$PATH"
export SSH_AUTH_SOCK="$XDG_RUNTIME_DIR/ssh-agent.socket"   # wherever your agent listens
```

To change the environment of the unit itself instead, use a drop-in
(`systemctl --user edit claude-rc@kaylee`, add `[Service]` and `Environment=...` lines).

### Repo location

The unit expects this repo at `~/Projects/kaylee`. When `install.sh` is run from a
checkout somewhere else, it writes the drop-in
`~/.config/systemd/user/claude-rc@.service.d/10-kaylee-repo.conf` that points the unit at
that checkout. After moving the repo, run `deploy/install.sh` again.

### Applying changes to the live service

The installed unit is a symlink into this repo, and the unit runs `deploy/bin/*.sh`
straight from the working tree. So an edit (or a branch switch) is not live at once, but
becomes live without any install step:

- `deploy/systemd/claude-rc@.service` – at the next `systemctl --user daemon-reload`.
- `deploy/bin/rc-run.sh`, `deploy/rc/*.env` – at the next restart of the instance.

To apply changes now (this ends the Remote Control sessions running under the instance,
so do not run it from inside one):

```sh
systemctl --user daemon-reload
systemctl --user restart claude-rc@kaylee
deploy/check.sh
```
