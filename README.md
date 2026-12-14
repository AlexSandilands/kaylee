# kaylee

Always-on Claude Code for a Linux machine. It is a personal setup, so expect to adapt names to your own.

- **Remote Control:** `claude remote-control` as a service, so that you can start Claude Code sessions on the machine
  from Claude, also after a reboot.
- **An MCP server:** lets Claude start and check T3 threads and Aboard tasks there, and optionally read your Proton mail.
  [docs/kaylee-mcp.md](docs/kaylee-mcp.md) has its design, its risks and all setup steps.

Each part is optional. A machine can have Remote Control only.

## Install

On Arch Linux and what is based on it, x86-64:

```sh
curl -fsSLO https://github.com/AlexSandilands/kaylee/releases/download/pacman/install-arch.sh
less install-arch.sh
sudo bash install-arch.sh
```

This trusts the key that Kaylee's packages are signed with, adds the pacman repo in `/etc/pacman.d/kaylee.conf`, and
installs the package. Then, as yourself, in a terminal:

```sh
kaylee setup rc      # Remote Control
kaylee setup mcp     # the MCP server; do step A of docs/kaylee-mcp.md first
kaylee setup mail    # mail for the MCP server
kaylee status        # what is set up, whether it runs, and in which version
```

- Setup does what is missing and leaves the rest alone, so run it again whenever something is unclear. It never
  overwrites settings.
- When something needs root, it shows the exact command, and runs it with `sudo` only after you say yes.
- **The first start in a folder stops at a question**, `Trust <folder>? [y/N]`, and does nothing until it is answered.
  `kaylee status` shows that. Answer it once: `tmux -L kaylee attach -t '=claude-rc-kaylee'`, type `y`, Enter, and leave
  with Ctrl-b d.

Remote Control needs Claude Code 2.1.302 or later in `~/.local/bin`, signed in with a claude.ai account.

### Several machines

Do the same on each. Every machine has its own settings, and its own copy of everything below in your home folder. In
Claude, Remote Control shows up as `<host name> · kaylee`, unless `RC_NAME` says otherwise.

## Update, go back, remove

**Update:** `sudo pacman -Syu`, with everything else. An update never restarts a running service: the old version
goes on until you restart it or the machine reboots. `kaylee status` says when that is the case. Then:

```sh
kaylee restart       # all that is in use. Asks first: it ends the Remote Control sessions on this machine
kaylee restart mcp   # only the MCP server; threads and tasks go on
```

**Go back a version:** every release has its own signed package. The pacman repo has only the newest.

```sh
sudo pacman -U https://github.com/AlexSandilands/kaylee/releases/download/v1.2.3/kaylee-1.2.3-1-x86_64.pkg.tar.zst
kaylee restart
```

The next `pacman -Syu` updates it again. To stay on the old version, add `IgnorePkg = kaylee` to `/etc/pacman.conf`.

**Remove:** `kaylee remove` stops and disables the services, also one at a time (`kaylee remove mcp`), and then shows the
commands for the rest: the package, the public address, and the approved projects. Your settings and logs stay until
you delete them. To take out the pacman repo too, delete `/etc/pacman.d/kaylee.conf` and its `Include` line in
`/etc/pacman.conf`, and stop trusting its key: `sudo pacman-key --delete <fingerprint>`, with the `key_fingerprint` from
`packaging/install-arch.sh`.

## Where things are

| What | Where |
| - | - |
| The command | `/usr/bin/kaylee` |
| Server and scripts | `/usr/lib/kaylee/` |
| Units | `/usr/lib/systemd/user/` |
| Remote Control settings | `~/.config/kaylee/rc/<instance>.env` |
| MCP server settings | `~/.config/kaylee/kaylee.env` |
| Remote Control logs | `~/.local/state/kaylee/` |
| MCP server log | `journalctl --user -u kaylee-mcp` |
| Folder that sessions start in | `~/kaylee`, with an `AGENTS.md` that you can change |
| Approved projects and machines, and requests for projects | `/etc/kaylee/`, `/var/lib/kaylee/` |

The package owns only what is in `/usr`. Updates never touch the rest.

## Remote Control

It runs as the user unit `claude-rc@<instance>.service`, in tmux on a socket of its own: `tmux -L kaylee`, session
`claude-rc-<instance>`. The default instance is `kaylee`. `kaylee setup rc other` adds another, with its own
settings. Most commands take an instance: `kaylee restart rc other`.

### Settings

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

### Running at boot and after logout (linger)

A user's services only run while they are logged in, unless lingering is on. Setup offers to turn it on, and `kaylee status`
says when it is off. By hand: `sudo loginctl enable-linger "$USER"`.

### Restarts and the start limit

- `rc-run.sh` starts `claude remote-control` again when it exits. A run shorter than 60 s
  counts as a failure; failures back off (15 s, 30 s, 60 s, 120 s) and after 5 in a row
  the script gives up. It also gives up at once when Claude Code is definitely signed out.
  At start it retries for a while if `claude auth status` gives no answer (e.g. network
  not up yet after a reboot).
- Giving up fails the unit, and systemd starts it again 10 s later. After 5 failed
  starts within an hour systemd stops trying and the unit stays `failed`. Fix the cause
  (`kaylee status` shows the log; sign in again with `claude` and `/login` if that is
  it), then `kaylee restart rc`.

### Logs

- `rc-<instance>.log` – the supervisor's own log (starts, exits, backoff).
- `rc-<instance>.pane.log` – everything shown in the tmux pane, i.e. Claude's own
  output, including terminal escape sequences (`less -R`).
- Both are moved to `<file>.1` when they pass 5 MiB (`RC_LOG_MAX_BYTES`).
- `journalctl --user -u claude-rc@kaylee` – unit start/stop and failures.

## Development

The installed Kaylee uses nothing from a checkout of this repo, so editing files and switching branches here does not
affect it. A change reaches a machine through a [release](docs/releases.md).

To run a checkout next to an installed Kaylee, with its own settings, logs, tmux socket and port, all in `.dev/`:

```sh
deploy/dev.sh rc         # Remote Control; stop it with: deploy/dev.sh rc-stop
deploy/dev.sh mcp        # the MCP server, on port 8766
```

| Folder | What |
| - | - |
| `deploy/bin/` | The scripts in `/usr/lib/kaylee`: `rc-run.sh` keeps Claude running, `rc-reap.sh` stops one that was left over, `rc-panelog.sh` keeps the pane's log; `setup.sh` and `service.sh` are the `kaylee` commands; `unlock-mail.sh` and `claude-mail.sh` are for mail |
| `deploy/systemd/`, `deploy/share/` | The units, and the files that setup copies |
| `mcp/kaylee/` | The MCP server, in Rust, and the `kaylee` command |
| `packaging/` | The Arch package, and `install-arch.sh` |
| `.github/` | CI, the release workflow, and the scripts that sign the pacman repo |

Tests, which CI runs too:

```sh
(cd mcp/kaylee && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
python3 deploy/test/test_setup.py
shellcheck -x -P SCRIPTDIR deploy/*.sh deploy/bin/*.sh packaging/*.sh .github/scripts/*.sh
mkdir -p /tmp/kaylee-package
docker run --rm -v "$PWD":/src:ro -v /tmp/kaylee-package:/out -w /src archlinux:base-devel packaging/in-container.sh 0.0.0
docker run --rm -v "$PWD":/src:ro -w /src archlinux:base-devel .github/scripts/pacman-repo-test.sh
docker run --rm -v "$PWD":/src:ro -w /src archlinux:base-devel .github/scripts/install-arch-test.sh
```

The fourth builds the package in a clean container and installs it there.
