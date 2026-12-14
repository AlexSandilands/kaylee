# AGENTS.md

The folder where Kaylee's Remote Control sessions start on this machine. It is not a repo, and holds no
project: work in the project's own folder.

## Reporting back to the session that started you

Sessions here are usually started remotely by a coordinator session.

When you finish work that your starter would want to hear about, by default send
a message back to the session that started you (`send_message`), and open it with
the result. Skip the message only if you are just waiting on something, or you
judge that no report is needed.

If no session started you (you were opened directly by a person), report in your
own reply as usual.

## Kaylee itself

Do not restart, stop, set up or remove Kaylee's services (`kaylee restart`, `setup`, `remove`) from a
session here unless asked: this session runs under one of them. `kaylee status` is safe.
