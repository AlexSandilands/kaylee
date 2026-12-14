# AGENTS.md

Notes for any agent (Claude Code, T3 threads, other tools) working in this repo.

Repo for the always-on Claude Code ("Kaylee") setup on this machine.

## Working in this repo

- Remote Control runs as the systemd user unit `claude-rc@<instance>.service`,
  inside tmux on its own socket: `tmux -L kaylee`, session `claude-rc-<instance>`.
- Instance config lives in `deploy/rc/<instance>.env`; default instance is `kaylee`.
- This repo is live: the `kaylee` instance runs in this folder (`RC_FOLDER`), the
  installed unit is a symlink to `deploy/systemd/claude-rc@.service`, and the unit runs
  `deploy/bin/*.sh` from the working tree. Edits and branch switches take effect at the
  next `daemon-reload` (unit) or instance restart (scripts, env), so keep `main` working,
  and do not restart, stop or reinstall the service from a session running under it
  unless asked. README.md has the commands to apply changes.
- Kaylee's MCP server (`mcp/kaylee`, Rust) is not live from this folder: its unit runs the
  root-owned `/usr/local/bin/kaylee-server`, which only the owner installs. `docs/kaylee-mcp.md` covers it.
  Before a commit there: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test`. It faces the internet and starts agents, so keep it small, and never add a
  tool that approves projects, switches tools on or off, turns on auto-merge or changes mail.
  Name every tool `kaylee_<area>_<action>`, in lowercase with underscores. The areas are `t3`, `aboard`, `projects` and
  `mail`; add a new one here, in the docs and in the test that checks the names. A renamed tool also goes into
  `RENAMED` in `switches.rs` and `OLD_NAMES` in the script, so that one the owner switched off stays off.
  Kaylee's sign-in to T3 allows everything there, so she calls only the T3 tools that `src/t3/client.rs` names, and no caller
  may choose a thread's permission mode.
  If mail is set up, signed-in remote callers can read it. `mcp/kaylee/kaylee` is the only code there that runs as root:
  keep it a short script that the owner can read, and never run the compiled server as root.
- If installed, these do run from this folder: `deploy/systemd/kaylee-mcp.service`, `deploy/bin/unlock-mail.sh`,
  `deploy/bin/claude-mail.sh` and the drop-in in `deploy/systemd/protonmail-bridge.service.d/`.
- Never run `sudo` from scripts; print the command for the user instead.
- Never kill tmux servers or sessions you did not start; only `claude-rc-<instance>`
  sessions on the `kaylee` socket belong to this repo.
- Secrets and `*.local.env` files are git-ignored; keep them out of commits.

## Reporting back to the session that started you

Sessions here are usually started remotely by a coordinator session.

When you finish work that your starter would want to hear about, by default send
a message back to the session that started you (`send_message`), and open it with
the result. Skip the message only if you are just waiting on something, or you
judge that no report is needed.

If no session started you (you were opened directly by a person), report in your
own reply as usual.
