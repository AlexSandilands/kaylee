<p align="center">
  <img src="assets/icon/full.svg" alt="Kaylee" width="112" />
</p>

<h1 align="center">Kaylee</h1>

<p align="center">
  <strong>Always-on Claude Code for your Linux machine.</strong><br>
  Start Claude Code sessions on it from Claude, also after a reboot, and let Claude start<br>
  and check coding agents there through an MCP server of its own.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Arch%20Linux-1793D1?style=flat-square&logo=archlinux&logoColor=white" alt="Platform: Arch Linux" />
  <img src="https://img.shields.io/badge/MCP-server-8B5CF6?style=flat-square" alt="MCP server" />
  <img src="https://img.shields.io/badge/rust-server-B7410E?style=flat-square&logo=rust&logoColor=white" alt="Server in Rust" />
  <img src="https://img.shields.io/badge/license-MIT-555?style=flat-square" alt="MIT license" />
</p>

<br>

Kaylee is a personal setup, so expect to adapt names to your own. Each part is optional: a machine can have Remote
Control only.

- **Remote Control as a service.** `claude remote-control` runs under systemd in tmux, comes back after a crash or a
  reboot, and backs off when something is wrong. [More](docs/remote-control.md)
- **T3 threads and Aboard tasks from Claude.** An MCP server lets Claude start, message, stop and check agents in the
  projects you approved, on this machine and on [other machines](docs/other-machines.md) that T3 is linked to and you
  approved. [The tools](docs/tools.md)
- **Your mail.** Optionally, Claude can list, search and read your Proton mail, with the common kinds of hidden text
  taken out, and mark, star, label and archive it. Nothing can send, delete or trash mail. [More](docs/mail.md)
- **Only your sign-in gets in.** The server is on the internet through Tailscale Funnel, lets only Claude's addresses
  and your tailnet reach the sign-in, and accepts only your WorkOS user. [Security and risks](docs/security.md)
- **Root runs one short script.** Approving projects and machines, and switching tools off, need `sudo` on the machine.
  Nothing a caller can do changes them. [What you trust](docs/releases.md#what-you-trust)
- **Signed packages.** GitHub builds and signs every release; updates come with `pacman -Syu` and restart nothing.

> [!WARNING]
> A started agent has a shell, as your user. Treat being able to start one as full access to your account, and read
> [Security and risks](docs/security.md) before you set up the MCP server.

## Install

On Arch Linux and what is based on it, x86-64:

```sh
curl -fsSLO https://github.com/AlexSandilands/kaylee/releases/download/pacman/install-arch.sh
less install-arch.sh
sudo bash install-arch.sh

kaylee setup rc      # Remote Control
kaylee setup mcp     # the MCP server; do step A of docs/setup.md first
kaylee status        # what is set up, whether it runs, and in which version
```

[Installing](docs/install.md) has the rest: mail, several machines, updating, going back a version and removing.

## Learn more

| Page | What is in it |
| - | - |
| [Installing](docs/install.md) | Install, setup, update, go back, remove, and where everything is |
| [Remote Control](docs/remote-control.md) | Settings, running at boot, restarts and the start limit, logs |
| [The MCP server](docs/mcp.md) | What it does and how it fits together, with links to tools, T3, mail, other machines and setup |
| [Security and risks](docs/security.md) | The sign-in, being on the internet, and what remains |
| [Development](docs/development.md) | Trying a checkout, the checks, CI |
| [Releases](docs/releases.md) | How a release is built and signed, and what you trust |
| [All docs](docs/README.md) | The index |

<br>

<p align="center">
  <sub>MIT license. See <a href="LICENSE">LICENSE</a>.</sub>
</p>
