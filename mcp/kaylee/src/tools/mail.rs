//! The mail tools. `mail_tools` only read, and are all that the mail-only server offers. `mail_change_tools`
//! mark, star, label and move messages, and are only offered beside the work tools, since only their server
//! has the hourly limit on mail changes.

use rmcp::{
    handler::server::wrapper::Parameters,
    schemars::{self, JsonSchema},
    tool, tool_router,
};
use serde::Deserialize;

use super::{Answer, Kaylee, answer, answer_counted};
use crate::mail::{Change, Changed, Search};

#[derive(Deserialize, JsonSchema)]
pub struct MailPage {
    /// Exact name from kaylee_mail_list_mailboxes; INBOX if left out
    mailbox: Option<String>,
    #[serde(default)]
    unread_only: bool,
    /// Only mail from this day on, YYYY-MM-DD
    since: Option<String>,
    /// Only mail before this day, YYYY-MM-DD
    before: Option<String>,
    /// How many, 1 to 50; 20 if left out
    limit: Option<usize>,
    /// Skip this many, for the next page
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize, JsonSchema)]
pub struct MailId {
    /// An id from kaylee_mail_list or kaylee_mail_search
    message_id: String,
    /// next_offset of the previous part
    #[serde(default)]
    offset: usize,
    /// How much of the body, 1 to 50000; 20000 if left out
    max_chars: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
pub struct MailIds {
    /// 1 to 50 ids from kaylee_mail_list or kaylee_mail_search, all from the same mailbox
    message_ids: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MailLabel {
    /// 1 to 50 ids from kaylee_mail_list or kaylee_mail_search, all from the same mailbox: INBOX, Archive, a
    /// folder or a label
    message_ids: Vec<String>,
    /// One of the owner's labels, exactly as kaylee_mail_list_mailboxes names it: Labels/…
    label: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct MailMove {
    /// 1 to 50 ids from kaylee_mail_list or kaylee_mail_search, all from the same mailbox: INBOX, Archive or a
    /// folder
    message_ids: Vec<String>,
    /// INBOX, Archive, or one of the owner's folders exactly as kaylee_mail_list_mailboxes names it: Folders/…
    mailbox: String,
}

// None of these writes.
#[tool_router(router = mail_tools, vis = "pub(super)")]
impl Kaylee {
    /// List the mailbox names: system ones, and the owner's folders and labels.
    #[tool(annotations(read_only_hint = true, open_world_hint = true))]
    async fn kaylee_mail_list_mailboxes(&self) -> Answer {
        answer("kaylee_mail_list_mailboxes", async { self.mail()?.list_mailboxes().await }).await
    }

    /// List messages in a mailbox, newest first: sender, subject, date and id, without bodies.
    #[tool(annotations(read_only_hint = true, open_world_hint = true))]
    async fn kaylee_mail_list(&self, Parameters(page): Parameters<MailPage>) -> Answer {
        answer("kaylee_mail_list", async {
            let mailbox = page.mailbox.as_deref().unwrap_or("INBOX");
            let search = Search {
                since: page.since,
                before: page.before,
                unread_only: page.unread_only,
                limit: page.limit,
                ..Search::default()
            };
            self.mail()?.list(mailbox, search, page.offset).await
        })
        .await
    }

    /// Search mail, newest first. Every filter given must match; matching is plain case-insensitive
    /// substring, with no operators. Check `complete` and `coverage` before saying that something
    /// does not exist.
    #[tool(annotations(read_only_hint = true, open_world_hint = true))]
    async fn kaylee_mail_search(&self, Parameters(search): Parameters<Search>) -> Answer {
        answer("kaylee_mail_search", async { self.mail()?.search(search).await }).await
    }

    /// Read one message as plain text, with the names (not the contents) of attachments. Does not
    /// mark it as read. Long bodies come in parts: pass next_offset back as offset.
    #[tool(annotations(read_only_hint = true, open_world_hint = true))]
    async fn kaylee_mail_read(&self, Parameters(message): Parameters<MailId>) -> Answer {
        answer("kaylee_mail_read", async {
            let max_chars = message.max_chars.unwrap_or(20_000);
            self.mail()?.read(&message.message_id, message.offset, max_chars).await
        })
        .await
    }
}

// Each of these changes mail, so each is marked destructive, and each message changed counts against
// KAYLEE_MAIL_CHANGES_PER_HOUR. None sends, deletes, trashes or marks mail as spam.
#[tool_router(router = mail_change_tools, vis = "pub(super)")]
impl Kaylee {
    /// Mark messages as read. Only when the owner asked for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_mark_read(&self, Parameters(ids): Parameters<MailIds>) -> Answer {
        self.change_mail("kaylee_mail_mark_read", &ids.message_ids, Change::Read(true)).await
    }

    /// Mark messages as unread. Only when the owner asked for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_mark_unread(&self, Parameters(ids): Parameters<MailIds>) -> Answer {
        self.change_mail("kaylee_mail_mark_unread", &ids.message_ids, Change::Read(false)).await
    }

    /// Star messages. Only when the owner asked for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_star(&self, Parameters(ids): Parameters<MailIds>) -> Answer {
        self.change_mail("kaylee_mail_star", &ids.message_ids, Change::Star(true)).await
    }

    /// Take the star off messages. Only when the owner asked for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_unstar(&self, Parameters(ids): Parameters<MailIds>) -> Answer {
        self.change_mail("kaylee_mail_unstar", &ids.message_ids, Change::Star(false)).await
    }

    /// Add one of the owner's existing labels to messages; they stay where they are. Cannot make a label.
    /// Only when the owner asked for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_add_label(&self, Parameters(new): Parameters<MailLabel>) -> Answer {
        self.change_mail("kaylee_mail_add_label", &new.message_ids, Change::AddLabel(new.label)).await
    }

    /// Take a label off messages, which stay where they are. Use ids listed from that label: kaylee_mail_list
    /// with mailbox Labels/…. Only when the owner asked for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_remove_label(&self, Parameters(ids): Parameters<MailIds>) -> Answer {
        self.change_mail("kaylee_mail_remove_label", &ids.message_ids, Change::RemoveLabel).await
    }

    /// Move messages from INBOX, Archive or a folder to INBOX, Archive or another of the owner's existing
    /// folders. Never to Trash, Spam, Drafts, Sent or a label, and cannot make a folder. Moved messages get new
    /// ids. Only when the owner asked for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_move(&self, Parameters(new): Parameters<MailMove>) -> Answer {
        self.change_mail("kaylee_mail_move", &new.message_ids, Change::Move(new.mailbox)).await
    }

    /// Move messages from INBOX or a folder to Archive. Moved messages get new ids. Only when the owner asked
    /// for it in this conversation.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn kaylee_mail_archive(&self, Parameters(ids): Parameters<MailIds>) -> Answer {
        self.change_mail("kaylee_mail_archive", &ids.message_ids, Change::Archive).await
    }
}

impl Kaylee {
    async fn change_mail(&self, tool: &str, ids: &[String], change: Change) -> Answer {
        let work = async {
            let limit = &self.work()?.mail_changes;
            self.mail()?.change(ids, change, |count| limit.take_many(count)).await
        };
        answer_counted(tool, work, |changed: &Changed| changed.changed).await
    }
}
