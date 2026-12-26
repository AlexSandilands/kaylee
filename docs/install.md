# Installing

Each part of Kaylee is optional. A machine can have Remote Control only.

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
kaylee setup rc      # Remote Control: remote-control.md
kaylee setup mcp     # the MCP server: mcp.md. Do step A of setup.md first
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

Do the same on each. Every machine has its own settings, and its own copy of what is in your home folder under [Where things are](#where-things-are). In
Claude, Remote Control shows up as `<host name> · kaylee`, unless `RC_NAME` says otherwise.

## Update, go back, remove

**Update:** `sudo pacman -Syu`, with everything else. An update never restarts a running service: the old version
goes on until you restart it or the machine reboots. `kaylee status` says when that is the case. Then:

```sh
kaylee restart       # all that is in use. Asks first: it ends the Remote Control sessions on this machine
kaylee restart mcp   # only the MCP server; threads and tasks go on
```

Kaylee Finance's read service is a system service, which `kaylee restart` leaves alone. An older one refuses a database
that a newer sync has updated, so the finance tools and the dashboard answer nothing until you restart it too:

```sh
sudo systemctl restart kaylee-finance-serve.service
```

**Go back a version:** every release has its own signed package. The pacman repo has only the newest.

```sh
sudo pacman -U https://github.com/AlexSandilands/kaylee/releases/download/v1.2.3/kaylee-1.2.3-1-x86_64.pkg.tar.zst
kaylee restart
```

The next `pacman -Syu` updates it again. To stay on the old version, add `IgnorePkg = kaylee` to `/etc/pacman.conf`.

**Remove:** `kaylee remove` stops and disables the services, also one at a time (`kaylee remove mcp`), and then shows the
commands for the rest: the package, the public address, the approved projects, and Kaylee Finance with its bank data.
Your settings and logs stay until you delete them. To take out the pacman repo too, delete `/etc/pacman.d/kaylee.conf` and its `Include` line in
`/etc/pacman.conf`, and stop trusting its key: `sudo pacman-key --delete <fingerprint>`, with the `key_fingerprint` from
`packaging/install-arch.sh`.

## Where things are

| What | Where |
| - | - |
| The command | `/usr/bin/kaylee` |
| Server and scripts | `/usr/lib/kaylee/` |
| Units | `/usr/lib/systemd/user/`, and Kaylee Finance's in `/usr/lib/systemd/system/` |
| These docs | `/usr/share/doc/kaylee/` |
| Remote Control settings | `~/.config/kaylee/rc/<instance>.env` |
| MCP server settings | `~/.config/kaylee/kaylee.env` |
| Remote Control logs | `~/.local/state/kaylee/` |
| MCP server log | `journalctl --user -u kaylee-mcp` |
| Folder that sessions start in | `~/kaylee`, with an `AGENTS.md` that you can change |
| Approved projects and machines, and requests for projects | `/etc/kaylee/`, `/var/lib/kaylee/` |
| Kaylee Finance's settings | `/etc/kaylee/finance.toml` |
| Kaylee Finance's Redbark key, encrypted | `/etc/credstore.encrypted/redbark-api-key` |
| Its Interactive Brokers token, encrypted, if you use one | `/etc/credstore.encrypted/ibkr-flex-token` |
| Bank data and its encrypted backups | `/var/lib/kaylee-finance/`, only for the `kaylee-finance` user |
| Kaylee Finance's log | `journalctl -u 'kaylee-finance-*'` |

The package owns only what is in `/usr`. Updates never touch the rest.

