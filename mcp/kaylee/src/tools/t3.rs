//! The T3 tools: threads on the host, or on another machine that the owner approved.

use rmcp::{
    handler::server::wrapper::Parameters,
    schemars::{self, JsonSchema},
    tool, tool_router,
};
use serde::Deserialize;

use super::{Answer, Kaylee, answer};
use crate::{
    refuse,
    t3::{Answer as QuestionAnswer, Place, Wanted},
};

#[derive(Deserialize, JsonSchema)]
pub struct NewThread {
    /// Another machine, by its name from kaylee_projects_list. Only if the owner named it; left out, it is the host
    machine: Option<String>,
    /// Name of an approved project, or with machine, of a project there
    project_name: String,
    /// Short title, 1 to 120 characters
    title: String,
    /// The whole request, at most 20,000 characters. The agent sees nothing else
    prompt: String,
    #[serde(flatten)]
    wanted: Wanted,
    /// Leave it out for most work: the agent starts in the project's own folder, and moves into a new branch and
    /// worktree before it changes code. false for planning, triage, questions or getting a task moving: it stays in
    /// the project's own folder, with the owner's uncommitted work, and can edit files there. true for code changes
    /// from the start: a new branch and worktree, in the project's default permission mode
    worktree: Option<bool>,
    /// thread_id of an earlier thread of the same project and machine, to work in its worktree and branch, such
    /// as for a follow-up on its changes. Only a thread that Kaylee started in a worktree, and that no longer
    /// works or waits for an answer, nor has a follow-up that works there. Not with worktree=false
    continue_in: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct NewScratchThread {
    /// Another machine, by its name from kaylee_projects_list. Only if the owner named it; left out, it is the host
    machine: Option<String>,
    /// Short title, 1 to 120 characters
    title: String,
    /// The whole request, at most 20,000 characters. The agent sees nothing else
    prompt: String,
    #[serde(flatten)]
    wanted: Wanted,
}

#[derive(Deserialize, JsonSchema)]
pub struct ThreadsOf {
    /// Another machine, by its name from kaylee_projects_list. Only if the owner named it; left out, it is the host
    machine: Option<String>,
    /// Name of an approved project, or with machine, of a project there. If left out: threads outside any project
    /// that were started through Kaylee
    project_name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ThreadId {
    /// thread_id from kaylee_t3_start_thread or kaylee_t3_list_threads, whole: it also says which machine
    thread_id: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct Message {
    /// thread_id from kaylee_t3_start_thread or kaylee_t3_list_threads, whole: it also says which machine
    thread_id: String,
    /// A follow-up, or the answer if the thread asks one question: an option's label, or the owner's own
    /// words. At most 20,000 characters
    message: Option<String>,
    /// Instead of message, when the thread asks several questions, or one that it does not wait for: one entry
    /// for each question
    #[serde(default)]
    answers: Vec<QuestionAnswer>,
}

#[derive(Deserialize, JsonSchema)]
pub struct Settle {
    /// thread_id from kaylee_t3_start_thread or kaylee_t3_list_threads, whole: it also says which machine
    thread_id: String,
    /// True, the default, to settle it; false to undo that
    settled: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ThreadSearch {
    /// Another machine, by its name from kaylee_projects_list. Only if the owner named it; left out, it is the host
    machine: Option<String>,
    /// Words from the title or the messages, 2 to 200 characters
    query: String,
    /// Name of an approved project, or with machine, of a project there; all that Kaylee may see on that one
    /// machine if left out
    project_name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ModelsOf {
    /// Another machine, by its name from kaylee_projects_list. Only if the owner named it; left out, it is the host
    machine: Option<String>,
}

// Starting an agent counts as destructive, since an agent with a shell can do anything.
#[tool_router(router = t3_tools, vis = "pub(super)")]
impl Kaylee {
    /// Start a coding agent on the host, or on the given machine, in one approved project. By default it starts in
    /// the project's own folder and moves into a new branch and worktree before it changes code; see worktree and
    /// continue_in. Returns its id at once, without waiting for the work. The agent has a shell. The result says
    /// where it works, and which provider, model, effort and permission mode it runs with.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = true
    ))]
    async fn kaylee_t3_start_thread(&self, Parameters(new): Parameters<NewThread>) -> Answer {
        let start = self.t3(async {
            let work = self.work()?;
            let project = &new.project_name;
            let place = match (new.worktree, new.continue_in.as_deref()) {
                (Some(false), Some(_)) => return refuse("continue_in works in a worktree, so not with worktree=false"),
                (_, Some(thread)) => Place::Continue { project, thread },
                (Some(true), None) => Place::Worktree(project),
                (Some(false), None) => Place::Checkout(project),
                (None, None) => Place::Either(project),
            };
            let machine = new.machine.as_deref();
            work.t3.start(machine, place, &new.title, &new.prompt, &new.wanted, || work.starts.take()).await
        });
        answer("kaylee_t3_start_thread", start).await
    }

    /// Start an agent on the host, or on the given machine, for a general job outside any project, such as
    /// checking a system setting or what is running. It has a shell as the owner's user, and asks only about risky steps.
    /// For work on a project, use kaylee_t3_start_thread. Returns the id at once.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = true
    ))]
    async fn kaylee_t3_start_scratch_thread(&self, Parameters(new): Parameters<NewScratchThread>) -> Answer {
        let start = self.t3(async {
            let work = self.work()?;
            let machine = new.machine.as_deref();
            work.t3.start(machine, Place::Nowhere, &new.title, &new.prompt, &new.wanted, || work.starts.take()).await
        });
        answer("kaylee_t3_start_scratch_thread", start).await
    }

    /// Send the owner's message to a thread. If the thread waits for an answer, this is that answer;
    /// otherwise it is a follow-up, which also starts a finished thread again.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = true
    ))]
    async fn kaylee_t3_send_message(&self, Parameters(new): Parameters<Message>) -> Answer {
        let send = self.t3(async {
            let work = self.work()?;
            work.t3.send(&new.thread_id, new.message.as_deref(), &new.answers, || work.messages.take()).await
        });
        answer("kaylee_t3_send_message", send).await
    }

    /// Stop what a thread is doing, like the Stop button in T3. Its queued messages wait too.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn kaylee_t3_stop_thread(&self, Parameters(thread): Parameters<ThreadId>) -> Answer {
        let stop = self.t3(async { self.work()?.t3.stop(&thread.thread_id).await });
        answer("kaylee_t3_stop_thread", stop).await
    }

    /// Settle a thread, which marks it as dealt with in T3's list, or undo that. Deletes nothing.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn kaylee_t3_settle_thread(&self, Parameters(new): Parameters<Settle>) -> Answer {
        let settle = self.t3(async { self.work()?.t3.settle(&new.thread_id, new.settled.unwrap_or(true)).await });
        answer("kaylee_t3_settle_thread", settle).await
    }

    /// List the 20 newest threads of a project, or of those outside any project: id, title and status.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn kaylee_t3_list_threads(&self, Parameters(of): Parameters<ThreadsOf>) -> Answer {
        let list = self.t3(async { self.work()?.t3.list(of.machine.as_deref(), of.project_name.as_deref()).await });
        answer("kaylee_t3_list_threads", list).await
    }

    /// Check a thread: its status, the questions it waits on, its reply to the latest message, its pull
    /// requests and what it runs with. Once the status is completed, the reply is the result.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn kaylee_t3_get_thread(&self, Parameters(thread): Parameters<ThreadId>) -> Answer {
        let show = self.t3(async { self.work()?.t3.show(&thread.thread_id).await });
        answer("kaylee_t3_get_thread", show).await
    }

    /// Find threads by words in their title or messages. Not exhaustive.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn kaylee_t3_search_threads(&self, Parameters(search): Parameters<ThreadSearch>) -> Answer {
        let found = self.t3(async {
            let (machine, project) = (search.machine.as_deref(), search.project_name.as_deref());
            self.work()?.t3.search(machine, &search.query, project).await
        });
        answer("kaylee_t3_search_threads", found).await
    }

    /// List the providers, models and effort levels a thread can be started with, and the defaults.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn kaylee_t3_list_models(&self, Parameters(of): Parameters<ModelsOf>) -> Answer {
        let models = self.t3(async { self.work()?.t3.models(of.machine.as_deref()).await });
        answer("kaylee_t3_list_models", models).await
    }
}
