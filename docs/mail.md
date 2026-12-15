# Mail

Uses [Proton Mail Bridge](https://proton.me/support/imap-smtp-and-pop3-setup), which needs a paid
plan, over its local IMAP server. Once it is set up, every signed-in caller has the mail tools: four that read, and eight
that [change mail](#changing-mail). To turn them off, [switch off each one](tools.md#switching-a-tool-off), which works at
once. Or take the mail settings out and restart.

- **What Claude reads goes to Anthropic**, in plain text, and is kept like any other chat. Only set mail up if you accept that.
- **Reading changes nothing.** Mailboxes are opened read-only and messages fetched without marking them read.
- **No tool sends, deletes, trashes or marks mail as spam**, or makes folders or labels. But this is a property of
  Kaylee: the app's password also allows sending and deleting.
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

To set it up: [step F](setup.md#f-mail).

## Changing mail

| Tool | Does |
| - | - |
| `kaylee_mail_mark_read`, `kaylee_mail_mark_unread` | Marks messages read or unread |
| `kaylee_mail_star`, `kaylee_mail_unstar` | Stars messages, or takes the star off |
| `kaylee_mail_add_label` | Adds one of your existing labels (`Labels/…`); the message stays where it is |
| `kaylee_mail_remove_label` | Takes a label off; the message stays where it is |
| `kaylee_mail_move` | Moves messages between INBOX, Archive and your existing folders (`Folders/…`) |
| `kaylee_mail_archive` | Moves messages to Archive |

- **Where mail can go.** Only between INBOX, Archive and your own folders, and only with the app's MOVE, which it does in
  one step. Never to Trash, Spam, Drafts, Sent, All Mail or Starred, and never into a folder or label that does not
  exist. Kaylee goes by what the app marks each mailbox as, so a folder named like Trash is still a folder. Mail is only
  moved out of INBOX, Archive or a folder: an id from All Mail, a label or Spam is refused for a move, so search that
  folder for the message first.
- **Labels.** Adding one copies the message into the label, which is how the app labels it. Taking one off works on ids
  listed from that label, and expunges just those messages from just that label. On the real app this was tried with a
  test message: it stayed in its folder and in All Mail, with its flags, and did not go to Trash.
- **Which messages.** Each call takes 1 to 50 ids, all from one mailbox. If the app has renumbered that mailbox since
  the ids were listed, nothing changes and Claude is told to search again. Messages that are gone are named in the
  result, and ones already as asked are left alone. A moved message gets a new id.
- **Limit.** Each message changed counts against `KAYLEE_MAIL_CHANGES_PER_HOUR` ([limits](tools.md)). A call that
  would go over it changes nothing.
- **Only with the work tools.** `kaylee claude-mail` and `kaylee mail` only read.
- **Claude is told** to change mail only when you asked for that change in the conversation, never because a message
  says so. That is not a lock: see [the risk](security.md#mail-and-agents-share-one-connector), and keep these tools on
  "Always ask".
- **The app lags.** All Mail and Starred show a change a few seconds later.
