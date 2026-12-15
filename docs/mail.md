# Mail

Uses [Proton Mail Bridge](https://proton.me/support/imap-smtp-and-pop3-setup), which needs a paid
plan, over its local IMAP server. Once it is set up, every signed-in caller has the mail tools. To turn
them off, [switch off each of the four](tools.md#switching-a-tool-off), which works at once. Or take the mail settings out and restart.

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

To set it up: [step F](setup.md#f-mail).
