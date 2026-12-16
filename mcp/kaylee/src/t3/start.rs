//! Starting a thread: where it works, which decides its permission mode, and what the agent is told first.

use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use super::{
    NOT_SLUG, T3, Wanted,
    areas::{Area, no_scratch},
    busy, check_length,
    client::{Site, Tool},
    every_thread,
    models::{self, Chosen},
    text,
};
use crate::{
    Result,
    projects::git::{self, MAIN, ORIGIN_MAIN},
    refuse,
};

const PREAMBLE: &str = "\
This thread was started remotely through Kaylee's MCP server. Nobody is watching it live: the caller \
reads your final reply, so open that with the result. Do not push, merge or open a pull request unless \
the request below asks for it.\n\n";
const CHECKOUT: &str = "\
You are in the owner's own checkout of the project, not in a copy. It can hold work that is not \
committed, and other programs may be using it. Keep all of that: do not discard, stash or commit changes \
that are not yours, and do not switch branches, unless the request below asks for it.\n\n";
const CONTINUED: &str = "\
You are in the worktree of an earlier thread, on its branch. It can hold changes that thread did not \
commit. Keep them: do not discard, stash or reset them, and do not switch branches, unless the request \
below asks for it.\n\n";
const SCRATCH: &str = "\
This thread belongs to no project. It is for a general job on the owner's own machine, which runs \
services they rely on, and its folder is only a place for notes. Look before you change anything. Do not \
install, remove, restart or reconfigure anything, and do not delete files, unless the request below asks \
for exactly that. Do not use sudo: if something needs it, give the command for the owner in your \
reply.\n\n";

const NEXT: &str = "It runs on its own. Call kaylee_t3_get_thread with this thread_id later for its status and result.";
const NOT_THERE: &str = "continue_in must be a thread of the same project, on the same machine as the new one";

