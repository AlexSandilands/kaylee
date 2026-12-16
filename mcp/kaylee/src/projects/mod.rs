//! Which projects remote callers may use, and which other machines.
//!
//! The approved list belongs to root, so nothing running as the owner's user can add to it. Only
//! `kaylee approve` and `approve-machine`, run with sudo, do: a separate script, `mcp/kaylee/kaylee`, which
//! never runs this code. A remote caller can only leave a request: a small file in a folder of the owner's
//! user. All paths are fixed here on purpose; no setting or environment variable can move them.

use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use crate::{Result, refuse};

pub mod git;

const LIST: &str = "/etc/kaylee/projects";
const REQUESTS: &str = "/var/lib/kaylee/requests";
const MAX_REQUESTS: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    pub folder: PathBuf,
}

/// Another machine, whose T3 the one on the host is linked to. Approving it covers every project there.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub name: String,
    /// T3's own id for it. A machine that only has the same name is another one.
    pub id: String,
    /// Whether threads outside any project may be used there too.
    pub scratch: bool,
}

#[derive(Clone)]
pub struct Projects {
    pub list: PathBuf,
    pub requests: PathBuf,
    /// Who must own the list: root, except in tests.
    pub list_owner: u32,
}

impl Projects {
    pub fn system() -> Self {
        Projects { list: LIST.into(), requests: REQUESTS.into(), list_owner: 0 }
    }

    /// The approved projects. A list that someone other than root could have written is refused.
    pub fn approved(&self) -> Result<Vec<Project>> {
        let text = read_protected(&self.list, self.list_owner, "the approved project list")?.unwrap_or_default();
        let lines = text.lines().filter(|line| !line.trim().is_empty() && !line.starts_with('#'));
        lines
            .map(|line| match line.split_once(' ') {
                Some((name, folder)) if is_name(name) && is_plain_path(folder) => {
                    Ok(Project { name: name.into(), folder: folder.into() })
                }
                _ => refuse("the approved project list has a line that is not `name /folder`, so it is not used"),
            })
            .collect()
    }

    /// The approved project with this name, if its folder is still what was approved.
    pub fn find(&self, name: &str) -> Result<Project> {
        let approved = self.approved()?;
        let Some(project) = approved.iter().find(|known| known.name.eq_ignore_ascii_case(name.trim())) else {
            let names: Vec<_> = approved.iter().map(|known| known.name.as_str()).collect();
            let names = if names.is_empty() { "none yet".into() } else { names.join(", ") };
            return refuse(format!(
                "that project is not approved. Approved: {names}. kaylee_projects_request asks the owner for another one"
            ));
        };
        check_folder(&project.folder)?;
        Ok(project.clone())
    }

