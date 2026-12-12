# AGENTS.md

Notes for any agent (Claude Code, T3 threads, other tools) working in this repo.

## Reporting back to the session that started you

Sessions here are usually started remotely from Alex's Claude Duet coordinator
session, titled `Project coordinator ("Claude")` in `list_sessions`.

When you finish work that your starter would want to hear about, by default send
a message back to the session that started you (`send_message`), and open it with
the result. Skip the message only if you are just waiting on something, or you
judge that no report is needed.

If no session started you (you were opened directly by a person), report in your
own reply as usual.
