# Tools

| Tool | Does |
| - | - |
| `kaylee_t3_start_thread` | Starts an agent in an approved project: in the project's own folder, moving into a new worktree and branch before it changes code; with `worktree=true` in a new one from the start, with `continue_in` in an earlier thread's, or with `worktree=false` only in the project's folder ([T3](t3.md#what-a-thread-may-do)); returns an id |
| `kaylee_t3_start_scratch_thread` | Starts an agent for a general job outside any project, such as checking a system setting |
| `kaylee_t3_send_message` | Answers the question a thread waits on, or sends a follow-up if there is none |
| `kaylee_t3_stop_thread` | Stops what a thread is doing, like the Stop button in T3 |
| `kaylee_t3_settle_thread` | Settles a thread in T3's list, or undoes that |
| `kaylee_t3_list_threads`, `kaylee_t3_search_threads` | The 20 newest threads of a project, or of those outside any; finds threads by their words |
| `kaylee_t3_get_thread` | Status, the questions it waits on, the reply to its latest message, pull requests, and the model, effort and permission mode |
| `kaylee_t3_list_models` | The providers that work now, with their models and effort levels |
| `kaylee_projects_list`, `kaylee_projects_request` | Approved and requested projects, and the other machines with theirs; leaves a request for the owner |
| `kaylee_mail_list_mailboxes`, `kaylee_mail_list`, `kaylee_mail_search`, `kaylee_mail_read` | Reads mail, once it is set up |
| `kaylee_finance_accounts`, `kaylee_finance_balances`, `kaylee_finance_transactions`, `kaylee_finance_summary`, `kaylee_finance_subscriptions`, `kaylee_finance_cards`, `kaylee_finance_holdings`, `kaylee_finance_health` | [Read bank data and brokerage holdings](finance.md#kaylees-finance-tools) from Kaylee Finance, once it is set up. Never move money or change anything at a bank |
| `kaylee_backup_status` | Says [when the newest backup of another machine arrived](#backups), and whether it is late, once its folder is set |
| `kaylee_mail_mark_read`, `kaylee_mail_mark_unread`, `kaylee_mail_star`, `kaylee_mail_unstar`, `kaylee_mail_add_label`, `kaylee_mail_remove_label`, `kaylee_mail_move`, `kaylee_mail_archive` | [Change mail](mail.md#changing-mail): flags, labels, and moves between INBOX, Archive and your folders. Never send, delete, trash or mark as spam |

- **Names.** Every tool is called `kaylee_<area>_<action>`, in lowercase with underscores, so that it is clear whose it
  is next to the tools of other connectors. The areas are `t3`, `projects`, `mail`, `finance` and
  `backup`. New tools follow this too, and a test checks it.
- **Which threads.** All those of approved projects, and those outside any project that were started through MCP or the
  `t3` command, as Kaylee's are. Of the threads without a project, she never shows or touches the ones that you opened in
  the app, their forks and subagents, or those that came from another machine. A separate thread that an agent in one of
  them starts does show. See [T3](t3.md).
- **Which machine.** The host, unless a call to start, list or search threads or to list models has `machine`, the name of another
  machine that you [approved](other-machines.md). Claude is told to give one only when you name it.
- **The acting tools** are `kaylee_t3_start_thread`, `kaylee_t3_start_scratch_thread`, `kaylee_t3_send_message`,
  `kaylee_t3_stop_thread` and `kaylee_t3_settle_thread`. All
  but stopping and settling can set an agent to work.
- **The mail change tools** are the eight that [change mail](mail.md#changing-mail). Like the acting tools, they are
  marked possibly destructive.
- **The finance tools** only read, and are marked so. They ask Kaylee Finance's read service on the host, which
  checks every parameter itself; the server has neither the bank data, the Redbark key nor IBKR's token.
- **Pull requests.** Kaylee shows the links that T3 has, not how the checks or reviews are doing. Try Claude's own GitHub
  connector for that.
- **Long jobs.** Starting returns an id in seconds, and the work runs on in T3. A status
  tool reports on it later, from any chat.
- **Limits.** Each counts the last hour, on all machines together. To change one, set it in `~/.config/kaylee/kaylee.env` and run
  `kaylee restart mcp`; `0` allows none. A refusal names the setting and says when the limit frees up.

  | Setting | Default | Counts |
  | - | - | - |
  | `KAYLEE_STARTS_PER_HOUR` | 30 | Agents started: new threads, scratch ones too |
  | `KAYLEE_MESSAGES_PER_HOUR` | 60 | `kaylee_t3_send_message`: follow-ups and answers to questions |
  | `KAYLEE_MAIL_CHANGES_PER_HOUR` | 200 | Messages changed by the [mail change tools](mail.md#changing-mail); each call takes at most 50 |

  Messages have a limit because one can set a finished thread to work again. Calls that Kaylee itself refuses do not
  count; ones that T3 or Proton's mail app refuses or does not answer do. The count is in memory, so a restart
  of the server clears it.
- **Log.** Tool names, outcomes and times, and for the mail change tools how many messages changed. Never prompts,
  replies, mail, message ids, addresses or tokens.

## Backups

If another machine backs up to the host with [restic](https://restic.net), `kaylee_backup_status` says when the newest
backup arrived, so that a scheduled task can tell you when they stop. It is there once `KAYLEE_BACKUP_FOLDER` names the
repository ([step H](setup.md#h-backups)). It only reads, takes no parameters, and needs no password.

```json
{"ok": true, "problems": [], "late": false, "newest_backup_at": "2027-01-02T03:08:54+13:00", "hours_ago": 12}
```

- **`late`** is true if the newest backup is more than 36 hours old, if there is none, if the folder cannot be read, or if the
  time is more than 5 minutes in the future. Up to 5 minutes ahead counts as now, as clocks differ a little. `problems` says which, in words to pass on. These are answers, not errors. The limit is
  for a nightly backup, and is not a setting.
- **`newest_backup_at`** is null if no backup was found, and **`hours_ago`** also if the time is more than 5 minutes in the future.
- **How it knows.** Each backup adds one file to `snapshots` in the repository, and the time of the newest is the answer.
  Removing old backups (`restic forget --prune`) leaves the times of the others alone, so it cannot make an old one look new.
- **What it cannot tell.** The time shows that a backup arrived, not that it can be restored. What the other machine does
  after that, such as removing old backups or `restic check`, can fail without any sign here. If it then tries again with a new
  backup each time, the newest one even looks fresh.

`kaylee check` shows the same in one line. A late backup does not make the check fail.

## Switching a tool off

```sh
sudo /usr/bin/kaylee tool off kaylee_mail_read
sudo /usr/bin/kaylee tool on kaylee_mail_read
```

- **At once, and for every client:** through Funnel, from the tailnet, and the mail-only server on the host. The tool is no
  longer listed, and calls to it are refused. Nothing needs a restart. A client may show its old list of tools for a
  while, but the calls are refused all the same.
- **Not a way to stop work.** A call that is already running may finish, and agents that were started go on.
- **It covers that one tool only.** To stop all starts, switch off `kaylee_t3_start_thread`,
  `kaylee_t3_start_scratch_thread` and `kaylee_t3_send_message`. `kaylee_mail_search` and `kaylee_mail_list` show parts of mail without `kaylee_mail_read`.
  To stop all changes to mail, switch off all eight [mail change tools](mail.md#changing-mail).
- **Separate from approvals.** Whether a client asks before it calls a tool stays in that client's settings. A tool
  that is switched on again is as it was.
- **The file** is `/etc/kaylee/disabled-tools`, one name per line, with `#` before a comment, and belongs to root, like the approved list. No file means that
  every tool is on. If the file or its folder is a link, damaged, unreadable, or not safe from others than root, every tool
  is off and the answer says why. `kaylee check` shows that too. To correct a damaged
  file, use `/usr/bin/sudoedit /etc/kaylee/disabled-tools`. Names of tools that no longer exist do no harm.
  A tool that was switched off by the name it had before it was [renamed](setup.md#after-the-tools-were-renamed) stays off, and
  switching it on removes both names.
- The script refuses names that Kaylee does not have, so a typo cannot look like success. It also refuses to change a
  file that the server could not use. `/etc/kaylee/lock` keeps two runs apart, and only root can open it.
