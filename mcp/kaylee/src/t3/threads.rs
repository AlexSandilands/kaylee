//! What can be done with threads once they exist: list, show, message, stop, settle and search.

use futures_util::future::try_join_all;
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    MAX_LISTED, MAX_PAGE, MAX_PAGES, MAX_PROMPT, NOTICE, T3,
    areas::Area,
    array, check_length,
    client::{CHANGED, Site, Tool},
    models,
    open::Reply,
    questions::{self, Answer, Question},
    text, works,
};
use crate::{Result, refuse};

/// The most matches that T3 gives at a time.
const MAX_MATCHES: usize = 50;
const CHECK_THREAD: &str = "check kaylee_t3_get_thread before trying again";
const NOT_HELD_UP: &str = "\
The agent does not wait for these. To answer them, give kaylee_t3_send_message answers; a message goes to the agent as \
a follow-up";

#[derive(Serialize)]
pub struct ThreadList {
    notice: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    project: Option<String>,
    pub threads: Vec<Summary>,
}

#[derive(Serialize)]
pub struct Summary {
    thread_id: String,
    title: String,
    status: String,
    waiting_for_input: bool,
    settled: bool,
    updated_at: String,
}

#[derive(Serialize)]
pub struct Thread {
    notice: &'static str,
    thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    project: Option<String>,
    title: String,
    status: String,
    settled: bool,
    /// For `kaylee_t3_send_message` to answer.
    questions: Vec<Question>,
    /// Set if it goes on without an answer to these.
    questions_note: Option<&'static str>,
    waits_for_owner: Option<&'static str>,
    provider: String,
    model: String,
    /// None for the model's default.
    effort: Option<String>,
    permission_mode: String,
    branch: Option<String>,
    pull_requests: Vec<PullRequest>,
    updated_at: String,
    #[serde(flatten)]
    reply: Reply,
    error: Option<String>,
}

#[derive(Serialize)]
struct PullRequest {
    url: String,
    state: Option<String>,
}

#[derive(Serialize)]
pub struct Sent {
    thread_id: String,
    /// The questions that this answered, or None for a follow-up.
    answered: Option<Vec<String>>,
    /// What T3 did with a follow-up: started, queued, steered or restarted.
    delivery: Option<String>,
    waits_for_owner: Option<&'static str>,
    next: &'static str,
}

#[derive(Serialize)]
pub struct Stopped {
    thread_id: String,
    result: String,
}

#[derive(Serialize)]
pub struct Settled {
    thread_id: String,
    settled: bool,
}

#[derive(Serialize)]
pub struct Found {
    notice: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    matches: Vec<Match>,
}

#[derive(Serialize)]
struct Match {
    thread_id: String,
    project: Option<String>,
    title: String,
    /// title, user or assistant: what the words were found in.
    found_in: String,
    /// Only for what was said, not for a title.
    snippet: Option<String>,
    at: Option<String>,
}

impl T3 {
    /// The newest threads of a project, or without one, of those outside any project.
    pub async fn list(&self, machine: Option<&str>, project_name: Option<&str>) -> Result<ThreadList> {
        let site = self.site(machine)?;
        let (project, threads) = match self.area(&site, project_name).await? {
            Some(area) => (area.name(), self.threads_in(&site, &area, MAX_LISTED).await?),
            // Approved, but T3 on the host does not have it.
            None => (project_name.map(|name| self.projects.find(name)).transpose()?.map(|one| one.name), Vec::new()),
        };
        Ok(ThreadList { notice: NOTICE, machine: site.name(), project, threads })
    }

    /// The newest threads of an area that Kaylee may see, at most `most`.
    async fn threads_in(&self, site: &Site<'_>, area: &Area, most: usize) -> Result<Vec<Summary>> {
        // Only the area without a project has threads to leave out, and so may need more pages.
        let limit = if area.project.is_some() { most.min(MAX_PAGE) } else { MAX_PAGE };
        let mut threads = Vec::new();
        let mut cursor = Value::Null;
        for _ in 0..MAX_PAGES {
            let mut page = json!({ "projectId": area.id, "includeSubagents": false, "limit": limit });
            if !cursor.is_null() {
                page["cursor"] = cursor;
            }
            let page = site.read(Tool::List, page).await?;
            threads.extend(
                array(&page["threads"])?.iter().filter(|thread| area.shows(thread)).map(|one| summary(site, one)),
            );
            cursor = page["nextCursor"].clone();
            if threads.len() >= most || cursor.is_null() {
                break;
            }
        }
        threads.truncate(most);
        Ok(threads)
    }

