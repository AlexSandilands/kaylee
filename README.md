# kaylee

Always-on Claude Code setup for this machine.

## Layout

- `deploy/bin/` – runtime scripts (`rc-run.sh`: Remote Control supervisor loop)
- `deploy/rc/` – one `<instance>.env` per Remote Control instance (folder, flags, session name)
- `deploy/systemd/` – user unit templates (`claude-rc@.service`)
- `deploy/install.sh`, `uninstall.sh`, `check.sh` – manage an instance (default: `kaylee`)
- `mcp/` – MCP servers (TBD)
- `docs/` – notes (TBD)

## Remote Control service

```sh
deploy/install.sh            # link unit, daemon-reload, enable claude-rc@kaylee
systemctl --user start claude-rc@kaylee
deploy/check.sh              # unit state, tmux session, last 20 log lines
tmux -L kaylee attach -t claude-rc-kaylee   # watch it (detach: C-b d)
```

Logs: `logs/rc-<instance>.log`.
