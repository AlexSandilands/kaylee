//! Starting a thread: where it works, which decides its permission mode, and what the agent is told first.

use serde::Serialize;
use serde_json::{Value, json};

use super::{NOT_SLUG, T3, Wanted, areas::no_scratch, check_length, client::Tool, models, text};
use crate::{Result, refuse};

const BASE_BRANCH: &str = "main";

const PREAMBLE: &str = "\
This thread was started remotely through Kaylee's MCP server. Nobody is watching it live: the caller \
reads your final reply, so open that with the result. Do not push, merge or open a pull request unless \
the request below asks for it.\n\n";
const CHECKOUT: &str = "\
You are in the owner's own checkout of the project, not in a copy. It can hold work that is not \
committed, and other programs may be using it. Keep all of that: do not discard, stash or commit changes \
that are not yours, and do not switch branches, unless the request below asks for it.\n\n";
const SCRATCH: &str = "\
This thread belongs to no project. It is for a general job on the owner's own machine, which runs \
services they rely on, and its folder is only a place for notes. Look before you change anything. Do not \
install, remove, restart or reconfigure anything, and do not delete files, unless the request below asks \
for exactly that. Do not use sudo: if something needs it, give the command for the owner in your \
reply.\n\n";

const NEXT: &str = "It runs on its own. Call kaylee_t3_get_thread with this thread_id later for its status and result.";

/// Where a new thread works, which also decides its permission mode. A caller cannot choose the mode.
pub enum Place<'a> {
    /// A new branch and worktree, in the project's default mode.
    Worktree(&'a str),
    /// The project's own folder, in Auto.
    Checkout(&'a str),
    /// Outside any project, in Auto.
    Nowhere,
}

#[derive(Serialize)]
pub struct Started {
    thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    project: Option<String>,
    branch: Option<String>,
    provider: String,
    model: String,
    /// None if the model has no effort levels.
    effort: Option<String>,
    /// None if T3 did not say.
    permission_mode: Option<String>,
    next: &'static str,
}

impl T3 {
    /// `allow` has the last word, once everything else is fine.
    pub async fn start(
        &self,
        machine: Option<&str>,
        place: Place<'_>,
        title: &str,
        prompt: &str,
        wanted: &Wanted,
        allow: impl FnOnce() -> Result<()>,
    ) -> Result<Started> {
        let site = self.site(machine)?;
        let project_name = match place {
            Place::Worktree(name) | Place::Checkout(name) => Some(name),
            Place::Nowhere => None,
        };
        match (&site.machine, project_name) {
            (None, Some(name)) => drop(self.projects.find(name)?),
            (Some(machine), None) if !machine.scratch => return refuse(no_scratch(&machine.name)),
            _ => {}
        }
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() || title.chars().count() > 120 {
            return refuse("title must be 1 to 120 characters");
        }
        check_length("prompt", prompt)?;
        let chosen = models::choose(&site, wanted, &self.model).await?;
        let mut branch = None;
        let mut project = None;
        let mut launch = match place {
            Place::Worktree(name) => {
                let area = self.project(&site, name).await?;
                project = area.name();
                let slug: String = NOT_SLUG.replace_all(&title.to_lowercase(), "-").chars().take(40).collect();
                let new = format!("kaylee/{}-{:06x}", slug.trim_matches('-'), rand::random::<u32>() >> 8);
                // No mode: T3 then takes the project's own default.
                let launch = json!({
                    "projectId": area.id,
                    "workspaceStrategy": { "type": "worktree", "baseRef": BASE_BRANCH, "branch": new },
                    "message": format!("{PREAMBLE}{prompt}"),
                });
                branch = Some(new);
                launch
            }
            Place::Checkout(name) => {
                chosen.need_auto()?;
                let area = self.project(&site, name).await?;
                project = area.name();
                json!({
                    "projectId": area.id,
                    "workspaceStrategy": { "type": "root" },
                    "runtimeMode": models::AUTO,
                    "message": format!("{PREAMBLE}{CHECKOUT}{prompt}"),
                })
            }
            Place::Nowhere => {
                chosen.need_auto()?;
                json!({
                    "scratch": true,
                    "runtimeMode": models::AUTO,
                    "message": format!("{PREAMBLE}{SCRATCH}{prompt}"),
                })
            }
        };
        launch["title"] = title.into();
        launch["modelSelection"] = chosen.selection.clone();

        allow()?;
        // Without the machine, the list would be the one of the host, where this thread never is.
        let check = match site.name() {
            Some(machine) => format!("check kaylee_t3_list_threads with machine {machine} before trying again"),
            None => "check kaylee_t3_list_threads before trying again".into(),
        };
        let answer = site.act_once(Tool::Launch, launch, &check).await?;
        let Some(id) = answer["threadId"].as_str() else {
            return refuse(format!("T3 gave no thread id, but it may have started: {check}"));
        };
        // The thread runs, so it is reported as started even if this fails.
        let mode = site.read(Tool::Configure, json!({ "threadId": id })).await.unwrap_or_default();
        let used = match &answer["modelSelection"] {
            Value::Null => &chosen.selection,
            used => used,
        };
        Ok(Started {
            thread_id: site.thread_id(id),
            machine: site.name(),
            project,
            branch,
            provider: text(&used["instanceId"]),
            model: text(&used["model"]),
            effort: models::effort(used).or(chosen.default_effort),
            permission_mode: mode["runtimeMode"].as_str().map(Into::into),
            next: NEXT,
        })
    }
}
