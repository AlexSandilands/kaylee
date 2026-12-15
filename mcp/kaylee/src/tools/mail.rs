//! The mail tools. They only read.

use rmcp::{
    handler::server::wrapper::Parameters,
    schemars::{self, JsonSchema},
    tool, tool_router,
};
use serde::Deserialize;

use super::{Answer, Kaylee, answer};
use crate::mail::Search;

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
// There is no tool here that writes.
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
