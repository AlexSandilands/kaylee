# AGENTS.md

Always-on Claude Code ("Kaylee") for the owner's Linux machines: Remote Control as a systemd service, and an MCP server
in Rust that starts T3 threads, reads and files mail, reads bank data, and says when a backup last arrived. Docs for users and for changing the code are in
[docs/](docs/README.md); start with [docs/architecture.md](docs/architecture.md).

## Must

- **The installed Kaylee is a pacman package**, not this checkout, so edit and switch branches freely. Try a change with
  `deploy/dev.sh`. Do not restart, stop, set up or remove the installed services (`kaylee restart`, `setup`, `remove`)
  unless asked; `kaylee status` is safe.
- **Never kill tmux servers or sessions you did not start.** Kaylee's are `claude-rc-<instance>` on socket `kaylee`;
  `deploy/dev.sh`'s is `claude-rc-dev` on `kaylee-dev`.
- **Settings belong to the user**, in `~/.config/kaylee`. The package only has examples; no script overwrites settings.
- **Only `mcp/kaylee/kaylee` runs as root.** Keep it short enough to read. Never run the server or the shell scripts as
  root, and never give the package an install script ([what you trust](docs/releases.md#what-you-trust)).
- **No `sudo` from scripts**: print the command instead. The one exception is `as_root` in `deploy/bin/common.sh`, which
  `kaylee setup` uses to show each command and run it after a yes in a terminal. No `--yes` or other way around it.
- **The MCP server faces the internet and starts agents** ([security](docs/security.md)). Keep it small. Never add a tool
  that approves projects or machines, links a machine, switches tools on or off, or turns on auto-merge.
- **Mail tools never send, delete, trash or mark mail as spam**, and never make folders or labels. They may mark read,
  star, add or take off a label, and move mail between the inbox, Archive and the owner's folders ([mail](docs/mail.md)).
- **Kaylee's T3 sign-in allows everything in T3**, so she calls only the tools that `mcp/kaylee/src/t3/client.rs` names,
  never `t3_environment_link`, and no caller chooses a thread's permission mode ([T3](docs/t3.md)).
- **Other machines:** the T3 id comes only from root's `/etc/kaylee/machines`, never from a caller, and every T3 call
  about a thread or project there carries it, or it acts on the host ([other machines](docs/other-machines.md)).
- **If mail is set up, signed-in remote callers can read it and file it** ([mail](docs/mail.md)). The mail-only server
  of `kaylee claude-mail` only reads.
- **Never** make the real signing key, touch GitHub's `release` environment, publish a release, or run `install-arch.sh`
  outside a throwaway container. Those are the owner's ([releases](docs/releases.md)).
- **Keep secrets and `*.local.env` files out of commits.** They are git-ignored. CI fails on anything that looks like a
  Redbark key; tests make theirs at run time.
- **Finance is read only by design** ([finance](docs/finance.md)). Nothing may move money or change anything at the bank:
  the Redbark and Interactive Brokers clients send GET only, to the addresses in their lists, and a Redbark key with
  more than read scopes is refused. Only the unit that uses it ever holds the Redbark key or IBKR's token, and nothing
  logs an amount, a description, an account name, the key or the token. The MCP
  server only asks the read service's fixed questions over its socket, which answers the owner's user alone; if it
  is set up, signed-in remote callers can read the bank data.

## Layout

- `mcp/kaylee/`: the MCP server (`src/`), the root script `kaylee`, and `example.env` with every setting.
- `finance/`: `kaylee-finance`, which reads bank data from Redbark, and a brokerage account from IBKR, into a local
  database. Its own crate.
- `deploy/bin/`: the scripts behind `kaylee setup`, `status`, `restart`, `remove`, `finance` and Remote Control;
  `deploy/systemd/` and `deploy/share/` the units and the files setup copies; `deploy/finance/` Kaylee Finance's user
  and folders; `deploy/test/` their tests.
- `packaging/`: the Arch package and `install-arch.sh`. `.github/`: CI, releases, rulesets.

Where new code goes, and the module boundaries: [docs/architecture.md](docs/architecture.md).

## Commands

```sh
(cd mcp/kaylee && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
(cd finance && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
python3 deploy/test/test_setup.py
shellcheck -x -P SCRIPTDIR deploy/*.sh deploy/bin/*.sh packaging/*.sh .github/scripts/*.sh
```

Run what CI runs for what you changed before a commit; the package tests in Docker are in
[docs/development.md](docs/development.md#checks).

## Conventions

- **Tools are named `kaylee_<area>_<action>`**, lowercase with underscores. The areas are `t3`, `projects`,
  `mail`, `finance` and `backup`; a new one goes here, in [docs/tools.md](docs/tools.md) and in `src/tests/tool_names.rs`. A renamed tool also
  goes into `RENAMED` in `src/switches.rs` and `OLD_NAMES` in the root script, so a tool switched off stays off.
- Comments say why, in short plain sentences. Every file opens with what it is for ([architecture](docs/architecture.md#comments)).
- `main` takes only pull requests, merged by squash or rebase once CI's `check` job passes. A new CI job goes in the
  `needs` of `check`; no path filters ([development](docs/development.md#ci)).

## Docs

Read the page for the area before changing it, and update it in the same pull request. The rules are in
[docs/README.md](docs/README.md#rules).

| Changing… | Read |
| - | - |
| Code layout, module boundaries, tests | [docs/architecture.md](docs/architecture.md) |
| What the MCP server is, how it fits together | [docs/mcp.md](docs/mcp.md) |
| A tool, its limits, switching tools off | [docs/tools.md](docs/tools.md) |
| Sign-in, the HTTP side, Funnel, risks | [docs/security.md](docs/security.md) |
| Approved projects, the root script | [docs/projects.md](docs/projects.md) |
| T3 threads, the T3 sign-in | [docs/t3.md](docs/t3.md) |
| Other machines | [docs/other-machines.md](docs/other-machines.md) |
| Mail | [docs/mail.md](docs/mail.md) |
| Kaylee Finance (`finance/`), Redbark, the bank data | [docs/finance.md](docs/finance.md) |
| `kaylee setup mcp` or `mail`, a setting | [docs/setup.md](docs/setup.md) and `mcp/kaylee/example.env` |
| Install, update, remove, where files are | [docs/install.md](docs/install.md) |
| Remote Control | [docs/remote-control.md](docs/remote-control.md) |
| `deploy/dev.sh`, CI, the checks | [docs/development.md](docs/development.md) |
| The package, releases, signing, branch rules | [docs/releases.md](docs/releases.md) |
