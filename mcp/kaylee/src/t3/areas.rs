//! Which of T3's projects Kaylee may look into, found by folder, as a title can be anything. On the host those
//! are the approved projects. On another machine that the owner approved, every project there, each by the name
//! of its folder. Threads outside any project have one of T3's projects too, and only some of them are hers.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{
    MAX_PAGE, MAX_PAGES, MOVED, T3, array,
    client::{CHANGED, Site, Tool},
    text,
};
use crate::{Result, projects::Project, refuse};

/// Where a T3 on another machine keeps the threads outside any project.
const SCRATCH_FOLDER: &str = "/.t3/scratch";

/// One of T3's projects that Kaylee may look into. On another machine it goes by the name of its folder.
/// `project` is None for the one that holds the threads outside any project, and only some of those are hers to see.
pub(super) struct Area {
    pub(super) id: String,
    pub(super) project: Option<Project>,
}

impl Area {
    pub(super) fn name(&self) -> Option<String> {
        self.project.as_ref().map(|project| project.name.clone())
    }

    /// `thread` is one of this area, as T3's list or read gives it.
    pub(super) fn shows(&self, thread: &Value) -> bool {
        // Forks and subagents of the owner's threads can be made through MCP too. They have a parent, and a
        // fork repeats what the owner wrote. A thread that an agent starts on its own has none, and does show.
        // Neither do threads that the owner moved here from another machine, which T3 also marks as `mcp`, or
        // that a thread on another machine handed over: those are the owner's too.
        let id = thread["threadId"].as_str().unwrap_or_default();
        self.project.is_some()
            || (thread["creationSource"] == "mcp"
                && thread["parentThreadId"].is_null()
                && thread["delegatedFrom"].is_null()
                && !id.starts_with(MOVED))
    }
}

impl T3 {
    /// The area of a project that a thread can start in.
    pub(super) async fn project(&self, site: &Site<'_>, name: &str) -> Result<Area> {
        match self.area(site, Some(name)).await? {
            Some(area) => Ok(area),
            None => refuse(format!(
                "T3 has no project for {}; the owner can add one for its folder in the T3 app",
                self.projects.find(name)?.name
            )),
        }
    }

    /// The area of one project, or the one for threads outside any. None if T3 has none yet, for a project
    /// that is approved on the host or for threads outside any.
    pub(super) async fn area(&self, site: &Site<'_>, project_name: Option<&str>) -> Result<Option<Area>> {
        let (Some(machine), Some(name)) = (&site.machine, project_name) else {
            if let Some(machine) = site.machine.as_ref().filter(|machine| !machine.scratch) {
                return refuse(no_scratch(&machine.name));
            }
            let project = project_name.map(|name| self.projects.find(name)).transpose()?;
            return Ok(self.areas(site).await?.into_iter().find(|area| area.project == project));
        };
        let mut areas = self.areas(site).await?;
        areas.retain(|area| area.project.is_some());
        let names: Vec<_> = areas.iter().filter_map(Area::name).collect();
        areas.retain(|area| area.name().is_some_and(|known| known.eq_ignore_ascii_case(name.trim())));
        match &areas[..] {
            [] if names.is_empty() => refuse(format!("T3 on {} has no projects", machine.name)),
            [] => refuse(format!("T3 on {} has no project with that name. It has: {}", machine.name, names.join(", "))),
            [_] => Ok(areas.pop()),
            _ => {
                let folders = areas.iter().filter_map(|area| area.project.as_ref());
                let folders: Vec<_> = folders.map(|project| project.folder.display().to_string()).collect();
                refuse(format!(
                    "T3 on {} has several projects with that name: {}. Only the owner can change that",
                    machine.name,
                    folders.join(", ")
                ))
            }
        }
    }

    /// All that Kaylee may look into, found by folder, as a title can be anything.
    pub(super) async fn areas(&self, site: &Site<'_>) -> Result<Vec<Area>> {
        if let Some(machine) = &site.machine {
            let known = known_projects(site).await?.into_iter();
            let area = |(id, folder): (String, String)| Some(Area { id, project: there(&folder, machine.scratch)? });
            return Ok(known.filter_map(area).collect());
        }
        let approved = self.projects.approved()?.into_iter();
        // Without the ones whose folder is no longer what was approved.
        let approved: Vec<_> = approved.filter_map(|project| self.projects.find(&project.name).ok()).collect();
        let scratch = real(&self.scratch);
        let mut areas = Vec::new();
        for (id, folder) in known_projects(site).await? {
            let folder = real(Path::new(&folder));
            if let Some(project) = approved.iter().find(|project| project.folder == folder) {
                areas.push(Area { id, project: Some(project.clone()) });
            } else if folder == scratch {
                areas.push(Area { id, project: None });
            }
        }
        Ok(areas)
    }
}

/// The id and folder of every project that T3 has there.
async fn known_projects(site: &Site<'_>) -> Result<Vec<(String, String)>> {
    let mut projects = Vec::new();
    let mut cursor = Value::Null;
    for _ in 0..MAX_PAGES {
        let mut page = json!({ "limit": MAX_PAGE });
        if !cursor.is_null() {
            page["cursor"] = cursor;
        }
        let page = site.read(Tool::Projects, page).await?;
        projects
            .extend(array(&page["projects"])?.iter().map(|known| (text(&known["id"]), text(&known["workspaceRoot"]))));
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    if projects.iter().any(|(id, _)| id.is_empty()) { refuse(CHANGED) } else { Ok(projects) }
}

/// What Kaylee may use a project of T3 on another machine for, by its folder there: Some(None) is the one for
/// threads outside any project. The folder is not on this machine, so there is nothing to check here.
fn there(folder: &str, scratch: bool) -> Option<Option<Project>> {
    let folder = folder.trim_end_matches(['/', '\\']);
    if folder.replace('\\', "/").ends_with(SCRATCH_FOLDER) {
        return scratch.then_some(None);
    }
    let name = folder.rsplit(['/', '\\']).next().unwrap_or_default();
    // A T3 with its data elsewhere also calls that folder `scratch`, and its threads need an approval of their own.
    let is_usable = !name.is_empty() && name != "scratch" && !folder.contains(char::is_control);
    is_usable.then(|| Some(Project { name: name.into(), folder: folder.into() }))
}

pub(super) fn no_scratch(machine: &str) -> String {
    format!(
        "threads outside a project are not approved on {machine}, only those in its projects. Only the owner can approve \
         them, on the host: `kaylee projects` shows the command"
    )
}

fn real(folder: &Path) -> PathBuf {
    folder.canonicalize().unwrap_or_else(|_| folder.into())
}