    /// The approved machines, from a file beside the list. Nothing on the host itself depends on it.
    pub fn machines(&self) -> Result<Vec<Machine>> {
        let file = self.list.with_file_name("machines");
        let text = read_protected(&file, self.list_owner, "the list of approved machines")?.unwrap_or_default();
        let mut machines: Vec<Machine> = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty() && !line.starts_with('#')) {
            let (name, id, scratch) = match line.split(' ').collect::<Vec<_>>()[..] {
                [name, id] if is_name(name) && is_machine_id(id) => (name, id, false),
                [name, id, "scratch"] if is_name(name) && is_machine_id(id) => (name, id, true),
                _ => {
                    return refuse(
                        "the list of approved machines has a line that is not `name id` or `name id scratch`, so it is \
                         not used",
                    );
                }
            };
            if machines.iter().any(|known| known.name.eq_ignore_ascii_case(name) || known.id == id) {
                return refuse("the list of approved machines has a name or an id twice, so it is not used");
            }
            machines.push(Machine { name: name.into(), id: id.into(), scratch });
        }
        Ok(machines)
    }

    /// The approved machine with this name. The refusal is the same for one that T3 knows and one that it does not.
    pub fn machine(&self, name: &str) -> Result<Machine> {
        let machines = self.machines()?;
        if let Some(machine) = machines.iter().find(|known| known.name.eq_ignore_ascii_case(name.trim())) {
            return Ok(machine.clone());
        }
        let names: Vec<_> = machines.iter().map(|known| known.name.as_str()).collect();
        let names = if names.is_empty() { "none yet".into() } else { names.join(", ") };
        refuse(format!(
            "that machine is not approved. Approved: {names}. For the host itself, leave machine out. Only the owner can \
             approve another one, on the host"
        ))
    }

    /// Leave a request for the owner. `home` is the folder that holds their projects.
    pub fn request(&self, name: &str, home: &Path) -> Result<()> {
        let name = name.trim();
        if !is_name(name) {
            return refuse("a project name is 1 to 40 letters, digits, dots, dashes or underscores");
        }
        if self.approved()?.iter().any(|known| known.name.eq_ignore_ascii_case(name)) {
            return refuse("that project is already approved");
        }
        let folder = home.join(name);
        if check_folder(&folder).is_err() {
            return refuse("the owner's projects folder has no Git project with exactly that name");
        }
        if self.requested().len() >= MAX_REQUESTS {
            return refuse("too many requests are waiting for the owner already");
        }
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(self.requests.join(name));
        match file.and_then(|mut file| writeln!(file, "{}", folder.display())) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                refuse("that project is already requested and waits for the owner")
            }
            Err(_) => refuse("the request could not be saved; the owner has to set up /var/lib/kaylee/requests"),
        }
    }

    pub fn requested(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.requests).into_iter().flatten().flatten();
        let mut names: Vec<String> =
            entries.filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| is_name(name)).collect();
        names.sort();
        names
    }
}

/// The text of a file that only its owner, root, could have written, or None if there really is none.
pub fn read_protected(path: &Path, owner: u32, what: &str) -> Result<Option<String>> {
    let only_owner_writes = |meta: &fs::Metadata| meta.uid() == owner && meta.mode() & 0o022 == 0;
    let is_missing = |error: &std::io::Error| error.kind() == ErrorKind::NotFound;
    let file = open_plain(path);
    let folder = path.parent().expect("the file is in a folder");
    match fs::symlink_metadata(folder) {
        Ok(meta) if meta.is_dir() && only_owner_writes(&meta) => {}
        Err(error) if is_missing(&error) => return Ok(None),
        _ => return refuse(format!("{} must be a folder that only root can write", folder.display())),
    }
    let mut file = match file {
        Ok(file) => file,
        Err(error) if is_missing(&error) => return Ok(None),
        Err(_) => return refuse(format!("{what} cannot be read")),
    };
    let mut text = String::new();
    let safe = file.metadata().is_ok_and(|meta| meta.is_file() && only_owner_writes(&meta));
    if !safe || file.read_to_string(&mut text).is_err() {
        return refuse(format!("{what} is not a text file that only root can write, so it is not used"));
    }
    Ok(Some(text))
}

/// Open without following a link at the end of the path, and without waiting on a named pipe.
fn open_plain(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
}

/// A folder may be approved and used only under its real path, and only if it is a Git checkout.
fn check_folder(folder: &Path) -> Result<()> {
    if !folder.to_str().is_some_and(is_plain_path) {
        return refuse("the folder must be a full path, in plain characters");
    }
    match folder.canonicalize() {
        Ok(real) if real == folder => {}
        // Debug output, so that odd characters in the real path show up escaped.
        Ok(real) => return refuse(format!("{} is really {real:?}; only the real path can be used", folder.display())),
        Err(_) => return refuse(format!("{} does not exist", folder.display())),
    }
    match fs::symlink_metadata(folder.join(".git")) {
        Ok(git) if git.is_dir() => Ok(()),
        _ => refuse(format!("{} is not the main folder of a Git project", folder.display())),
    }
}

/// The script has the same rule.
pub fn is_machine_id(id: &str) -> bool {
    id.len() <= 100
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
}

pub fn is_name(name: &str) -> bool {
    name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn is_plain_path(path: &str) -> bool {
    path.starts_with('/') && path.trim() == path && path.chars().all(|c| c == ' ' || c.is_ascii_graphic())
}

#[cfg(test)]
mod tests;