/// Where a new thread works, which also decides its permission mode. A caller cannot choose the mode.
#[derive(Clone, Copy)]
pub enum Place<'a> {
    /// A new branch and worktree, in the project's default mode.
    Worktree(&'a str),
    /// The project's own folder, in Auto.
    Checkout(&'a str),
    /// The project's own folder in Auto, told to move into a new worktree before it changes code. A new worktree
    /// instead if the provider or the machine has no Auto.
    Either(&'a str),
    /// The worktree of an earlier thread of the project, by its id, in the project's default mode.
    Continue { project: &'a str, thread: &'a str },
    /// Outside any project, in Auto.
    Nowhere,
}

#[derive(Serialize)]
pub struct Started {
    thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    project: Option<String>,
    /// Where it works, in words.
    works_in: &'static str,
    branch: Option<String>,
    provider: String,
    model: String,
    /// None if the model has no effort levels.
    effort: Option<String>,
    /// None if T3 did not say.
    permission_mode: Option<String>,
    /// Why it works elsewhere than was asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    next: &'static str,
}

/// Where a new worktree starts from.
struct Base {
    branch: &'static str,
    from_origin: bool,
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
            Place::Worktree(name) | Place::Checkout(name) | Place::Either(name) => Some(name),
            Place::Continue { project, .. } => Some(project),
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
        let mut note = None;
        let place = match place {
            Place::Either(name) => match no_auto(&site, &chosen).await {
                None => Place::Either(name),
                Some(why) => {
                    note = Some(why);
                    Place::Worktree(name)
                }
            },
            place => place,
        };

        let mut branch = None;
        let mut project = None;
        let (works_in, mut launch) = match place {
            Place::Worktree(name) => {
                let area = self.project(&site, name).await?;
                project = area.name();
                let base = base(&site, &area).await;
                let new = new_branch(&title);
                // No mode: T3 then takes the project's own default.
                let launch = json!({
                    "projectId": area.id,
                    "workspaceStrategy": {
                        "type": "worktree", "baseRef": base.branch, "startFromOrigin": base.from_origin, "branch": new,
                    },
                    "message": format!("{PREAMBLE}{prompt}"),
                });
                branch = Some(new);
                ("a new worktree and branch", launch)
            }
            Place::Checkout(name) | Place::Either(name) => {
                chosen.need_auto()?;
                let area = self.project(&site, name).await?;
                project = area.name();
                let (works_in, move_on) = match place {
                    Place::Either(_) => {
                        let base = base(&site, &area).await;
                        ("the project's own folder, until it moves into a new worktree", handoff(&title, &base))
                    }
                    _ => ("the project's own folder", String::new()),
                };
                let launch = json!({
                    "projectId": area.id,
                    "workspaceStrategy": { "type": "root" },
                    "runtimeMode": models::AUTO,
                    "message": format!("{PREAMBLE}{CHECKOUT}{move_on}{prompt}"),
                });
                (works_in, launch)
            }
            Place::Continue { project: name, thread } => {
                let area = self.project(&site, name).await?;
                project = area.name();
                let (path, on) = self.worktree_of(&site, &area, thread).await?;
                branch = on;
                // No mode, as for a new worktree.
                let launch = json!({
                    "projectId": area.id,
                    "workspaceStrategy": { "type": "existing_worktree", "worktreePath": path },
                    "message": format!("{PREAMBLE}{CONTINUED}{prompt}"),
                });
                ("the worktree of the thread in continue_in", launch)
            }
            Place::Nowhere => {
                chosen.need_auto()?;
                let launch = json!({
                    "scratch": true,
                    "runtimeMode": models::AUTO,
                    "message": format!("{PREAMBLE}{SCRATCH}{prompt}"),
                });
                ("a new folder outside any project", launch)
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
            works_in,
            branch,
            provider: text(&used["instanceId"]),
            model: text(&used["model"]),
            effort: models::effort(used).or(chosen.default_effort),
            permission_mode: mode["runtimeMode"].as_str().map(Into::into),
            note,
            next: NEXT,
        })
    }

    /// The worktree and branch of an earlier thread, as T3 has them. Only one of the same project on the same
    /// machine, which Kaylee may see, never the project's own folder, and only one of Kaylee's own branches. A
    /// thread that still works is refused, so that two agents never edit one tree at once.
    async fn worktree_of(&self, site: &Site<'_>, area: &Area, thread: &str) -> Result<(String, Option<String>)> {
        let open = self.open(thread).await?;
        let machine_id = |site: &Site<'_>| site.machine.as_ref().map(|machine| machine.id.clone());
        if machine_id(&open.site) != machine_id(site) || open.area.id != area.id {
            return refuse(NOT_THERE);
        }
        let thread = &open.read["thread"];
        let path = thread["worktreePath"].as_str().map(|path| path.trim_end_matches(['/', '\\']));
        let own_folder = |path: &str| {
            area.project.as_ref().is_some_and(|project| {
                let folder = project.folder.to_string_lossy();
                let folder = folder.trim_end_matches(['/', '\\']);
                path == folder
                    || (site.machine.is_none() && Path::new(path).canonicalize().ok() == Some(project.folder.clone()))
            })
        };
        let path = match path {
            Some(path) if !path.is_empty() && !path.contains(char::is_control) && !own_folder(path) => path,
            _ => {
                return refuse(
                    "the thread in continue_in has no worktree of its own. Leave continue_in out to start in a new one",
                );
            }
        };
        // The owner's own worktrees, such as T3's t3/ ones, can hold work in progress that is not Kaylee's.
        let branch = match thread["branch"].as_str() {
            Some(branch) if branch.starts_with(git::BRANCHES) => branch,
            _ => {
                return refuse(format!(
                    "continue_in works only in a worktree that Kaylee made, on a {} branch",
                    git::BRANCHES
                ));
            }
        };
        if busy(thread) {
            return refuse(
                "the thread in continue_in still works or waits for an answer. Wait until it is done, or send it \
                 a message with kaylee_t3_send_message",
            );
        }
        // A thread that went on there earlier can still work in it. The list does not say where a thread works,
        // so each busy one is read.
        for other in every_thread(site, &area.id).await?.iter().filter(|other| busy(other)) {
            let Some(id) = other["threadId"].as_str().filter(|id| *id != open.id) else { continue };
            let ask = json!({ "threadId": id, "view": "messages", "limit": 1, "maxCharsPerItem": 1 });
            let there = site.read(Tool::Read, ask).await?;
            let works_in = there["thread"]["worktreePath"].as_str().map(|other| other.trim_end_matches(['/', '\\']));
            if works_in == Some(path) {
                return refuse(format!(
                    "{} still works in that worktree. Wait until it is done, or continue in that thread instead",
                    site.thread_id(id)
                ));
            }
        }
        Ok((path.into(), Some(branch.into())))
    }
}

/// Why a thread that may start in the project's own folder cannot, if so.
async fn no_auto(site: &Site<'_>, chosen: &Chosen) -> Option<String> {
    let after = "so it starts in a new worktree and branch instead";
    if !chosen.has_auto() {
        return Some(format!(
            "{} has no Auto permission mode, which a start in the project's own folder needs, {after}",
            chosen.provider()
        ));
    }
    if let Some(name) = site.name()
        && !site.allows_auto().await
    {
        return Some(format!(
            "the link to {name} does not allow Auto, which a start in the project's own folder needs, {after}"
        ));
    }
    None
}

/// `origin/main` if the project knows it, so that a stale local `main` does not give a thread old code. On another
/// machine Kaylee cannot look, and the project there needs `origin/main`.
async fn base(site: &Site<'_>, area: &Area) -> Base {
    let on_host_without_origin = match (&site.machine, &area.project) {
        (None, Some(project)) => !git::has_origin_main(&project.folder).await,
        _ => false,
    };
    if on_host_without_origin {
        Base { branch: MAIN, from_origin: false }
    } else {
        Base { branch: ORIGIN_MAIN, from_origin: true }
    }
}

/// One of Kaylee's branches, which `kaylee cleanup` knows by `git::BRANCHES`.
fn new_branch(title: &str) -> String {
    let slug: String = NOT_SLUG.replace_all(&title.to_lowercase(), "-").chars().take(40).collect();
    format!("{}{}-{:06x}", git::BRANCHES, slug.trim_matches('-'), rand::random::<u32>() >> 8)
}

/// What the agent in the project's own folder is told to do before it changes code.
fn handoff(title: &str, base: &Base) -> String {
    format!(
        "Reading, planning and answering need nothing more. Before you change any file of the project, move into a \
         worktree of your own: call T3's t3_worktree_handoff with branch \"{branch}\", baseRef \"{from}\" and \
         startFromOrigin {origin}, as the last call of your turn, with a continuationPrompt that says what to do \
         next.\n\n",
        branch = new_branch(title),
        from = base.branch,
        origin = base.from_origin,
    )
}