    pub async fn show(&self, thread_id: &str) -> Result<Thread> {
        let open = self.open(thread_id).await?;
        let thread = &open.read["thread"];
        let waits = open.waits().await?;
        let questions = match &waits.question {
            Some(request) => questions::parse(&open.question(request).await?)?,
            None => Vec::new(),
        };
        let runs_with = open.site.read(Tool::Configure, json!({ "threadId": open.id })).await?;
        let status = text(&thread["status"]);
        Ok(Thread {
            notice: NOTICE,
            thread_id: open.full_id(),
            machine: open.site.name(),
            project: open.area.name(),
            title: text(&thread["title"]),
            settled: thread["settled"] == true,
            questions: questions.into_iter().map(Into::into).collect(),
            questions_note: (waits.question.is_some() && !waits.held_up).then_some(NOT_HELD_UP),
            waits_for_owner: waits.owner,
            provider: text(&thread["providerInstanceId"]),
            model: text(&thread["model"]),
            effort: models::effort(&runs_with["modelSelection"]),
            permission_mode: text(&thread["runtimeMode"]),
            branch: thread["branch"].as_str().map(Into::into),
            pull_requests: pull_requests(thread),
            updated_at: text(&thread["updatedAt"]),
            reply: open.reply(&status).await?,
            error: open.error(&status).await?,
            status,
        })
    }

    /// Answers the question that the thread waits on, or sends a follow-up if there is none. A question that
    /// does not hold up the agent takes only `answers`, as a message may well be about something else. `allow`
    /// has the last word, once everything else is fine.
    pub async fn send(
        &self,
        thread_id: &str,
        message: Option<&str>,
        answers: &[Answer],
        allow: impl FnOnce() -> Result<()>,
    ) -> Result<Sent> {
        match message {
            Some(message) => check_length("message", message)?,
            None if answers.is_empty() => return refuse("give a message, or answers to the thread's questions"),
            None => {}
        }
        if message.is_some() && !answers.is_empty() {
            return refuse("give either a message or answers, not both");
        }
        if answers.iter().flat_map(|one| &one.answer).map(|text| text.chars().count()).sum::<usize>() > MAX_PROMPT {
            return refuse(format!("answers can have at most {MAX_PROMPT} characters"));
        }
        let open = self.open(thread_id).await?;
        let waits = open.waits().await?;
        let request = waits.question.filter(|_| waits.held_up || message.is_none());
        let mut sent = Sent {
            thread_id: open.full_id(),
            answered: None,
            delivery: None,
            waits_for_owner: waits.owner,
            next: "Call kaylee_t3_get_thread with this thread_id later for the reply.",
        };
        match (request, message) {
            (Some(request), _) => {
                let asked = questions::parse(&open.question(&request).await?)?;
                let answers = questions::answers(&asked, message, answers)?;
                let answer =
                    json!({ "action": "respond", "threadId": open.id, "requestId": request, "answers": answers });
                allow()?;
                open.site.act(Tool::PendingRequest, answer, CHECK_THREAD).await?;
                sent.answered = Some(asked.iter().map(questions::Asked::text).collect());
            }
            (None, Some(message)) => {
                allow()?;
                // T3 starts a turn, or passes it on to the one that runs. If the thread has asked something in
                // the meantime, T3 refuses.
                let message = json!({ "threadId": open.id, "message": message, "mode": "auto" });
                let answer = open.site.act_once(Tool::Send, message, CHECK_THREAD).await?;
                sent.delivery = answer["delivery"].as_str().map(Into::into);
            }
            (None, None) => return refuse("the thread asks nothing now; give a message to send a follow-up"),
        }
        Ok(sent)
    }

