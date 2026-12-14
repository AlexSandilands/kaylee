//! The tools that the owner has switched off, for every client. This has nothing to do with approvals:
//! whether a client asks before it calls a tool is up to that client's settings.
//!
//! The file belongs to root, and only `kaylee tool`, run with sudo, changes it. It is read on every
//! request. If it cannot be trusted, every tool is off.

use std::path::PathBuf;

use crate::{
    Refusal, Result,
    projects::{Projects, read_protected},
    refuse,
};

/// Old and new names of the tools that were renamed. A tool that was switched off by its old name stays
/// off. The old names work nowhere else. The script has the same list.
pub const RENAMED: [(&str, &str); 13] = [
    ("start_t3_thread", "kaylee_t3_start_thread"),
    ("list_t3_threads", "kaylee_t3_list_threads"),
    ("get_t3_thread", "kaylee_t3_get_thread"),
    ("create_aboard_task", "kaylee_aboard_create_task"),
    ("run_aboard_task", "kaylee_aboard_run_task"),
    ("list_aboard_tasks", "kaylee_aboard_list_tasks"),
    ("get_aboard_task", "kaylee_aboard_get_task"),
    ("list_projects", "kaylee_projects_list"),
    ("request_project", "kaylee_projects_request"),
    ("list_mailboxes", "kaylee_mail_list_mailboxes"),
    ("list_mail", "kaylee_mail_list"),
    ("search_mail", "kaylee_mail_search"),
    ("read_mail", "kaylee_mail_read"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Switches {
    pub file: PathBuf,
    pub owner: u32,
}

/// What the file said just now: the tools that are off, or why all of them are.
pub struct Off(Result<Vec<String>>);

impl Switches {
    /// `/etc/kaylee/disabled-tools`, next to the approved list.
    pub fn beside(projects: &Projects) -> Self {
        Switches { file: projects.list.with_file_name("disabled-tools"), owner: projects.list_owner }
    }

    pub fn read(&self) -> Off {
        Off(self.names())
    }

    /// One name per line, an old one given as the new one. No file means that every tool is on. Names that
    /// no tool has do no harm.
    pub fn names(&self) -> Result<Vec<String>> {
        let text = read_protected(&self.file, self.owner, "the list of switched-off tools")?.unwrap_or_default();
        let lines = text.lines().filter(|line| !line.trim().is_empty() && !line.starts_with('#'));
        lines
            .map(|line| match line.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
                true => Ok(new_name(line).to_owned()),
                false => refuse("the list of switched-off tools has a line that is not the name of a tool"),
            })
            .collect()
    }
}

fn new_name(name: &str) -> &str {
    RENAMED.iter().find(|(old, _)| *old == name).map_or(name, |(_, new)| new)
}

impl Off {
    pub fn check(&self, tool: &str) -> Result<()> {
        match &self.0 {
            Ok(off) if off.iter().any(|name| name == tool) => {
                refuse("the owner has switched this tool off on the host, and only they can switch it on again")
            }
            Ok(_) => Ok(()),
            Err(Refusal(why)) => refuse(format!("every tool is off until the owner corrects this on the host: {why}")),
        }
    }
}
