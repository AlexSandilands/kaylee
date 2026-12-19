# Kaylee's MCP server

Lets Claude Duet, and Claude on your own devices, start, message and check T3 threads and Aboard tasks on your
Linux machine, and optionally read and file your mail and read your bank accounts. It is written in Rust, in [mcp/kaylee](../mcp/kaylee).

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
                   the token to Claude                     ├─▶ Proton's mail app, on 127.0.0.1:1143
                                                           └─▶ Kaylee Finance, on /run/kaylee-finance/query.sock
```

**A started agent has a shell, as your user.** Read [Security and risks](security.md) before you set it up.

## Where to read on

The pages about the server are listed in the [index](README.md#the-mcp-server), from tools to setup.