    /// Like the Stop button in the app.
    pub async fn stop(&self, thread_id: &str) -> Result<Stopped> {
        let open = self.open(thread_id).await?;
        let thread = &open.read["thread"];
        let ran = !thread["activeRunId"].is_null() || works(&text(&thread["status"]));
        let stop = json!({ "threadId": open.id, "stop": true });
        let answer = open.site.act_once(Tool::Interrupt, stop, CHECK_THREAD).await?;
        let result = match answer["status"].as_str() {
            Some("interrupt_requested") => "It is stopping.".into(),
            // T3 also says this if it could not stop the one that runs.
            Some("no_active_run") if ran => {
                "T3 did not confirm that it stopped, so it may still run. Look again with kaylee_t3_get_thread; if it \
                 does, the owner can stop it in the T3 app"
                    .into()
            }
            Some("no_active_run") => "T3 found nothing running to stop.".into(),
            Some(status) => format!("It had ended already: {status}."),
            None => return refuse(format!("{CHANGED} {CHECK_THREAD}")),
        };
        Ok(Stopped { thread_id: open.full_id(), result })
    }

    pub async fn settle(&self, thread_id: &str, settled: bool) -> Result<Settled> {
        let open = self.open(thread_id).await?;
        let action = if settled { "settle" } else { "unsettle" };
        open.site.act(Tool::Organize, json!({ "threadId": open.id, "action": action }), CHECK_THREAD).await?;
        Ok(Settled { thread_id: open.full_id(), settled })
    }

    /// In one project, or in everything that Kaylee may see on that machine.
    pub async fn search(&self, machine: Option<&str>, query: &str, project_name: Option<&str>) -> Result<Found> {
        let query = query.trim();
        if !(2..=200).contains(&query.chars().count()) {
            return refuse("query must be 2 to 200 characters");
        }
        let site = self.site(machine)?;
        let areas = match project_name {
            Some(_) => self.area(&site, project_name).await?.into_iter().collect(),
            None => self.areas(&site).await?,
        };
        // T3 is asked about one project at a time, so it never gives anything from the others.
        let found = try_join_all(areas.iter().map(|area| self.search_in(&site, area, query))).await?;
        // T3 gives the best first, so the best of each come before the second best.
        let mut matches: Vec<_> = found.into_iter().flat_map(|matches| matches.into_iter().enumerate()).collect();
        matches.sort_by_key(|(rank, _)| *rank);
        let mut matches: Vec<_> = matches.into_iter().map(|(_, one)| one).collect();
        matches.truncate(MAX_LISTED);
        Ok(Found { notice: NOTICE, machine: site.name(), matches })
    }

    async fn search_in(&self, site: &Site<'_>, area: &Area, query: &str) -> Result<Vec<Match>> {
        // T3 keeps some of these for what was said in threads, so it has to know how many are shown.
        let limit = if area.project.is_some() { MAX_LISTED } else { MAX_MATCHES };
        let arguments = json!({ "query": query, "projectId": area.id, "limit": limit });
        let found = site.read(Tool::Search, arguments).await?;
        let mut matches: Vec<_> = array(&found["matches"])?.iter().filter(|one| one["projectId"] == *area.id).collect();
        if area.project.is_none() && !matches.is_empty() {
            // A match does not say who started the thread.
            let seen = self.threads_in(site, area, usize::MAX).await?;
            matches.retain(|one| seen.iter().any(|thread| site.thread_id(&text(&one["threadId"])) == thread.thread_id));
        }
        let matches = matches.into_iter().map(|one| Match {
            thread_id: site.thread_id(&text(&one["threadId"])),
            project: area.name(),
            title: text(&one["title"]),
            found_in: text(&one["source"]),
            snippet: one["snippet"].as_str().map(|snippet| snippet.chars().take(500).collect()),
            at: one["messageCreatedAt"].as_str().map(Into::into),
        });
        Ok(matches.collect())
    }
}

fn summary(site: &Site<'_>, thread: &Value) -> Summary {
    Summary {
        thread_id: site.thread_id(&text(&thread["threadId"])),
        title: text(&thread["title"]),
        status: text(&thread["status"]),
        waiting_for_input: thread["waitingForInput"] == true,
        settled: thread["settled"] == true,
        updated_at: text(&thread["updatedAt"]),
    }
}

/// The open ones that T3 lists, and the one that the thread is about.
fn pull_requests(thread: &Value) -> Vec<PullRequest> {
    let listed = thread["pullRequests"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut all: Vec<_> = listed
        .iter()
        .map(|one| PullRequest { url: text(&one["url"]), state: one["state"].as_str().map(Into::into) })
        .collect();
    if let Some(url) = thread["linkedPullRequest"]["url"].as_str()
        && !all.iter().any(|one| one.url == url)
    {
        all.push(PullRequest { url: url.into(), state: None });
    }
    all
}
