# Setting up the MCP server

Run these in `bash` on the host, not through Claude. **[sudo]** marks what needs it.

Before you start, the host needs:

- Arch Linux, or a distribution that is based on it, with Kaylee [installed](install.md).
- [Tailscale](https://tailscale.com/docs), signed in, with MagicDNS on.
- T3 Code, with its `t3` command, running.
- `jq`, for two commands in step A.

## A. WorkOS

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

## B. Set it up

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

## C. Approve projects

**[sudo]** For each project that agents may start in: `sudo /usr/bin/kaylee approve NAME ~/Projects/NAME`

This is yours to do, so setup only reminds you. If you want to read the script that runs as root there before its first
use: `/usr/bin/less /usr/bin/kaylee`.

To let agents start on another machine too, see [Other machines](other-machines.md).

## D. Funnel

1. **[sudo]** `sudo /usr/bin/tailscale funnel --bg --https=443 http://127.0.0.1:8765`. The first time, it prints a link
   to turn Funnel on for the tailnet. It stays on over reboots. By default that link lets every member
   of the tailnet use Funnel; you can narrow it in the tailnet policy.
2. `curl -i -X POST https://<machine>.<tailnet>.ts.net/mcp` on the host or another tailnet device should
   answer 401, with a `www-authenticate` line. From a phone with Tailscale turned off, opening the
   address should say "Not open to this address." Public DNS can take ten minutes.

To take it offline: **[sudo]** `sudo /usr/bin/tailscale funnel --https=443 off`

## E. Claude

1. Customize > Connectors > Add custom connector, with `https://<machine>.<tailnet>.ts.net/mcp` and
   no client ID or secret. Connect, and sign in.
   Claude's list shows a generic symbol for Kaylee, or Tailscale's logo, and nothing here can change that: users report that Claude
   [looks up the icon of the domain](https://github.com/anthropics/claude-ai-mcp/issues/838), here `ts.net`, and
   [ignores `icons` in the server's own details](https://github.com/anthropics/claude-ai-mcp/issues/152). Anthropic documents those only for
   [MCP Apps](https://claude.com/docs/connectors/building/mcp-apps/design-guidelines#declare-an-app-icon-for-claude), which Kaylee has none of, and they have
   [broken connections](https://github.com/anthropics/claude-ai-mcp/issues/474). Do not loosen the address check for an icon.
2. On the connector's Permissions tab, set the five acting tools to "Always ask": `kaylee_t3_start_thread`,
   `kaylee_t3_start_scratch_thread`, `kaylee_t3_send_message`, `kaylee_t3_stop_thread` and
   `kaylee_t3_settle_thread`. Never choose "Always allow" for these. Of the mail tools,
   set the eight that [change mail](mail.md#changing-mail) to "Always ask" too. The four that read can be allowed.
3. Ask for the projects and for the threads of one. Then try a harmless start, also by voice, if you use that:
   custom connectors and approvals in voice mode are not documented.
4. Reboot the host, log in nowhere, and ask again from your phone.
5. For mail triage, after step F: start a new chat, turn the five acting tools and the eight mail change tools off
   there, and have Claude create the scheduled task from it. Then run a trial task that is told to start a harmless thread, and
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

## F. Mail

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
7. Unlocks the keyring, starts the app, waits up to 30 seconds for it to answer, and runs `kaylee check`.

Then check step E2 once more, run `kaylee restart mcp`, and reconnect the connector. From here on, Claude can read mail, and change it [within limits](mail.md#changing-mail).

**After each reboot**, over SSH: `kaylee unlock-mail`. It asks for the passphrase, starts the app and waits up to
30 seconds for it to answer. If it does not, `journalctl --user -u protonmail-bridge` says why.

For mail in Claude Code on the host, run `kaylee claude-mail`. That session has the four mail
tools that read and nothing else: it starts in an empty folder of its own, `~/.local/share/kaylee-claude`, and loads no settings, so
no hooks or plugins. What it reads stays in Claude Code's transcripts under `~/.claude/projects`, also while mail is
locked; delete them there if you do not want that. An ordinary session there is a riskier place to read mail: it also has a shell, the web, your other MCP
servers, such as Aboard with its own start tools, and the connectors of your Claude account.

## G. Claude Code on another tailnet device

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
     "mcp__kaylee__kaylee_t3_stop_thread", "mcp__kaylee__kaylee_t3_settle_thread"
   ]}}
   ```

3. `claude mcp login kaylee`, and sign in. Over SSH use `ssh -t` and add `--no-browser`: open the link it
   prints, then paste the address your browser ends up on.

If Claude Code is signed in to the same Claude account, it [also offers the connector](https://code.claude.com/docs/en/mcp#use-mcp-servers-from-claude-ai)
from step E, through Anthropic. A server added as above takes its place.

## H. Backups

Optional: for when another machine backs up to this one with restic every night, and you want to hear when that stops.

1. Pause the scheduled tasks in Claude that use the connector, as they may get the new tool, `kaylee_backup_status`, too.
2. Add a line to `~/.config/kaylee/kaylee.env`, with the full path of the repository, the folder that has `snapshots` in
   it: `KAYLEE_BACKUP_FOLDER=/home/<you>/backups/<name>`. Your user must be able to read that folder.
3. `(set -a; . ~/.config/kaylee/kaylee.env; kaylee check)`. The `backup` line should say when the newest backup arrived.
4. `kaylee restart mcp`, and reconnect the connector in Claude.
5. Check which tools the scheduled tasks have (step E5), and only then let them run.
6. Have Claude create a scheduled task that calls the tool once a day, after the backup should have arrived, and that
   writes to you only if `late` is true or the backup could not be checked. Create it from a chat where every other tool of
   the connector is turned off, as in step E5.

The newest backup counts as late [after 36 hours](tools.md#backups). So if one night is missed, a check early the next
morning does not notice yet, and one in the evening does.

## Updating

[Installing](install.md#update-go-back-remove) covers updating, going back a version and removing. An update from one of
the versions below needs more.

### After the T3 tools moved to T3's MCP server

Versions before this one used the `t3` command, and had only three T3 tools. When you update from one of them:

1. Pause the scheduled tasks in Claude that use the connector, as they may get the new tools too.
2. Update the package. In `kaylee.env`, delete the line with `KAYLEE_T3_BIN`, if there is one; nothing reads it any more.
3. `kaylee setup mcp`. It signs Kaylee in to T3 (step B6) and checks everything. Then `kaylee restart mcp`.
4. Reconnect the connector in Claude, and set the **new acting tools** to "Always ask" (step E2). Rules in Claude Code (step
   G2) need the new names too.
5. Check that the scheduled tasks do not have the acting tools (step E5), and only then let them run.

A tool that you switched off stays off, but that does not cover new ones: if `kaylee_t3_start_thread` is off so that nobody can start
agents, switch off `kaylee_t3_start_scratch_thread` and `kaylee_t3_send_message` as well, before the restart.

### After the tools were renamed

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

### After the Aboard tools were removed

Kaylee no longer has the four `kaylee_aboard_*` tools. [Aboard](https://github.com/AlexSandilands/aboard) has an MCP
server of its own; connect Claude to that for tasks on the board. After the update, run `kaylee restart mcp` and
reconnect the connector in Claude.

**Kaylee's settings and limits do not cover Aboard's connector.** Set its tools that create, change or start tasks to
"Always ask" (as in step E2), and keep them out of scheduled mail triage (step E5), as they can set an agent to work too.

Nothing else has to change here. In `kaylee.env`, `KAYLEE_ABOARD_URL` and `KAYLEE_NEW_TASKS_PER_HOUR` are no longer read, and in
`/etc/kaylee/disabled-tools` the names of the old tools do no harm. You can delete them, and the rules for the old
tools in Claude Code (step G2).

### After the backup tool was added

Nothing changes until you set `KAYLEE_BACKUP_FOLDER`. To use the tool, update the package and then do [step H](#h-backups),
which pauses the scheduled tasks first.
