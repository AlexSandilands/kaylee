# CLAUDE.md

Repo for the always-on Claude Code ("Kaylee") setup on this machine.

Read and follow `AGENTS.md`, including when to report back to the session that
started you.

- Remote Control runs as the systemd user unit `claude-rc@<instance>.service`,
  inside tmux on its own socket: `tmux -L kaylee`, session `claude-rc-<instance>`.
- Instance config lives in `deploy/rc/<instance>.env`; default instance is `kaylee`.
- Never run `sudo` from scripts; print the command for the user instead.
- Never kill tmux servers or sessions you did not start; only `claude-rc-<instance>`
  sessions on the `kaylee` socket belong to this repo.
- Secrets and `*.local.env` files are git-ignored; keep them out of commits.
