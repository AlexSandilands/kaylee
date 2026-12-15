//! The one way to a single thread: `T3::open` finds it only if Kaylee may see it, on the machine that its id
//! names. What it waits for, its latest reply and why it failed are read from there.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    MAX_PART, T3,
    areas::Area,
    array,
    client::{Site, Tool},
    text, works,
};
use crate::{Result, projects::is_name, refuse};

const MAX_REPLY: usize = 30_000;
const MAX_EARLIER: usize = 3;
const NO_THREAD: &str = "\
no such thread in the approved projects, or among the threads outside a project that were started through Kaylee";
const APPROVAL: &str = "\
It waits for an approval, and only the owner can give that, in the T3 app. kaylee_t3_stop_thread can stop it instead";
const CARD: &str = "\
It asks for a secret, or to link another machine, and only the owner can do that, in the T3 app. Never ask for a \
secret here";

static THREAD_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9:%_-]{0,399}\z").expect("valid pattern"));

#[derive(Default, Serialize)]
pub(super) struct Reply {
    /// What the agent said after the latest message, never before that.
    last_reply: Option<String>,
    last_reply_cut_off: bool,
    last_reply_note: Option<&'static str>,
}

/// A thread that Kaylee may see. Everything about one thread goes through here, and so to its own machine.
pub(super) struct Open<'a> {
    pub(super) site: Site<'a>,
    /// As T3 there knows it.
    pub(super) id: String,
    pub(super) area: Area,
    /// What T3 says about it, with its newest messages.
    pub(super) read: Value,
}

/// What a thread waits for.
pub(super) struct Waits {
    /// The request with its question.
    pub(super) question: Option<String>,
    /// Whether the agent cannot go on without the answer.
    pub(super) held_up: bool,
    /// Something that can only be done in the T3 app.
    pub(super) owner: Option<&'static str>,
}

impl T3 {
    /// Every tool for one thread comes through here first. It opens only what Kaylee may see. The refusal does not
    /// tell whether there is such a thread.
    pub(super) async fn open(&self, thread_id: &str) -> Result<Open<'_>> {
        // Ids of T3's own have no slash.
        let (machine, id) = match thread_id.split_once('/') {
            Some((machine, id)) => (Some(machine), id),
            None => (None, thread_id),
        };
        if !THREAD_ID.is_match(id) || !machine.is_none_or(is_name) {
            return refuse("that is not a thread id; use one from kaylee_t3_start_thread or kaylee_t3_list_threads");
        }
        let site = self.site(machine)?;
        let areas = self.areas(&site).await?;
        let read = json!({ "threadId": id, "view": "messages", "limit": 20, "maxCharsPerItem": MAX_PART });
        let Some(read) = site.find(read).await? else { return refuse(NO_THREAD) };
        let thread = &read["thread"];
        // T3 also takes the id of a task for the thread that works on it. Kaylee does not.
        let same = thread["threadId"] == id;
        match areas.into_iter().find(|area| thread["projectId"] == *area.id) {
            Some(area) if same && area.shows(thread) => Ok(Open { site, id: id.into(), area, read }),
            _ => refuse(NO_THREAD),
        }
    }
}

