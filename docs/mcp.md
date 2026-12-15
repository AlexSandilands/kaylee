# Kaylee's MCP server

Lets Claude Duet, and Claude on your own devices, start, message and check T3 threads and Aboard tasks on your
Linux machine, and optionally read your mail. It is written in Rust, in [mcp/kaylee](../mcp/kaylee).

These pages are a general guide for one owner and one machine, called "the host" here. Through T3, Kaylee can also start
agents on [other machines](other-machines.md) that you approve. The guide does not record how any particular installation
is set up. The tests use fakes only, see [what the tests do not cover](development.md#what-the-tests-do-not-cover).

It speaks [MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/changelog), the current version, and the
older ones back to 2024-11-05, through the official Rust library. The tests in the repo cover
2026-07-28, and `initialize` for 2025-11-25.

Proton Mail Bridge is called "Proton's mail app" here.

## How it fits together

```
Claude ──▶ Tailscale Funnel ──▶ Tailscale on the host ─▶ kaylee serve, on 127.0.0.1:8765
             (encrypted)          (TLS ends here)          checks the origin, then the token,
                                        ▲                  on every request
Your devices, over the tailnet ─────────┘                  ├─▶ T3, on 127.0.0.1:3773
Your browser ──▶ WorkOS AuthKit, which issues              ├─▶ Aboard, on 127.0.0.1:4318
                   the token to Claude                     └─▶ Proton's mail app, on 127.0.0.1:1143
```

**A started agent has a shell, as your user.** Read [Security and risks](security.md) before you set it up.

## The pages

| Page | What is in it |
| - | - |
| [Tools](tools.md) | Every tool, which threads and machines they reach, the hourly limits, the log, switching a tool off |
| [Security and risks](security.md) | The sign-in, being on the internet, the risks, who is asked before an agent starts, mail next to agents |
| [Projects](projects.md) | Approving the projects that agents may start in |
| [T3](t3.md) | The monthly sign-in, and what a thread may do |
| [Other machines](other-machines.md) | Starting agents on machines that T3 on the host is linked to |
| [Mail](mail.md) | Reading Proton mail, read-only |
| [Setup](setup.md) | Steps A to G, and what to do after an update |
| [Architecture](architecture.md) | How the code is laid out, for changing it |
