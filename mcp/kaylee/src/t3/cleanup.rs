//! For `kaylee cleanup` on the host, never for a tool: the worktrees on Kaylee's branches that T3 no longer has a
//! thread for, and removing them. T3 keeps a worktree after its thread is deleted, so they pile up.
//!
//! A worktree is removed only when all of these hold, checked again just before: it is on a `kaylee/` branch, the
//! branch has no commits that `main` or `origin/main` lack, nothing in it is uncommitted, and no thread in T3, settled
//! or not, works there. A thread that has just started has no commits either, so the last one matters.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use futures_util::future::try_join_all;
use serde_json::{Value, json};

use super::{MAX_PAGE, MAX_PAGES, T3, array, client::Tool};
use crate::{
    Result,
    projects::git::{self, Worktree},
    refuse,
};

/// How many threads are read at a time.
const AT_ONCE: usize = 8;

/// A worktree that nothing needs any more.
#[derive(Clone, Debug, PartialEq)]
pub struct Leftover {
    pub project: String,
    folder: PathBuf,
    pub worktree: Worktree,
}

pub struct Sweep {
    pub leftovers: Vec<Leftover>,
    /// What stays, and why, as lines for the owner.
    pub kept: Vec<String>,
}

impl T3 {
    /// Finds what can go, and changes nothing. Any doubt about T3 stops the whole sweep.
    pub async fn sweep(&self) -> Result<Sweep> {
        let site = self.client.on(None);
        let areas = self.areas(&site).await?;
        let mut sweep = Sweep { leftovers: Vec::new(), kept: Vec::new() };
        for project in self.projects.approved()? {
            let worktrees = match git::worktrees(&project.folder).await {
                Ok(worktrees) => worktrees,
                Err(why) => {
                    sweep.kept.push(format!("{}: {why}", project.name));
                    continue;
                }
            };
            if worktrees.is_empty() {
                continue;
            }
            // T3 can have more than one project for the folder.
            let mut used = HashSet::new();
            for area in areas.iter().filter(|area| area.project.as_ref() == Some(&project)) {
                used.extend(self.worktrees_in_use(&area.id).await?);
            }
            for worktree in worktrees {
                let why = if used.contains(&real(&worktree.path)) {
                    Some("a thread in T3 works there".into())
                } else {
                    keep_because(&project.folder, &worktree).await
                };
                match why {
                    Some(why) => sweep.kept.push(format!("{}  {}  ({why})", project.name, shown(&worktree.path))),
                    None => sweep.leftovers.push(Leftover {
                        project: project.name.clone(),
                        folder: project.folder.clone(),
                        worktree,
                    }),
                }
            }
        }
        Ok(sweep)
    }

    /// Removes those of `listed` that can still go, after a fresh sweep. Each with how it went.
    pub async fn remove(&self, listed: Vec<Leftover>) -> Result<Vec<(Leftover, Result<()>)>> {
        let now = self.sweep().await?.leftovers;
        let mut done = Vec::new();
        for leftover in listed {
            let outcome = if now.contains(&leftover) {
                git::remove(&leftover.folder, &leftover.worktree).await
            } else {
                refuse("it changed since it was listed, so it stays")
            };
            done.push((leftover, outcome));
        }
        Ok(done)
    }

    /// The folders that T3's threads of one project work in. Only a read of each thread says, so every one is read.
    async fn worktrees_in_use(&self, project_id: &str) -> Result<HashSet<PathBuf>> {
        let site = self.client.on(None);
        let mut ids = Vec::new();
        let mut cursor = Value::Null;
        for page in 0.. {
            if page == MAX_PAGES {
                return refuse("T3 has too many threads in one project to be sure which worktrees they use");
            }
            let mut ask = json!({ "projectId": project_id, "limit": MAX_PAGE, "includeSubagents": true });
            if !cursor.is_null() {
                ask["cursor"] = cursor;
            }
            let listed = site.read(Tool::List, ask).await?;
            ids.extend(
                array(&listed["threads"])?.iter().filter_map(|thread| thread["threadId"].as_str()).map(String::from),
            );
            cursor = listed["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        let mut used = HashSet::new();
        for some in ids.chunks(AT_ONCE) {
            // Not `find`: on the host it takes any refusal for a deleted thread, which would free a worktree in use.
            // A thread deleted since the list stops the sweep too, and the next one goes through.
            let reads = some.iter().map(|id| {
                site.read(Tool::Read, json!({ "threadId": id, "view": "messages", "limit": 1, "maxCharsPerItem": 1 }))
            });
            for read in try_join_all(reads).await? {
                if let Some(path) = read["thread"]["worktreePath"].as_str().filter(|path| !path.is_empty()) {
                    used.insert(real(Path::new(path)));
                }
            }
        }
        Ok(used)
    }
}

/// Why a worktree that no thread uses must stay, if it must.
async fn keep_because(folder: &Path, worktree: &Worktree) -> Option<String> {
    match git::commits_past_main(folder, &worktree.branch).await {
        Ok(0) => {}
        Ok(1) => return Some("1 commit that main does not have".into()),
        Ok(commits) => return Some(format!("{commits} commits that main does not have")),
        Err(why) => return Some(why.to_string()),
    }
    match git::is_clean(&worktree.path).await {
        Ok(true) => None,
        Ok(false) => Some("changes that are not committed".into()),
        Err(why) => Some(why.to_string()),
    }
}

/// A path as the owner should see it in a terminal: with odd characters escaped.
pub fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text.contains(char::is_control) { format!("{text:?}") } else { text.into_owned() }
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.into())
}