impl Open<'_> {
    pub(super) fn full_id(&self) -> String {
        self.site.thread_id(&self.id)
    }

    pub(super) async fn waits(&self) -> Result<Waits> {
        let thread = &self.read["thread"];
        let pending = thread["pendingRequestCount"].as_u64().unwrap_or_default();
        if pending == 0 {
            let owner = if self.has_card().await? { Some(CARD) } else { None };
            return Ok(Waits { question: None, held_up: false, owner });
        }
        // All questions that can be answered, also those from before T3 restarted. The thread itself only names
        // the live ones, which hold up the agent and so come first.
        let list = self.site.read(Tool::PendingRequest, json!({ "action": "list", "threadId": self.id })).await?;
        let questions = array(&list["requestIds"])?;
        let live = thread["pendingQuestionRequestIds"].as_array().and_then(|live| live.first());
        Ok(Waits {
            question: live.or(questions.first()).and_then(Value::as_str).map(Into::into),
            held_up: live.is_some(),
            owner: (pending > questions.len() as u64).then_some(APPROVAL),
        })
    }

    /// Whether the agent has asked for something on a card in the app, which T3 does not count as a request. It
    /// waits for a secret, but may end its turn after it asked for a link. That card counts until the next message.
    async fn has_card(&self) -> Result<bool> {
        let read = json!({ "threadId": self.id, "view": "activity", "limit": 20, "maxCharsPerItem": 1 });
        let activity = self.site.read(Tool::Read, read).await?;
        let items = array(&activity["items"])?;
        let message = |item: &Value| item["type"] == "user_message" && item["createdBy"] != "system";
        let last = items.iter().rposition(message).unwrap_or_default();
        let asks =
            |kind: &str, items: &[Value]| items.iter().any(|item| item["type"] == kind && item["status"] == "waiting");
        Ok((!self.read["thread"]["activeRunId"].is_null() && asks("secret_request", items))
            || asks("link_request", &items[last..]))
    }

    pub(super) async fn question(&self, request: &str) -> Result<Value> {
        let read = json!({ "action": "read", "threadId": self.id, "requestId": request });
        self.site.read(Tool::PendingRequest, read).await
    }

    pub(super) async fn reply(&self, status: &str) -> Result<Reply> {
        let found = &self.read;
        let works = works(status);
        let none = |why| Ok(Reply { last_reply_note: Some(why), ..Reply::default() });
        // Messages from T3 itself, such as about a finished task, are not for the agent's reader.
        let from_anyone = |item: &&Value| {
            item["type"] == "assistant_message" || (item["type"] == "user_message" && item["createdBy"] != "system")
        };
        // Newest last in each page, and the newest page first. One long message can fill a page.
        let mut newest = array(&found["items"])?.iter().rfind(from_anyone).cloned();
        let mut before = found["earlierPosition"].clone();
        for _ in 0..MAX_EARLIER {
            if newest.is_some() || before.is_null() {
                break;
            }
            let earlier = json!({ "threadId": self.id, "beforePosition": before, "maxCharsPerItem": MAX_PART });
            let earlier = self.site.read(Tool::Read, earlier).await?;
            newest = array(&earlier["items"])?.iter().rfind(from_anyone).cloned();
            before = earlier["earlierPosition"].clone();
        }
        let Some(item) = newest.filter(|item| item["type"] == "assistant_message") else {
            return none("There is no reply to the latest message yet.");
        };
        // A message that still waits for its turn is not among the items, only as a run.
        let waits = |run: &Value| ["queued", "preparing", "starting"].iter().any(|status| run["status"] == *status);
        if array(&found["recentRuns"])?.iter().any(|run| waits(run) && run["runId"] != item["runId"]) {
            return none("The latest message waits in T3, and has no reply yet.");
        }
        let mut reply = text(&item["text"]);
        let mut more = item["nextTextOffset"].as_u64();
        if let (Some(offset), Some(id)) = (more, item["itemId"].as_str()) {
            let rest = json!({
                "threadId": self.id, "itemId": id, "textOffset": offset, "maxCharsPerItem": MAX_PART,
            });
            let rest = self.site.read(Tool::Read, rest).await?;
            let rest = array(&rest["items"])?.first().cloned().unwrap_or_default();
            reply.push_str(rest["text"].as_str().unwrap_or_default());
            more = rest["nextTextOffset"].as_u64();
        }
        Ok(Reply {
            last_reply_cut_off: more.is_some() || reply.chars().count() > MAX_REPLY,
            last_reply: Some(reply.chars().take(MAX_REPLY).collect()),
            last_reply_note: works.then_some("The agent is not done, so this is not its final reply."),
        })
    }

    /// Why the latest run ended, if it went wrong.
    pub(super) async fn error(&self, status: &str) -> Result<Option<String>> {
        if !["failed", "interrupted", "cancelled"].contains(&status) {
            return Ok(None);
        }
        let read = json!({ "threadId": self.id, "view": "activity", "limit": 20, "maxCharsPerItem": 2000 });
        let found = self.site.read(Tool::Read, read).await?;
        let run = &self.read["thread"]["latestRunId"];
        let error = array(&found["items"])?.iter().rev().find(|item| item["type"] == "error" && item["runId"] == *run);
        Ok(error.map(|item| text(&item["text"]).chars().take(2000).collect()))
    }
}
