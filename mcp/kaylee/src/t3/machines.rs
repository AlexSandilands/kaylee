//! The other machines that the owner approved: how they are, for `kaylee check` and `kaylee projects`, and their
//! projects, for the caller.

use std::path::Path;

use futures_util::future::join_all;
use serde::Serialize;

use super::{
    NOT_SLUG, T3,
    areas::Area,
    client::{Client, Link},
};
use crate::{
    Refusal, Result,
    projects::{Machine, is_machine_id},
};

/// An approved machine, for the list of projects.
#[derive(Serialize)]
pub struct MachineProjects {
    machine: String,
    answers: bool,
    /// Why it cannot be used now.
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
    scratch_threads_allowed: bool,
    projects: Vec<String>,
}

impl T3 {
    /// For `kaylee check`: a line for each approved machine, with how its link is and how many projects it has.
    /// What is wrong there is only a note. The host works without it, and `kaylee setup` stops at a failed check.
    pub async fn check_machines(&self) -> Vec<String> {
        let line = |what: &str, state: Result<String>| match state {
            Ok(text) => format!("ok      {what}: {text}"),
            Err(why) => format!("note    {what}: {why}"),
        };
        let machines = match self.projects.machines() {
            Ok(machines) if machines.is_empty() => return Vec::new(),
            Ok(machines) => machines,
            Err(why) => return vec![line("other machines", Err(why))],
        };
        let links = match self.client.links().await {
            Ok(links) => links,
            Err(why) => return vec![line("other machines", Err(why))],
        };
        join_all(machines.into_iter().map(async |machine| {
            let name = machine.name.clone();
            let state = async {
                let link = Link::describe(links.iter().find(|link| link.id == machine.id), &name)?;
                let areas = self.areas(&self.client.on(Some(machine))).await?;
                Ok(format!("{link}, {} projects", areas.iter().filter_map(Area::name).count()))
            };
            line(&format!("machine {name}"), state.await)
        }))
        .await
    }

    /// The approved machines with their projects. One that cannot be used now does not hide the others.
    pub async fn machines(&self) -> Result<Vec<MachineProjects>> {
        let ask = async |machine: Machine| {
            let (name, scratch) = (machine.name.clone(), machine.scratch);
            let areas = self.areas(&self.client.on(Some(machine))).await;
            let (areas, problem) = match areas {
                Ok(areas) => (areas, None),
                Err(Refusal(why)) => (Vec::new(), Some(why)),
            };
            MachineProjects {
                machine: name,
                answers: problem.is_none(),
                problem,
                scratch_threads_allowed: scratch,
                projects: areas.iter().filter_map(Area::name).collect(),
            }
        };
        Ok(join_all(self.projects.machines()?.into_iter().map(ask)).await)
    }
}

/// For `kaylee projects`: an approved machine. `kaylee setup mcp` takes the word "approved" for a project.
pub fn show_machine(machine: &Machine) -> String {
    let Machine { name, id, scratch } = machine;
    let more = format!("sudo /usr/bin/kaylee approve-machine {name} {id} scratch");
    let scratch = if *scratch { "and threads outside any" } else { &more };
    format!("machine    {name}  {id}, all projects  ({scratch})")
}

/// For `kaylee projects`: what T3 is linked to, with the command that approves a machine, if it can be.
pub async fn show_links(url: &str, home: &Path, approved: &[Machine]) -> Result<Vec<String>> {
    let links = Client::new(url, home).links().await?;
    let new = links.iter().filter(|link| !approved.iter().any(|machine| machine.id == link.id));
    Ok(new
        .map(|link| {
            // The other machine chose the label, so it may hold anything.
            let name: String = NOT_SLUG.replace_all(&link.label.to_lowercase(), "-").chars().take(40).collect();
            let name = Some(name.trim_matches('-')).filter(|name| !name.is_empty()).unwrap_or("NAME");
            let command = format!("sudo /usr/bin/kaylee approve-machine {name} {}", link.id);
            let command = if is_machine_id(&link.id) { &command } else { "its id cannot be used" };
            format!("linked     {:?}  ({command})", link.label)
        })
        .collect())
}
