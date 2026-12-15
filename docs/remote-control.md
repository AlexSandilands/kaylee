# Remote Control

It runs as the user unit `claude-rc@<instance>.service`, in tmux on a socket of its own: `tmux -L kaylee`, session
`claude-rc-<instance>`. The default instance is `kaylee`. `kaylee setup rc other` adds another, with its own
settings. Most commands take an instance: `kaylee restart rc other`.

## Settings

`~/.config/kaylee/rc/<instance>.env` is a bash script. It sets the folder, the options and the name of the sessions, the
limits listed at the top of `/usr/lib/kaylee/rc-run.sh`, and environment for Claude. The service starts with a short `PATH`
(`~/.local/bin:/usr/local/bin:/usr/bin:/bin`) and no `SSH_AUTH_SOCK`, so sessions do not see `~/.cargo/bin`, Go, version
managers or an SSH agent unless you add them:

```sh
export PATH="$HOME/.cargo/bin:$HOME/go/bin:$PATH"
export SSH_AUTH_SOCK="$XDG_RUNTIME_DIR/ssh-agent.socket"   # wherever your agent listens
```

Changes take effect with `kaylee restart rc`. To change the unit itself, use a drop-in:
`systemctl --user edit claude-rc@kaylee`.

## Running at boot and after logout (linger)

A user's services only run while they are logged in, unless lingering is on. Setup offers to turn it on, and `kaylee status`
says when it is off. By hand: `sudo loginctl enable-linger "$USER"`.

## Restarts and the start limit

- `rc-run.sh` starts `claude remote-control` again when it exits. A run shorter than 60 s
  counts as a failure; failures back off (15 s, 30 s, 60 s, 120 s) and after 5 in a row
  the script gives up. It also gives up at once when Claude Code is definitely signed out.
  At start it retries for a while if `claude auth status` gives no answer (e.g. network
  not up yet after a reboot).
- Giving up fails the unit, and systemd starts it again 10 s later. After 5 failed
  starts within an hour systemd stops trying and the unit stays `failed`. Fix the cause
  (`kaylee status` shows the log; sign in again with `claude` and `/login` if that is
  it), then `kaylee restart rc`.

## Logs

- `rc-<instance>.log` – the supervisor's own log (starts, exits, backoff).
- `rc-<instance>.pane.log` – everything shown in the tmux pane, i.e. Claude's own
  output, including terminal escape sequences (`less -R`).
- Both are moved to `<file>.1` when they pass 5 MiB (`RC_LOG_MAX_BYTES`).
- `journalctl --user -u claude-rc@kaylee` – unit start/stop and failures.

