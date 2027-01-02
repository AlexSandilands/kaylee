# Security and risks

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
- **Keeping others out.** Turn sign-up off in WorkOS ([step A](setup.md#a-workos)). Either way, only one user id gets in.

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

## Risks

**A started agent has a shell, as your user.** Whoever controls the prompt can in effect do anything that you
can, and read what you can read. The project list limits where an agent starts, not what it can reach. The same goes for every
other machine that you approve.
Nothing in Kaylee can prevent that, so treat being able to start an agent as full access to your account.

| Risk | What limits it | What remains |
| - | - | - |
| Instructions hidden in mail, a thread or a task make Claude start or message an agent, or leak something | Acting tools are marked destructive. Claude is told not to act on such text | No guarantee. The real barrier is approving each start by hand, which a session without approvals does not have, see below |
| Signed-in callers can read your bank data, once [Kaylee Finance's tools](finance.md#kaylees-finance-tools) are set up | The tools only read: nothing in Kaylee can move money. The read service answers only your user, and the server has neither the database, the Redbark key nor IBKR's token | Whoever can use the connector sees balances and transactions. Leave `KAYLEE_FINANCE_SOCKET` out to keep them off the connector |
| Signed-in callers can see when your backups arrive, once the [backup tool](tools.md#backups) is set up | It takes no parameters, so nobody can point it at another folder. It reads only the times of files, never what is in them, and gives neither the path nor a name | Whoever can use the connector sees when the last backup arrived. Leave `KAYLEE_BACKUP_FOLDER` out to keep that off the connector |
| The [finance dashboard](finance.md#the-dashboard) is opened by someone else | It listens on loopback only, behind `tailscale serve`, never Funnel. It answers one Tailscale login, sent to this host's tailnet name from a tailnet address, and only GET. Strict headers; it loads nothing from elsewhere | A program on the host, as any user, can send Tailscale's headers itself. Anything running as you can already ask the read service; another account on the host, which the read service refuses, can read the dashboard this way. Anyone with your Tailscale login on a device in your tailnet sees it |
| A transaction's description or merchant name carries instructions | Claude is told to treat them as data, and never to pass bank data on unless you ask. Hidden and control characters are removed | No guarantee, as with mail: see below |
| Mail contains sign-in codes and password reset links | No tool sends, deletes or forwards mail | Whoever can use the connector can read them |
| A hostile email gets Claude to archive, move or mark read other mail, such as a security alert or a sign-in warning, so that you miss it | The mail change tools are marked destructive, can only move between INBOX, Archive and your folders, and never delete. Claude is told to change mail only when you ask. `KAYLEE_MAIL_CHANGES_PER_HOUR` | No guarantee. Keep them on "Always ask", see below. What was hidden is still in Archive, a folder, or All Mail |
| Your Claude account or WorkOS sign-in is taken over | Turn on two-factor for both | Full use of the tools |
| You approve a sign-in that someone else started | Claude's sign-in page names the application | Only approve right after clicking Connect in Claude |
| A stolen token | It lasts five minutes | Renewal has [no end date](https://workos.com/docs/authkit/mcp#token-and-authorization-lifetimes), until revoked |
| An agent without a worktree damages your uncommitted work, or the host | It is told to look first, to leave alone what is not its own, and, unless the start had `worktree=false`, to move into a worktree of its own before it changes a file. T3's Auto mode asks about risky steps | Auto decides by itself what is risky, and the move is only an instruction: a project thread starts in your folder unless the start has `worktree=true` or `continue_in`. Switch off `kaylee_t3_start_scratch_thread` if you do not need it |
| Someone reads the file with Kaylee's T3 sign-in | Only your user can read it, T3 listens on the host only, and it ends after 30 days | Full use of T3. Any program of yours could read it, but it could also use T3's own files |
| Something that runs as you signs Kaylee in to T3 with `kaylee t3-login`, which asks nothing | No tool can reach that command. It never prints the code or the token | It gives a program of yours nothing new: the `t3` command already makes codes with full access for your user |
| An approved [other machine](other-machines.md) gives whoever controls the connector a shell there too | Only you can link and approve one, with sudo on the host. The link's access in T3 limits the mode, and below Full access also which threads can be changed | Every project T3 has there, also later ones, and all that its user can reach. Whoever can add a project to T3 there adds it for Kaylee too |
| Work reaches main unseen | No tool merges or turns on auto-merge; threads are told not to push or merge unless the request asks for it | Telling is not a lock. Branch protection is |
| An agent plants code that root then runs | Root only runs a short script from the signed package, never the compiled server. It is not built on your machine | Whoever has your GitHub login can publish a release ([more](releases.md#what-you-trust)). Your own shell can have been changed, see [step B](setup.md#b-set-it-up) |

### Who is asked before an agent starts

- **The server does not decide this.** It does not mark the five [acting tools](tools.md) with
  `anthropic/requiresUserInteraction`, and only labels them as possibly destructive, which is a hint. Approval is left to the settings for each tool in
  each client, so that it is easy to change later.
- **In Claude Duet**, set the five acting tools to "Always ask" in the connector's settings. A message counts as much as a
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
| Claude Duet | The connector's Permissions tab ([step E2](setup.md#e-claude)) |
| One machine with Claude Code | The optional rules in [step E6](setup.md#e-claude), for the connector, or [G2](setup.md#g-claude-code-on-another-tailnet-device), for a server added by hand |
| Everywhere at once | The marker on the acting tools in `mcp/kaylee/src/tools/`, then make a release. It also makes Claude's [scheduled tasks go on without them](https://claude.com/docs/cowork/scheduled-tasks#tools-a-task-can-use) |

### Mail and agents share one connector

The same goes for bank data: whoever pays you, or sells you something, chooses words that end up in a transaction's
description. Anyone can send you mail, and Claude may read it with the acting tools and the mail change tools at hand. So a hostile
email could try to get Claude to start an agent, or to archive, move or mark read other mail, such as a security alert,
so that you never see it. In a chat with "Always ask", you still see the
request to start. In an unattended triage run nobody is there to say no. Hidden text is removed and
Claude is told only to report, but neither can be relied on. What to do:

- **Keep the acting tools and the eight [mail change tools](mail.md#changing-mail) on "Always ask" in Claude Duet.** Claude then [asks every time, in every
  mode](https://claude.com/docs/cowork/safety), but one "Always allow", in a chat or on the phone,
  overrides that. Do not use Research with this connector: it [does not fully support that
  setting](https://claude.com/docs/cowork/safety).
- **Leave the acting tools and the mail change tools out of unattended triage.** A scheduled task made from a chat [does not get the tools that
  were turned off in that chat](https://claude.com/docs/cowork/scheduled-tasks). With "Always ask" alone,
  a run may wait for an answer or go on without the tool. Never choose "Allow for all scheduled runs" for them.
- **Give triage no other way out either**, such as web access or connectors that send or publish.
  Otherwise an email could have the content of other mail sent away.
- **Do not triage with Claude Code's cloud scheduled tasks** (formerly routines). They include [all
  connectors by default](https://code.claude.com/docs/en/routines#connectors), and a classifier
  instead of you decides most approvals.
- **For mail in Claude Code on the host, use `kaylee claude-mail`** ([step F](setup.md#f-mail)). It has the four mail
  tools that read, and no acting tools or tools that change mail.

Not confirmed: whether "Always ask" also holds in voice mode and in Claude Code, and whether
turning tools off for one scheduled task still works after it is edited. Try it with a harmless start ([steps E3 and E5](setup.md#e-claude)).

**To cut access at once:** `systemctl --user stop kaylee-mcp`. To end the sign-in too, remove the
connector in Claude, and remove Claude from the user's authorized applications in WorkOS. Ending the
WorkOS session [is not enough](https://workos.com/docs/authkit/mcp#revoking-access).
