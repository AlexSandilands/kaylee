# Kaylee's MCP server

Lets Claude Duet, and Claude on your own devices, start, message and check T3 threads and Aboard tasks on your
Linux machine, and optionally read your mail. It is written in Rust, in [mcp/kaylee](../mcp/kaylee).

This is a general guide for one owner and one machine, called "the host" here. Through T3, Kaylee can also start agents on
[other machines](#other-machines) that you approve. The guide does not record how any particular installation is set up.
The tests use fakes only, see [Not tested](#not-tested).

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

| File in `mcp/kaylee/src` | Job |
| - | - |
| [`kaylee`](../mcp/kaylee/kaylee), one folder up | `sudo /usr/bin/kaylee approve`, `… approve-machine` and `… tool`: the only code that runs as root. Passes other commands on |
| `main.rs`, `cli.rs`, `error.rs` | The other commands of the server: `serve`, `mail`, `check`, `projects`, `t3-login`, `version`; the refusal that every tool can answer with |
| `config.rs` | Settings, see [example.env](../mcp/kaylee/example.env) |
| `http.rs`, `auth.rs` | The public side: origin and token checks, limits, sign-in metadata |
| `tools/`, `limit.rs` | Every tool Claude can see, one file per area, and the log; the start limit |
| `projects/` | The approved projects and machines, and requests |
| `switches.rs` | The tools that are switched off |
| `t3/` | `start.rs`, `threads.rs` and `open.rs` have the thread tools, `areas.rs` decides which threads Kaylee may see, `machines.rs` lists the other machines; `client.rs` calls T3, only the tools it names; `login.rs` signs in; `models.rs` and `questions.rs` check what a caller chooses and answers |
| `aboard.rs` | Aboard |
| `mail/` | `mod.rs` lists, searches and reads; `imap.rs` talks to the app; `text.rs` and `html.rs` clean messages |
| `tests/`, `t3/tests/`, `mail/tests.rs` | The server over HTTP, the T3 tools with a fake T3, and mail against a fake app |

## Tools

| Tool | Does |
| - | - |
| `kaylee_t3_start_thread` | Starts an agent in an approved project, in a new worktree and a new branch from `main`, or with `worktree=false` in the project's own folder; returns an id |
| `kaylee_t3_start_scratch_thread` | Starts an agent for a general job outside any project, such as checking a system setting |
| `kaylee_t3_send_message` | Answers the question a thread waits on, or sends a follow-up if there is none |
| `kaylee_t3_stop_thread` | Stops what a thread is doing, like the Stop button in T3 |
| `kaylee_t3_settle_thread` | Settles a thread in T3's list, or undoes that |
| `kaylee_t3_list_threads`, `kaylee_t3_search_threads` | The 20 newest threads of a project, or of those outside any; finds threads by their words |
| `kaylee_t3_get_thread` | Status, the questions it waits on, the reply to its latest message, pull requests, and the model, effort and permission mode |
| `kaylee_t3_list_models` | The providers that work now, with their models and effort levels |
| `kaylee_aboard_create_task` | Creates a task with a plan; `run=true` also lets Autopilot start it |
| `kaylee_aboard_run_task` | Lets Autopilot start a task that is in Planned |
| `kaylee_aboard_list_tasks`, `kaylee_aboard_get_task` | Status, plan, pull request, how a run went |
| `kaylee_projects_list`, `kaylee_projects_request` | Approved and requested projects, and the other machines with theirs; leaves a request for the owner |
| `kaylee_mail_list_mailboxes`, `kaylee_mail_list`, `kaylee_mail_search`, `kaylee_mail_read` | Read-only mail, once it is set up |

- **Names.** Every tool is called `kaylee_<area>_<action>`, in lowercase with underscores, so that it is clear whose it
  is next to the tools of other connectors. The areas are `t3`, `aboard`, `projects` and `mail`. New tools follow
  this too, and a test checks it.
- **Which threads.** All those of approved projects, and those outside any project that were started through MCP or the
  `t3` command, as Kaylee's are. Of the threads without a project, she never shows or touches the ones that you opened in
  the app, their forks and subagents, or those that came from another machine. A separate thread that an agent in one of
  them starts does show. See [T3](#t3).
- **Which machine.** The host, unless a call to start, list or search threads or to list models has `machine`, the name of another
  machine that you [approved](#other-machines). Claude is told to give one only when you name it.
- **The acting tools** are `kaylee_t3_start_thread`, `kaylee_t3_start_scratch_thread`, `kaylee_t3_send_message`,
  `kaylee_t3_stop_thread`, `kaylee_t3_settle_thread`, `kaylee_aboard_create_task` and `kaylee_aboard_run_task`. All
  but stopping and settling can set an agent to work.
- **Pull requests.** Kaylee shows the links that T3 has, not how the checks or reviews are doing. Try Claude's own GitHub
  connector for that.
- **Long jobs.** Starting returns an id in seconds, and the work runs on in T3 or Aboard. A status
  tool reports on it later, from any chat.
- **Auto-merge.** Kaylee always creates tasks with it off, refuses to run a task that has it on, and turns
  it off again in the same step that starts one.
- **Aboard projects** are matched by folder, not by name. Titles on the board can have line breaks and so
  imitate another task; Kaylee refuses a task whose text is not clear about its project. Aboard itself
  refuses to change a task that another of its machines holds, and Kaylee passes that on.
- **Limits.** Each counts the last hour, on all machines together. To change one, set it in `~/.config/kaylee/kaylee.env` and run
  `kaylee restart mcp`; `0` allows none. A refusal names the setting and says when the limit frees up.

  | Setting | Default | Counts |
  | - | - | - |
  | `KAYLEE_STARTS_PER_HOUR` | 30 | Agents started: new threads, scratch ones too, `kaylee_aboard_run_task`, and `kaylee_aboard_create_task` with `run=true` |
  | `KAYLEE_MESSAGES_PER_HOUR` | 60 | `kaylee_t3_send_message`: follow-ups and answers to questions |
  | `KAYLEE_NEW_TASKS_PER_HOUR` | 30 | `kaylee_aboard_create_task` |

  Messages have a limit because one can set a finished thread to work again. Calls that Kaylee itself refuses do not
  count; ones that T3 or Aboard refuses or does not answer do. The count is in memory, so a restart of the server clears
  it.
- **Log.** Tool names, outcomes and times. Never prompts, replies, mail, addresses or tokens.

### Switching a tool off

```sh
sudo /usr/bin/kaylee tool off kaylee_mail_read
sudo /usr/bin/kaylee tool on kaylee_mail_read
```

- **At once, and for every client:** through Funnel, from the tailnet, and the mail-only server on the host. The tool is no
  longer listed, and calls to it are refused. Nothing needs a restart. A client may show its old list of tools for a
  while, but the calls are refused all the same.
- **Not a way to stop work.** A call that is already running may finish, and agents that were started go on.
- **It covers that one tool only.** `kaylee_aboard_create_task` can also start an agent, with `run=true`, so to stop all starts, switch off
  `kaylee_t3_start_thread`, `kaylee_t3_start_scratch_thread`, `kaylee_t3_send_message`, `kaylee_aboard_create_task` and
  `kaylee_aboard_run_task`. `kaylee_mail_search` and `kaylee_mail_list` show parts of mail without `kaylee_mail_read`.
- **Separate from approvals.** Whether a client asks before it calls a tool stays in that client's settings. A tool
  that is switched on again is as it was.
- **The file** is `/etc/kaylee/disabled-tools`, one name per line, with `#` before a comment, and belongs to root, like the approved list. No file means that
  every tool is on. If the file or its folder is a link, damaged, unreadable, or not safe from others than root, every tool
  is off and the answer says why. `kaylee check` shows that too. To correct a damaged
  file, use `/usr/bin/sudoedit /etc/kaylee/disabled-tools`. Names of tools that no longer exist do no harm.
  A tool that was switched off by the name it had before it was [renamed](#after-the-tools-were-renamed) stays off, and
  switching it on removes both names.
- The script refuses names that Kaylee does not have, so a typo cannot look like success. It also refuses to change a
  file that the server could not use. `/etc/kaylee/lock` keeps two runs apart, and only root can open it.

## Sign-in

[AuthKit](https://workos.com/docs/authkit/mcp) signs you in and gives Claude a token that lasts
[five minutes by default](https://workos.com/docs/authkit/mcp#token-and-authorization-lifetimes);
Claude renews it. Kaylee accepts a token only if:

| Claim | Must be |
| - | - |
| signature | RS256, by a key from `<AuthKit domain>/oauth2/jwks` |
| `iss` | The AuthKit domain |
| `aud` | Kaylee's public address, exactly. AuthKit sets it from the Resource Indicator |
| `exp` | In the future, or at most 60 seconds ago, as clocks differ |
| `sub` | The owner's WorkOS user id. It stays the same when the email address changes |
| `sub_profile`, `act` | Absent. They mark agent identities, and someone acting for the user |

Anyone else gets 403, and a missing or bad token 401.

- **How Claude finds AuthKit.** The 401 points to `/.well-known/oauth-protected-resource/mcp`, which
  names the address and the AuthKit domain. [Claude requires](https://claude.com/docs/connectors/building/authentication)
  that address to match what was typed into it.
- **How Claude registers.** With a Client ID Metadata Document (CIMD), a public page that describes
  Claude. AuthKit has it [off by default](https://workos.com/docs/authkit/mcp#enabling-client-id-metadata-document-cimd).
  The older way, dynamic registration, can stay off.
- **Keeping others out.** Turn sign-up off in WorkOS (step A). Either way, only one user id gets in.

**What this does not check is the Claude account.** Anthropic documents nothing that tells a server
which account is calling. Another Claude account can add the address but cannot finish the sign-in.
Anyone in your own Claude account can use the connector once it is connected.

## Being on the internet

[Funnel](https://tailscale.com/docs/features/tailscale-funnel) offers only the machine's own
`ts.net` name, on port 443, 8443 or 10000. Tailscale's relays cannot read the traffic. The name ends
up in public certificate logs, so assume that it is known and will be probed.

No proxy checks sign-in first, so Kaylee does:

- It listens on 127.0.0.1 only. Until a request passes the origin and token checks, only its headers are read.
- Signed-in requests are limited to 256 KB and 200 seconds, and eight run at a time; more wait. Other `Host`
  and `Origin` values get 403 from the tools, after the sign-in check.
- A slow caller from outside holds up Tailscale, not Kaylee: Tailscale passes a request on once it has all its headers.
- Unknown keys make it ask AuthKit at most every 30 seconds, or 3 after a fetch that failed or whose caller hung up. Known ones keep working meanwhile.
- systemd limits it to 1 GB of memory. It does not limit the number of requests.

### Who gets as far as the sign-in

From the internet, only [Anthropic's outbound addresses](https://platform.claude.com/docs/en/api/ip-addresses),
`160.79.104.0/21` and `153.61.208.0/20` (checked on 13 December 2026). From the tailnet, every device,
and also the devices of people that the host is shared with in Tailscale.
Anyone else gets 403. Passing only means being allowed to sign in: all Anthropic customers share those
addresses, so the filter keeps scanners out and identifies nobody.

Tailscale sends both kinds of request to the same port, and writes two headers that tell them apart.
It replaces whatever the caller put there:

| | `Tailscale-Funnel-Request` | `X-Forwarded-For` |
| - | - | - |
| Through Funnel | `?1` | The caller's internet address |
| From the tailnet | Absent | The device's address, in `100.64.0.0/10` or `fd7a:115c:a1e0::/48` |

Kaylee accepts exactly those two patterns. Anything missing, repeated, malformed or contradictory is
refused. It ignores the `Tailscale-User-*` headers: devices with a tag have none, and the token says who
it is. This comes from the source of Tailscale 1.106.4; check it again for other versions
([serve.go](https://github.com/tailscale/tailscale/blob/v1.106.4/ipn/ipnlocal/serve.go),
`addProxyForwardedHeaders` and `addTailscaleIdentityHeaders`), which has a
[test](https://github.com/tailscale/tailscale/blob/v1.106.4/ipn/ipnlocal/serve_test.go) for forged headers.

- **The same name works in both places.** On the tailnet, MagicDNS gives the host's tailnet address, so the
  request does not go through Funnel. A device that uses public DNS instead does, and is refused.
- **The sign-in metadata is behind the filter too.** Only Claude's servers and Claude Code on the tailnet
  fetch it. Your browser goes to AuthKit, not here.
- **Programs on the host can write any header**, so the filter does not stop them. The token check does.
- **If Anthropic changes its addresses**, Claude Duet gets 403 until `ANTHROPIC` in `http.rs` is changed.
  They are in the code because Anthropic promises notice, and a setting could be made too wide by mistake.

## Projects

The approved list is `/etc/kaylee/projects`, one `name /folder` per line, and belongs to root. `kaylee_t3_start_thread`
needs a project that T3 has too, with the same folder. For a worktree it must have a branch called `main`; there is no
setting for another name.

1. `kaylee_projects_request` takes the name of a Git project in `~/Projects` and saves a request in
   `/var/lib/kaylee/requests`. That is all a remote caller can do.
2. `kaylee projects` on the host shows what is approved and requested.
3. `sudo /usr/bin/kaylee approve NAME` shows the real folder and asks you to type the name.
   With a folder after the name, it needs no request. The server picks the change up by itself.
4. To take a project off, delete its line with `/usr/bin/sudoedit /etc/kaylee/projects`. To drop a request, delete its
   file: `rm /var/lib/kaylee/requests/NAME`.

A request is untrusted text, as any program of yours could write one. Approval refuses odd names,
control characters, links in the path, and folders that are not the main folder of a Git project. The
server does not use a list, or a folder for it, that anyone but root could have written. All paths are
fixed in the programs. No setting moves them.

`approve`, like `tool`, is part of a [short script](../mcp/kaylee/kaylee) rather than part of the server, so that what runs as
root stays small enough to read. It comes with the signed package, which GitHub builds, not your own machine:
[what you trust](releases.md#what-you-trust). The server refuses to run as root, and so does everything else in Kaylee.

**This protects the list, and nothing more.** See the first risk below.

## T3

Kaylee uses T3's own MCP server, at `KAYLEE_T3_URL`, which can only be on the host itself.

### The monthly sign-in

`kaylee t3-login` signs Kaylee in to T3 (step B6). T3 gives a sign-in for 30 days and no way to renew it, so you do this
about once a month.

- **In the last seven days**, every result of a T3 tool that worked has a warning, and Claude is told to pass it on. `kaylee check` shows the days that are left.
- **When it has ended**, the T3 tools say so and do nothing. Aboard and mail go on.
- **A new sign-in works at once**, without a restart, and ends the one before.
- **It needs Full access.** T3 refuses to message, stop or settle a thread that may do more than the client that asks.
- **The file** is `~/.config/kaylee/t3-token`, which only your user can read. It allows everything T3's MCP server offers, also
  changing projects and settings. Kaylee calls only the twelve T3 tools that `client.rs` names. One of those, which lists the linked
  machines, may be missing. To end the sign-in, revoke Kaylee in T3 under Settings > Sharing & access, and delete the file.

### What a thread may do

No caller can choose T3's [permission mode](https://github.com/pingdotgg/t3code/blob/main/docs/user/permission-modes.md). It
depends on how the thread starts, and the result says which one it got:

| Start | Works in | Mode |
| - | - | - |
| `kaylee_t3_start_thread` | A new worktree and branch | The project's default in T3, which is Full access unless you changed it |
| … with `worktree=false` | The project's own folder, with your uncommitted work in it | Auto |
| `kaylee_t3_start_scratch_thread` | An empty folder in `~/.t3/scratch` | Auto |

**Auto is not a fence.** The provider's own review lets an agent do what looks routine without asking, which includes editing and
deleting files and running commands, and asks about what looks risky. The agent runs as your user and can reach all that you
can. The folder it starts in limits nothing. The opening instructions tell it to look before it changes anything, to leave your uncommitted work alone, and not to
use `sudo`, but that is only text.

- **Questions and approvals.** Claude can answer an agent's questions with `kaylee_t3_send_message`. Only you can approve a risky
  command, give a secret or link another machine, in the T3 app. `kaylee_t3_get_thread` says when a thread waits for that.
  Some questions do not hold up the agent, such as those from before T3 restarted. Claude can answer them too, but a plain
  message then goes to the agent as a follow-up.
- **Providers without Auto** are refused for the two starts that need it.
- **Provider, model and effort** can be chosen for each start. Left out, they are `claudeAgent`, `KAYLEE_T3_MODEL` and the model's own
  default effort. Another provider needs a model too. Unknown values are refused, with the ones there are.
- **A lost answer or an error.** T3 can fail after it has done what was asked. So when it starts a thread, sends a message or stops
  a thread, Kaylee asks once more with the same request id, which T3 does only once. If that fails too, she passes on what T3 said and
  where to check. She does not repeat settling a thread or answering a question, and says where to check at once.
- **A message that waits for its turn** hides the reply to the one before it, so that Claude does not take that for the new one.

Checked against the source of T3 Code 0.1.16-nightly.20261211.6081. Kaylee finds the threads outside any project by the folder
`~/.t3/scratch`, so a T3 with its data elsewhere shows none.

## Other machines

T3 on the host can be [linked](https://github.com/pingdotgg/t3code/blob/main/docs/user/remote-access.md#link-another-environment) to
T3 on another machine, and passes Kaylee's calls on to it. So one connector is enough, and the other machine needs no Kaylee, no
public address and no monthly sign-in. Aboard, mail and requests for projects stay on the host.

**What you allow with this:** whoever can use the connector can then also start agents on that machine, in **every project that T3
has there**, also in ones that are added later. An agent there runs as the user of T3 on that machine, and can reach all that this
user can. See [Risks](#risks).

### Linking and approving

Two steps, and both are yours. No tool of Kaylee links a machine or approves one.

1. **Link it in T3**, on the host: Settings > Environments > Linked environments > Link. One way is enough, from the host to the other
   machine. Choose the link's access:

   | Access | What Kaylee can do there |
   | - | - |
   | Full access | Start threads in the mode that the project has there. Message, stop and settle **every** thread in the projects there |
   | Auto | Start threads, at most in Auto. Change only threads that came through this link |
   | Auto-accept edits, or Supervised | The same, at most in that mode. Starts with `worktree=false` and outside a project are refused, as they need Auto |
   | Read only | Only list, search and read threads. She cannot start, message, stop or settle any |

   Reading is not limited: with any access, she can read all threads in the projects there. Below Full access, T3 also skips the
   setup scripts of the projects.
2. **Approve it**, on the host. `kaylee projects` shows each linked machine with its T3 id and the command:

   ```sh
   sudo /usr/bin/kaylee approve-machine bridge T3-ID
   ```

   It says what you allow and asks you to type the name. You can choose another name than T3 has. The server picks it up by itself.
   `kaylee check` then shows whether the machine answers, the link's access, and how many days it has left. A problem there is a
   `note`, not a failure, as the host works without it.

Threads outside any project need an approval of their own: the same command with `scratch` at the end, at once or later. Until then,
Kaylee neither starts nor shows any there.

Approvals are in `/etc/kaylee/machines`, one `NAME T3-ID` or `NAME T3-ID scratch` per line. The file belongs to root and is
checked like the list of projects. The id counts, not the name, so another machine that calls itself `bridge` gets nothing. If the
file is damaged, the host itself goes on working. Never approve the host's own id: that would open all its projects, also the ones you
did not approve. `kaylee projects` does not offer it.

**To take a machine off**, delete its line with `/usr/bin/sudoedit /etc/kaylee/machines`. That works at once for new calls, but does not
stop agents that are running there. Removing the link in T3 stops Kaylee too, and everything else that uses the link.

### Using one

- **Ask for it by name:** "start a thread on bridge". `kaylee_projects_list` shows the approved machines, whether they answer, and
  their projects.
- **Projects there** go by the last part of their folder, not by their title in T3. If two have the same name, neither can be used until
  you rename a folder or take one out of T3. A project in a folder called `scratch` is left out. For a worktree, a project needs a
  branch called `main`, as on the host.
- **Thread ids** start with the machine's name, as in `bridge/…`, so that messages and stops go to the right one. If you
  approve the machine under another name, ids from before no longer work.
- **If it does not work,** the answer says why: the machine does not answer, is not linked, its link has expired, the link does not
  allow it, or links are switched off in T3. Kaylee never falls back to the host.
- **Links expire** after 30 days without use. Then link the machine again in T3. The approval stays.

## Mail

Uses [Proton Mail Bridge](https://proton.me/support/imap-smtp-and-pop3-setup), which needs a paid
plan, over its local IMAP server. Once it is set up, every signed-in caller has the mail tools. To turn
them off, [switch off each of the four](#switching-a-tool-off), which works at once. Or take the mail settings out and restart.

- **What Claude reads goes to Anthropic**, in plain text, and is kept like any other chat. Only set mail up if you accept that.
- **Read-only.** No tool sends, deletes, moves or marks mail. Mailboxes are opened read-only and
  messages fetched without marking them read. But this is a property of Kaylee: the app's
  password also allows sending and deleting.
- **Untrusted.** Claude sees the HTML version of a message where there is one, as a mail app does. Scripts, invisible
  characters and the common kinds of hidden text are removed, but not all: text hidden by a style sheet, or white
  on white, gets through. When Kaylee left out text as hidden, the result says so,
  and also when it gives the plain version because it found no visible text in the HTML. Links show where they really go, senders always show their address, and attachments
  are listed by name only. This helps. It does not prevent prompt injection.
- **Large messages.** Of each message, Kaylee reads the first 10 MB, 400 KB of HTML, and no headers over 128 KB. It
  says so when something is missing.
- **Search.** The app's own search misses accented words and phrases split over two lines. So Kaylee
  decodes the newest 500 messages itself, up to 256 KB of each, and uses the app's search only beyond those.
  Each result says
  whether it covered everything. A match found only in hidden text is not listed, but the result says that there was one.
- **Locked after a reboot.** The app keeps its keys in a keyring that only a passphrase opens.
  If it starts while the keyring is locked, it
  [resets its stored accounts](https://github.com/ProtonMail/proton-bridge/blob/master/internal/app/vault.go)
  after a few tries. So it must not start at boot, and a systemd
  [drop-in](../deploy/systemd/protonmail-bridge.service.d/10-only-when-unlocked.conf) skips any start
  while the keyring is locked. Until you run `kaylee unlock-mail`, the mail tools answer that
  mail is locked and that only the owner can change that. The keyring then stays open until the next reboot.

## Risks

**A started agent has a shell, as your user.** Whoever controls the prompt can in effect do anything that you
can, and read what you can read. The project list limits where an agent starts, not what it can reach. The same goes for every
other machine that you approve.
Nothing in Kaylee can prevent that, so treat being able to start an agent as full access to your account.

| Risk | What limits it | What remains |
| - | - | - |
| Instructions hidden in mail, a thread or a task make Claude start or message an agent, or leak something | Acting tools are marked destructive. Claude is told not to act on such text | No guarantee. The real barrier is approving each start by hand, which a session without approvals does not have, see below |
| Mail contains sign-in codes and password reset links | Read-only | Whoever can use the connector can read them |
| Your Claude account or WorkOS sign-in is taken over | Turn on two-factor for both | Full use of the tools |
| You approve a sign-in that someone else started | Claude's sign-in page names the application | Only approve right after clicking Connect in Claude |
| A stolen token | It lasts five minutes | Renewal has [no end date](https://workos.com/docs/authkit/mcp#token-and-authorization-lifetimes), until revoked |
| An agent without a worktree damages your uncommitted work, or the host | It is told to look first and to leave alone what is not its own. T3's Auto mode asks about risky steps | Auto decides by itself what is risky. Worktrees are the default for projects; switch off `kaylee_t3_start_scratch_thread` if you do not need it |
| Someone reads the file with Kaylee's T3 sign-in | Only your user can read it, T3 listens on the host only, and it ends after 30 days | Full use of T3. Any program of yours could read it, but it could also use T3's own files |
| An approved [other machine](#other-machines) gives whoever controls the connector a shell there too | Only you can link and approve one, with sudo on the host. The link's access in T3 limits the mode, and below Full access also which threads can be changed | Every project T3 has there, also later ones, and all that its user can reach. Whoever can add a project to T3 there adds it for Kaylee too |
| Work reaches main unseen | No auto-merge; threads are told not to push or merge unless the request asks for it | Telling is not a lock. Branch protection is |
| An agent plants code that root then runs | Root only runs a short script from the signed package, never the compiled server. It is not built on your machine | Whoever has your GitHub login can publish a release ([more](releases.md#what-you-trust)). Your own shell can have been changed, see step B |

### Who is asked before an agent starts

- **The server does not decide this.** It does not mark the seven [acting tools](#tools) with
  `anthropic/requiresUserInteraction`, and only labels them as possibly destructive, which is a hint. Approval is left to the settings for each tool in
  each client, so that it is easy to change later.
- **In Claude Duet**, set the seven acting tools to "Always ask" in the connector's settings. A message counts as much as a
  start: it can give a running agent a new job, or answer a question it should have asked you.
- **Claude Code sessions** on your machines follow the permission mode that is set there.

The marker is the stricter choice. Once the connector exists, Claude Code sessions
[get it too](https://code.claude.com/docs/en/mcp#use-mcp-servers-from-claude-ai), including any that you let run
without approvals. A personal "Always ask" may not apply there: Claude's
documentation describes it for chat and Cowork only. With [the marker](https://code.claude.com/docs/en/mcp#require-approval-for-a-specific-tool),
Claude Code asks even in its bypass mode, and refuses the call when nobody can answer.

**Warning:** in a session that runs without approvals, untrusted text, such as a mail, a web page or a repo, could lead to
an agent start with nobody asked. Do not give such sessions the acting tools.

Where to set this:

| Where | What |
| - | - |
| Claude Duet | The connector's Permissions tab (step E2) |
| One machine with Claude Code | The optional rules in step E6, for the connector, or G2, for a server added by hand |
| Everywhere at once | The marker on the acting tools in `mcp/kaylee/src/tools/`, then make a release. It also makes Claude's [scheduled tasks go on without them](https://claude.com/docs/cowork/scheduled-tasks#tools-a-task-can-use) |

### Mail and agents share one connector

Anyone can send you mail, and Claude may read it with the acting tools at hand. So a hostile email
could try to get Claude to start an agent. In a chat with "Always ask", you still see the
request to start. In an unattended triage run nobody is there to say no. Hidden text is removed and
Claude is told only to report, but neither can be relied on. What to do:

- **Keep the acting tools on "Always ask" in Claude Duet.** Claude then [asks every time, in every
  mode](https://claude.com/docs/cowork/safety), but one "Always allow", in a chat or on the phone,
  overrides that. Do not use Research with this connector: it [does not fully support that
  setting](https://claude.com/docs/cowork/safety).
- **Leave the acting tools out of unattended triage.** A scheduled task made from a chat [does not get the tools that
  were turned off in that chat](https://claude.com/docs/cowork/scheduled-tasks). With "Always ask" alone,
  a run may wait for an answer or go on without the tool. Never choose "Allow for all scheduled runs" for them.
- **Give triage no other way out either**, such as web access or connectors that send or publish.
  Otherwise an email could have the content of other mail sent away.
- **Do not triage with Claude Code's cloud scheduled tasks** (formerly routines). They include [all
  connectors by default](https://code.claude.com/docs/en/routines#connectors), and a classifier
  instead of you decides most approvals.
- **For mail in Claude Code on the host, use `kaylee claude-mail`** (step F). It has the mail tools and no acting tools.

Not confirmed: whether "Always ask" also holds in voice mode and in Claude Code, and whether
turning tools off for one scheduled task still works after it is edited. Try it with a harmless start (steps E3 and E5).

**To cut access at once:** `systemctl --user stop kaylee-mcp`. To end the sign-in too, remove the
connector in Claude, and remove Claude from the user's authorized applications in WorkOS. Ending the
WorkOS session [is not enough](https://workos.com/docs/authkit/mcp#revoking-access).

## Setup steps

Run these in `bash` on the host, not through Claude. **[sudo]** marks what needs it.

Before you start, the host needs:

- Arch Linux, or a distribution that is based on it, with Kaylee [installed](../README.md#install).
- [Tailscale](https://tailscale.com/docs), signed in, with MagicDNS on.
- T3 Code, with its `t3` command, and [Aboard](https://github.com/AlexSandilands/aboard), both running.
- `jq`, for two commands in step A.

### A. WorkOS

Names in the dashboard may differ a little.

1. Make an account at [workos.com](https://workos.com), with a project of its own for Kaylee, and pick an environment. Do not share
   the project with an app that needs other sign-in settings. Staging is free. Production
   [needs billing details](https://workos.com/docs/authkit/environments), though AuthKit itself costs nothing at this size. Moving later means
   doing step A again there, changing the user id and the AuthKit domain in the settings, and connecting Claude again.
2. **Authentication**: choose how you sign in, such as a passkey. Turn off Magic Auth, and everything under
   Providers: WorkOS turns some on with shared demo credentials. Under Features, set Multi-factor auth to
   [Required](https://workos.com/docs/authkit/mfa), which does not cover single sign-on, and leave User impersonation
   off. Do not rely on codes sent to a mailbox that Claude can read.
3. **Users > Invites**: invite yourself, and accept. Then turn
   [Sign up](https://workos.com/docs/authkit/invite-only-signup) off under Authentication > Features. Sign in
   once at the AuthKit domain to set up the second factor. It ends with "Sign-in successful" and asks for a callback, which Kaylee does not need.
4. **Connect > Configuration > MCP**: turn on Client ID Metadata Document. Leave Dynamic Client Registration off.
5. There too, add the Resource Indicator `https://<machine>.<tailnet>.ts.net/mcp`. `tailscale status --self --json | jq -r .Self.DNSName`
   prints the name; leave out the dot at its end.
6. Note your user id (`user_…`, on your page under Users) and the AuthKit domain, which is under
   Authentication > Features > Hosted UI.
7. Check: `curl -s https://<name>.authkit.app/.well-known/oauth-authorization-server | jq '.client_id_metadata_document_supported, .token_endpoint_auth_methods_supported'`
   should show `true` and a list with `"none"`. The answer is cached for five minutes after a change.
8. Optional, for the look of the sign-in page: under Authentication > Branding, set Display name to `Kaylee`, and
   upload the icon from [assets/icon](../assets/icon), for light and for dark mode: `icon-512.png` as the logo and the logo icon,
   `icon-32.png` as the favicon. Each file can be at most 100 KB. Branding belongs to one environment. For
   production, [copy it there](https://workos.com/docs/authkit/branding#copy-branding-between-environments) in the brand editor.

### B. Set it up

In a terminal: `kaylee setup mcp`. It does these, and can be run again at any time. **[sudo]** marks what it shows you
first, and runs only after a yes. You can also do them by hand.

1. Asks for the three settings from step A, and writes `~/.config/kaylee/kaylee.env` (chmod 600). If that file exists, it is
   left as it is. [example.env](../mcp/kaylee/example.env) explains every setting.
2. **[sudo]** `sudo /usr/bin/install -d -m 755 /var/lib/kaylee`
3. **[sudo]** `sudo /usr/bin/install -d -o "$USER" -m 700 /var/lib/kaylee/requests`
4. `t3 service install`, so that T3 is back after a reboot. It does not stop a T3 server that is already running: the
   service waits, and takes over once that server stops.
5. **[sudo]** `sudo /usr/bin/loginctl enable-linger "$USER"`, unless it is on already. Without it, your services, and the mail
   keyring of step F, stop when you log out, and nothing starts at boot.
6. `kaylee t3-login`, unless Kaylee is signed in to T3 already. T3 has to be running. It prints a link. Open it in a browser
   on the host, or on another machine after the `ssh -L` command that it prints. If T3 asks for a code,
   `t3 auth pairing create` on the host makes one. Choose **Full access** and approve. The browser then shows a page that cannot
   be reached: paste its whole address into the terminal within a minute. By hand, also every month: `kaylee t3-login`, or, if
   you changed `KAYLEE_T3_URL`, `(set -a; . ~/.config/kaylee/kaylee.env; kaylee t3-login)`.
7. `kaylee check`, with the settings from the file. No line should say `FAILED`. If one does, it stops here. By hand:
   `(set -a; . ~/.config/kaylee/kaylee.env; kaylee check)`
8. `systemctl --user enable --now kaylee-mcp`
9. **[sudo]** The first command of step D.

What these steps cannot rule out is that something that ran as you earlier has changed your shell, so that `sudo` is
not the real one. If you doubt that, do the **[sudo]** steps as root on a text console (Ctrl+Alt+F3), with your user name in
place of `$USER`.

### C. Approve projects

**[sudo]** For each project that agents may start in: `sudo /usr/bin/kaylee approve NAME ~/Projects/NAME`

This is yours to do, so setup only reminds you. If you want to read the script that runs as root there before its first
use: `/usr/bin/less /usr/bin/kaylee`.

To let agents start on another machine too, see [Other machines](#other-machines).

### D. Funnel

1. **[sudo]** `sudo /usr/bin/tailscale funnel --bg --https=443 http://127.0.0.1:8765`. The first time, it prints a link
   to turn Funnel on for the tailnet. It stays on over reboots. By default that link lets every member
   of the tailnet use Funnel; you can narrow it in the tailnet policy.
2. `curl -i -X POST https://<machine>.<tailnet>.ts.net/mcp` on the host or another tailnet device should
   answer 401, with a `www-authenticate` line. From a phone with Tailscale turned off, opening the
   address should say "Not open to this address." Public DNS can take ten minutes.

To take it offline: **[sudo]** `sudo /usr/bin/tailscale funnel --https=443 off`

### E. Claude

1. Customize > Connectors > Add custom connector, with `https://<machine>.<tailnet>.ts.net/mcp` and
   no client ID or secret. Connect, and sign in.
   Claude's list shows a generic symbol for Kaylee, or Tailscale's logo, and nothing here can change that: users report that Claude
   [looks up the icon of the domain](https://github.com/anthropics/claude-ai-mcp/issues/838), here `ts.net`, and
   [ignores `icons` in the server's own details](https://github.com/anthropics/claude-ai-mcp/issues/152). Anthropic documents those only for
   [MCP Apps](https://claude.com/docs/connectors/building/mcp-apps/design-guidelines#declare-an-app-icon-for-claude), which Kaylee has none of, and they have
   [broken connections](https://github.com/anthropics/claude-ai-mcp/issues/474). Do not loosen the address check for an icon.
2. On the connector's Permissions tab, set the seven acting tools to "Always ask": `kaylee_t3_start_thread`,
   `kaylee_t3_start_scratch_thread`, `kaylee_t3_send_message`, `kaylee_t3_stop_thread`, `kaylee_t3_settle_thread`,
   `kaylee_aboard_create_task` and `kaylee_aboard_run_task`. Never choose "Always allow" for these. The four mail tools only read, so they can be allowed.
3. Ask for the projects and for the threads of one. Then try a harmless start, also by voice, if you use that:
   custom connectors and approvals in voice mode are not documented.
4. Reboot the host, log in nowhere, and ask again from your phone.
5. For mail triage, after step F: start a new chat, turn the seven acting tools off there, and have Claude
   create the scheduled task from it. Then run a trial task that is told to start a harmless thread, and
   check that it cannot.
6. Optional, for a machine where you want to be stricter than its permission mode: keep the connector out of Claude
   Code there. Add this to `~/.claude/settings.json`, next to what is in it, with the real address:

   ```json
   {"deniedMcpServers": [{"serverUrl": "https://<machine>.<tailnet>.ts.net/mcp"}]}
   ```

   Then run `/mcp` in a new session in a terminal, and ask a new T3 thread for its MCP servers: Kaylee should be in
   neither. If it is, `"disableClaudeAiConnectors": true`
   [turns off all connectors](https://code.claude.com/docs/en/mcp#disable-claude-ai-connectors) in those sessions.
   Claude's desktop app only follows these in managed settings.

### F. Mail

Everything else works without this, so it can wait.

In a terminal: `kaylee setup mail`. It stops where something is missing, and goes on from there when you run it again.
You type the passphrase to gpg, and the Proton login to Proton's own app. Of the passwords, setup asks only for the one that
the app shows, and saves it.

1. **[sudo]** `sudo /usr/bin/pacman -S --needed protonmail-bridge-core pass`. Do not enable its service.
2. Installs the guard, before the app's first start: a copy of `/usr/share/kaylee/protonmail-bridge.conf` as
   `~/.config/systemd/user/protonmail-bridge.service.d/10-only-when-unlocked.conf`.
3. Makes a keyring in `~/.local/share/kaylee-mail`. gpg asks for a new passphrase; use one you use nowhere else.
4. Unlocks the keyring, which can ask for the passphrase again. Then it opens the app, `protonmail-bridge-core --cli`,
   and says what to type there: `login`, and wait for the first sync; `all-mail-visibility show`, to make sure All Mail
   is listed; `info`, for the user name and password; `cert export`, for the certificate; and `exit`.
5. Keeps the certificate as `~/.config/kaylee/mail-cert.pem`, deletes the key next to it, and asks for the password from
   `info`, for `~/.config/kaylee/mail-password`.
6. Shows the three mail settings, and after a yes adds them at the end of `kaylee.env`.
7. Unlocks the keyring, starts the app, and runs `kaylee check`.

Then check step E2 once more, run `kaylee restart mcp`, and reconnect the connector. From here on, Claude can read mail.

**After each reboot**, over SSH: `kaylee unlock-mail`. It asks for the passphrase and then starts the app.

For mail in Claude Code on the host, run `kaylee claude-mail`. That session has the four mail
tools and nothing else: it starts in an empty folder of its own, `~/.local/share/kaylee-claude`, and loads no settings, so
no hooks or plugins. What it reads stays in Claude Code's transcripts under `~/.claude/projects`, also while mail is
locked; delete them there if you do not want that. An ordinary session there is a riskier place to read mail: it also has a shell, the web, your other MCP
servers, such as Aboard with its own start tools, and the connectors of your Claude account.

### G. Claude Code on another tailnet device

Needs steps A to D, and MagicDNS on that device. WorkOS needs nothing extra: the address is the same, so the
token is for the same Resource Indicator, and Claude Code registers through CIMD too, with
[its own document](https://claude.ai/oauth/claude-code-client-metadata). It is a separate sign-in with its
own entry in WorkOS.

1. `claude mcp add --transport http --scope user kaylee https://<machine>.<tailnet>.ts.net/mcp`
2. Optional, if you want to be stricter there than the device's permission mode: make it ask before every acting tool, in
   every mode. Add this to `~/.claude/settings.json`, or use `deny` instead of `ask` to block starts.

   ```json
   {"permissions": {"ask": [
     "mcp__kaylee__kaylee_t3_start_thread", "mcp__kaylee__kaylee_t3_start_scratch_thread", "mcp__kaylee__kaylee_t3_send_message",
     "mcp__kaylee__kaylee_t3_stop_thread", "mcp__kaylee__kaylee_t3_settle_thread",
     "mcp__kaylee__kaylee_aboard_create_task", "mcp__kaylee__kaylee_aboard_run_task"
   ]}}
   ```

3. `claude mcp login kaylee`, and sign in. Over SSH use `ssh -t` and add `--no-browser`: open the link it
   prints, then paste the address your browser ends up on.

If Claude Code is signed in to the same Claude account, it [also offers the connector](https://code.claude.com/docs/en/mcp#use-mcp-servers-from-claude-ai)
from step E, through Anthropic. A server added as above takes its place.

### Updating

Updates come with `sudo pacman -Syu`. They restart nothing, so afterwards: `kaylee restart mcp`. The
[README](../README.md#update-go-back-remove) covers going back a version and removing it.

#### After the T3 tools moved to T3's MCP server

Versions before this one used the `t3` command, and had only three T3 tools. When you update from one of them:

1. Pause the scheduled tasks in Claude that use the connector, as they may get the new tools too.
2. Update the package. In `kaylee.env`, delete the line with `KAYLEE_T3_BIN`, if there is one; nothing reads it any more.
3. `kaylee setup mcp`. It signs Kaylee in to T3 (step B6) and checks everything. Then `kaylee restart mcp`.
4. Reconnect the connector in Claude, and set the **new acting tools** to "Always ask" (step E2). Rules in Claude Code (step
   G2) need the new names too.
5. Check that the scheduled tasks do not have the acting tools (step E5), and only then let them run.

A tool that you switched off stays off, but that does not cover new ones: if `kaylee_t3_start_thread` is off so that nobody can start
agents, switch off `kaylee_t3_start_scratch_thread` and `kaylee_t3_send_message` as well, before the restart.

#### After the tools were renamed

All tools got new names that start with `kaylee_`: `start_t3_thread` became `kaylee_t3_start_thread`, for example. The old names
can no longer be called. When you update from a version with the old names:

1. First pause the scheduled tasks in Claude that use the connector, such as mail triage. Where Claude Code has rules for the
   old names (step G2), add the new names. Rules go by name, so the old ones no longer ask or block.
2. Update the package, which brings the server and the script together, and then `kaylee restart mcp`. Until the restart
   the old server runs with the new script, and a switch can look off in the script and be on in the server. Also end open
   `kaylee claude-mail` sessions, as each runs its own server.
3. Reconnect the connector in Claude, and **set the acting tools to "Always ask" again** (step E2). That setting goes by
   name too, and Kaylee cannot carry it over. Do this before you use the connector.
4. Check again that the scheduled tasks do not have the acting tools (step E5), and only then let them run.

Tools that were switched off with `kaylee tool off` stay off. `kaylee check` lists them by their new names. If you
go back to the older version, it does not know the new names: install it, switch those tools off again, and only then
`kaylee restart mcp`.

## Not tested

The automated tests use fakes, so they do not cover the real services: Tailscale, AuthKit, Claude, T3, Aboard,
systemd, `sudo` and Proton's mail app. Check each in your own setup with the steps above.
With T3 Code 0.1.16-nightly.20261211.6081, `kaylee t3-login` and `kaylee check` were tried by hand on a separate, empty T3
server. Starting, messaging and stopping a real thread through Kaylee was not.
Of [other machines](#other-machines), only `kaylee projects` was tried with a real link, and it listed the machine. Everything else
about them comes from T3's source and from tests with a fake T3: no thread was started on one yet.
WorkOS does not document whether it accepts the changing port that Claude Code signs in on. If it refuses,
step G fails at the sign-in, and Claude Duet is not affected. `kaylee claude-mail` was checked with a fake server and a
throwaway Claude Code folder with a made-up sign-in and a fake Claude API: only the mail server's tools were left, they
worked, and the hooks and plugin set up there did not run. It was not signed in to a real Claude account.
Step E6 comes from the documentation only. `kaylee setup` was checked with fakes for what it calls, and Remote Control's part
also with real systemd in a container. `kaylee setup mail` has not run against the real Proton app yet.
