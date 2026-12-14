# AGENTS.md

Notes for any agent (Claude Code, T3 threads, other tools) working in this repo.

Repo for the always-on Claude Code ("Kaylee") setup on the owner's Linux machines.

## Working in this repo

- The installed Kaylee does not run from a checkout: it is a pacman package, with its scripts in `/usr/lib/kaylee` and
  its units in `/usr/lib/systemd/user`. So edit and switch branches here freely. A change reaches a machine through a
  release, which only the owner publishes: `docs/releases.md`. To try a checkout next to the installed one: `deploy/dev.sh`.
- Do not restart, stop, set up or remove the installed services (`kaylee restart`, `setup`, `remove`) unless asked, and never
  from a session running under them. `kaylee status` is safe.
- Remote Control runs as the systemd user unit `claude-rc@<instance>.service`, inside tmux on its own socket:
  `tmux -L kaylee`, session `claude-rc-<instance>`. Never kill tmux servers or sessions you did not start; only
  `claude-rc-<instance>` sessions on the `kaylee` socket belong to Kaylee, and `claude-rc-dev` on `kaylee-dev` to `deploy/dev.sh`.
- Settings belong to the user, in `~/.config/kaylee`. The package only has examples. No script may overwrite settings.
- Before a commit, run what CI runs for what you changed; README.md lists it under Development. For `mcp/kaylee`:
  `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- `main` only takes pull requests, merged by squash or rebase once CI's `check` job has passed
  (`.github/rulesets/main.json`, `docs/releases.md`); nobody can push to it. CI (`.github/workflows/ci.yml`) runs
  `server` (fmt, clippy, tests), `scripts` (shellcheck, setup tests) and `package` (the Arch package, the pacman repo and
  the installer). A new job goes in the `needs` of `check`, the only required check. Give CI no path filters: a required
  check that never reports blocks the PR.
- Kaylee's MCP server (`mcp/kaylee`, Rust; `docs/kaylee-mcp.md`) faces the internet and starts agents, so keep it small, and
  never add a tool that approves projects or machines, links a machine, switches tools on or off, turns on auto-merge or changes mail.
  Name every tool `kaylee_<area>_<action>`, in lowercase with underscores. The areas are `t3`, `aboard`, `projects` and
  `mail`; add a new one here, in the docs and in the test that checks the names. A renamed tool also goes into
  `RENAMED` in `switches.rs` and `OLD_NAMES` in the script, so that one the owner switched off stays off.
  Kaylee's sign-in to T3 allows everything there, so she calls only the T3 tools that `src/t3/client.rs` names, and no caller
  may choose a thread's permission mode. `t3_environment_link` must never be one of those tools.
  Other machines: `docs/kaylee-mcp.md`, Other machines. The machine's T3 id comes only from root's `/etc/kaylee/machines`, never
  from a caller, and every T3 call about a thread or project there must carry it, or it would act on the host.
  If mail is set up, signed-in remote callers can read it.
- `mcp/kaylee/kaylee` is the only code that runs as root: keep it a short script that the owner can read, and never run the
  compiled server or the shell scripts as root. The package must not get an install script, which pacman would run as root.
- Never run `sudo` from scripts; print the command for the user instead. The one exception, agreed with the owner, is
  `kaylee setup`: through `as_root` in `deploy/bin/common.sh` it shows each exact command, and runs it only after a yes in a
  terminal. Do not add another way around that, such as a `--yes` option.
- Never make the real signing key, touch GitHub's `release` environment, publish a release, or run `install-arch.sh` outside a
  throwaway container. Those are the owner's.
- Secrets and `*.local.env` files are git-ignored; keep them out of commits.

## Reporting back to the session that started you

Sessions here are usually started remotely by a coordinator session.

When you finish work that your starter would want to hear about, by default send
a message back to the session that started you (`send_message`), and open it with
the result. Skip the message only if you are just waiting on something, or you
judge that no report is needed.

If no session started you (you were opened directly by a person), report in your
own reply as usual.
