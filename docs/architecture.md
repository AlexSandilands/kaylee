# Architecture

How the repo is laid out, and the rules that keep it that way. Agents and reviewers hold changes to it. What each part
does for the user is in the other pages: [docs/README.md](README.md).

Kaylee is three things in one package: Remote Control as a service (shell scripts and a systemd unit), an MCP server in
Rust, and a short Python script that is all that runs as root.

```
/usr/bin/kaylee (mcp/kaylee/kaylee, Python)
  ├─ as root: approve, approve-machine, tool        writes /etc/kaylee/*, and removes the request it approved
  └─ as you:  everything else, passed on to
       ├─ /usr/lib/kaylee/*.sh (deploy/bin)         setup, status, restart, remove, Remote Control, mail
       └─ /usr/lib/kaylee/kaylee-server (mcp/kaylee/src)
            serve, mail, check, projects, t3-login, cleanup, version
```

## The repo

| Folder | What |
| - | - |
| `mcp/kaylee/kaylee` | The `kaylee` command, in Python. The only code that runs as root |
| `mcp/kaylee/src/` | The MCP server, below |
| `mcp/kaylee/example.env` | Every setting of the server, with what it does. Installed as `/usr/share/kaylee/kaylee.env` |
| `finance/` | `kaylee-finance`, its own crate: the Redbark client, `ibkr/` for Interactive Brokers, the database and the sync; `query/` and `serve.rs`, the read service; `dashboard/`, its pages. [finance.md](finance.md) |
| `deploy/bin/` | The scripts in `/usr/lib/kaylee`: `rc-run.sh` keeps Claude running, `rc-reap.sh` stops one that was left over, `rc-panelog.sh` keeps the pane's log; `setup.sh`, `service.sh` and `finance.sh` are the `kaylee` commands; `unlock-mail.sh` and `claude-mail.sh` are for mail. `common.sh` is shared by setup, service, finance and unlock-mail |
| `deploy/systemd/`, `deploy/share/` | The units, and the files that setup copies |
| `deploy/finance/` | Kaylee Finance's system user and folders, for `sysusers.d` and `tmpfiles.d` |
| `deploy/dev.sh` | Runs a checkout next to the installed Kaylee ([development.md](development.md)) |
| `deploy/test/test_setup.py` | The scripts, with fakes for `systemctl`, `sudo`, `claude` and the rest |
| `packaging/` | The Arch package, and `install-arch.sh`. `install-files.sh` is the one list of what goes where |
| `.github/` | CI, the release workflow, the rulesets, and the scripts that sign the pacman repo |
| `docs/` | These pages. The package installs them |

## The server

| File in `mcp/kaylee/src` | Job |
| - | - |
| `main.rs`, `cli.rs`, `error.rs` | The commands of the server: `serve`, `mail`, `check`, `projects`, `t3-login`, `cleanup`, `version`; the refusal that every tool can answer with |
| `config.rs` | Settings, see [example.env](../mcp/kaylee/example.env) |
| `http.rs`, `auth.rs` | The public side: origin and token checks, limits, sign-in metadata |
| `tools/`, `limit.rs` | Every tool Claude can see, one file per area, and the log; the hourly limits |
| `projects/` | The approved projects and machines, and requests; `git.rs` runs Git in an approved folder |
| `switches.rs` | The tools that are switched off |
| `t3/` | `start.rs`, `threads.rs` and `open.rs` have the thread tools, `areas.rs` decides which threads Kaylee may see, `machines.rs` lists the other machines, `cleanup.rs` finds the worktrees that `kaylee cleanup` removes; `client.rs` calls T3, only the tools it names; `login.rs` signs in, and `pairing.rs` does that without a browser for `kaylee t3-login`; `models.rs` and `questions.rs` check what a caller chooses and answers |
| `mail/` | `mod.rs` lists, searches and reads; `change.rs` marks, labels and moves; `imap.rs` talks to the app; `text.rs` and `html.rs` clean messages |
| `finance.rs` | Asks Kaylee Finance's read service over its socket |
| `backup.rs` | Finds when the newest backup arrived, from the times of the files in the backup folder |
| `tests/`, `t3/tests/`, `mail/tests.rs` | The server over HTTP, the T3 tools with a fake T3, and mail against a fake app |

## Boundaries

Each rule keeps a security property in one place, where a reviewer can see it.

- **`tools/` is thin.** A tool checks its arguments, takes from the hourly limit if it starts, messages or changes something, and
  calls the area modules: `t3`, `projects`, `mail`, `finance` or `backup`. What it does lives there. A new tool goes in the file for its area, named
  by the rule in [AGENTS.md](../AGENTS.md#conventions); a new area gets its own file here and its own module beside `t3/`.
- **Only `t3/client.rs` calls T3's tools**, and only those in its `Tool` list; `t3/login.rs` only does the sign-in. The
  arguments are built in the other files of `t3/`, never from what a caller sent as is. Every call about a thread or a
  project goes through a `Site`, so it reaches the machine meant.
- **In the server, only `t3/pairing.rs` starts the `t3` command**, to make a pairing code, and only `kaylee t3-login` in `cli.rs` calls it. It gives
  full access to T3, so no tool may reach it. The code, and what the command prints, never leave it, except for the code to T3.
- **Only `t3/open.rs` finds a single thread**, and only one that `t3/areas.rs` lets Kaylee see.
- **Only `projects/` reads the approved lists**, and `switches.rs` the switched-off tools beside them, at fixed paths.
  No setting or environment variable moves them.
- **Only `kaylee cleanup` removes files, worktrees or branches**, through `t3/cleanup.rs` and `projects/git.rs`, on the host, after a yes in a
  terminal. No tool reaches it. Git runs with `--git-dir` and `--work-tree` set to an approved folder, or in a worktree that Git listed for one.
- **Only the root script writes them.** The server never writes in `/etc/kaylee`, and refuses to run as root.
- **Only `mail/imap.rs` talks to the mail app**, and opens mailboxes read-only, except in `Changing`. That checks
  where each message may go, and has no command that deletes mail or puts it in Trash, Spam, Drafts or Sent.
- **Only `finance/src/redbark/client.rs` talks to Redbark**, with GET only, to the paths in its `ALLOWED` list. Only
  `kaylee-finance` links it; the MCP server never holds the Redbark key. Its errors keep Redbark's code and request id,
  never an answer's text, and its log has no amounts, descriptions, account names or keys ([finance.md](finance.md)).
- **Only `finance/src/ibkr/client.rs` talks to Interactive Brokers**, with GET only, to its fixed addresses. IBKR takes
  the token in the URL, so no URL is ever logged or put in an error. `ibkr/mod.rs` reads the report into the same
  holdings and trades as Redbark's, and `ibkr/sync.rs` saves them.
- **Only `finance/src/query/` reads the bank data**, from a connection opened read only and `query_only`, and only for the
  kinds in `KINDS`. Each kind's parameters are a struct that refuses unknown fields; values are bound, never spliced
  into SQL. `finance/src/serve.rs` answers on the socket only the user that `owner_uid` names, and the MCP server's
  `finance.rs` is its only caller there. A test checks that every parameter a tool sends is a field the service takes.
- **`finance/src/dashboard/` draws pages from `query/` answers only**, in the read service's process, never from SQL of
  its own. Its `guard` checks every request before a page is drawn: the Tailscale headers, the host and the login in
  `[dashboard]`. Every bit of bank text goes through `html::esc`; the snapshot tests in `finance/src/tests/dashboard.rs`
  keep a hostile description from ever coming out as markup (`UPDATE_SNAPSHOTS=1` rewrites them after a change).
- **Only `backup.rs` looks in the backup folder**, at the times of the files in `snapshots` and nothing else. It opens no file, and
  an answer never has the path, a file's name or the system's error. The folder comes from the settings, never from a caller.
- **Refusals are sentences for the caller**: `crate::refuse` and `crate::Result` from `error.rs`. They say what happened
  and who can change it. Do not pass on raw errors from T3 or IMAP without saying what they mean.
- **Settings come from `config.rs`** only. A new one goes there, in `example.env`, and on the page that uses it.
- **The shell scripts share `deploy/bin/common.sh`.** Anything that needs root goes through `as_root` there, which shows
  the command and runs it only after a yes in a terminal.

## Comments

- Every file starts with a `//!` (or `#`, or a docstring) that says what it is for and what it must never do. Keep it
  true when the file changes.
- Comments say why, where the code does not. Not what the next line does.
- Short sentences in plain English, as in the rest of the repo. Name the thing, not "this" or "it" from three lines up.
- Doc comments on tools are what Claude reads: say what the tool does, what it refuses, and what only the owner can do.

## Tests

The tests run the real code against fakes of what is outside: a fake AuthKit, T3 and mail app in Rust, and
fake commands for the scripts. Put a test next to the fakes it needs: `tests/` for the server over HTTP, `t3/tests/`
for T3, `mail/tests.rs` for mail, `projects/tests.rs` for approvals, `finance/src/tests/` for the syncs against a fake
Redbark and a fake IBKR and for the read service, `tests/finance.rs` for the tools against a fake service, `tests/backup.rs` for the
backup tool, and a `mod tests` at the end of a file for a small unit such as `limit.rs` or `mail/text.rs`.

**Worth adding:**

- **Every refusal that keeps something safe**: a path that is a link, a list that others can write, a thread that Kaylee
  may not see, a machine that is not approved, a tool that is switched off, a header that Tailscale would not send. A
  test that the safe answer is no, and that nothing was done.
- **The edges of what is parsed from outside**: tokens, headers, mail (HTML, encodings, hidden text), T3's answers,
  request files. Odd input from real cases, as a test with that input.
- **Rules that two places must agree on**, such as the tool names in the script and the server, or the old names.
- **A bug that was fixed**, with the input that showed it.
- **What a caller sees**: the result or refusal text where Claude acts on it.

**Pointless:**

- Tests of the libraries (rmcp, axum, serde), or that a struct holds what was just put in it.
- Tests that repeat the code: a constant compared with itself, a mock that returns what the test then checks.
- Tests of the real services. They cannot run in CI; say what was tried by hand in
  [development.md](development.md#what-the-tests-do-not-cover) instead.
- Exact log lines or wording that no caller acts on.
