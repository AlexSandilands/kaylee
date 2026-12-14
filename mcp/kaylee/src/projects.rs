//! Which projects remote callers may use.
//!
//! The approved list belongs to root, so nothing running as the owner's user can add to it. Only
//! `kaylee approve`, run with sudo, does: a separate script, `mcp/kaylee/kaylee`, which never runs this code. A
//! remote caller can only leave a request: a small file in a folder of the owner's user. All paths are
//! fixed here on purpose; no setting or environment variable can move them.

use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use crate::{Result, refuse};

const LIST: &str = "/etc/kaylee/projects";
const REQUESTS: &str = "/var/lib/kaylee/requests";
const MAX_REQUESTS: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    pub folder: PathBuf,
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

fn is_name(name: &str) -> bool {
    name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn is_plain_path(path: &str) -> bool {
    path.starts_with('/') && path.trim() == path && path.chars().all(|c| c == ' ' || c.is_ascii_graphic())
}

#[cfg(test)]
pub mod tests {
    use std::{
        fs::Permissions,
        os::unix::fs::{PermissionsExt, symlink},
        process::Command,
    };

    use super::*;

    /// Projects in a temporary folder, with the test's own user in the place of root.
    pub fn fake_projects(root: &Path, approved: &[&str]) -> Projects {
        let root = root.canonicalize().unwrap();
        fs::create_dir_all(root.join("state/requests")).unwrap();
        let projects = Projects {
            list: root.join("etc/projects"),
            requests: root.join("state/requests"),
            list_owner: fs::metadata(&root).unwrap().uid(),
        };
        for name in approved {
            let folder = root.join("code").join(name);
            fs::create_dir_all(folder.join(".git")).unwrap();
            assert_eq!(approve(&projects, name, Some(&folder), "yes"), "");
        }
        projects
    }

    /// Runs the script that root runs, on the folders of the test. What it refuses or notes, or nothing.
    /// While it asks, `swap` puts a folder in the place of the request, and then says yes.
    fn approve(projects: &Projects, name: &str, folder: Option<&Path>, answer: &str) -> String {
        let run = "
name, folder, etc, state, root, answer = sys.argv[2:]
def confirm(*shown):
    if answer == 'swap':
        os.remove(f'{state}/requests/{name}')
        os.mkdir(f'{state}/requests/{name}')
    return answer != 'no'
try:
    print(kaylee.approve(name, folder, etc=etc, state=state, root=int(root), confirm=confirm), end='')
except kaylee.Refusal as why:
    print(why)
";
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let parent = |path: &Path| text(path.parent().unwrap());
        let folder = folder.map(text).unwrap_or_default();
        let (etc, state) = (parent(&projects.list), parent(&projects.requests));
        run_script(run, &[name, &folder, &etc, &state, &projects.list_owner.to_string(), answer])
    }

    /// `sudo kaylee tool`, on the folders of the test. What it says or refuses.
    pub fn switch_tool(projects: &Projects, switch: &str, tool: &str) -> String {
        command_line(projects, 0, &["tool", switch, tool])
    }

    /// The script's command line as this user runs it, on the folders of the test. `approve` and the
    /// server are only named, not run.
    pub fn command_line(projects: &Projects, user: u32, args: &[&str]) -> String {
        let run = "
etc, root, user, *args = sys.argv[2:]
kaylee.switch_tool.__kwdefaults__.update(etc=etc, root=int(root))
kaylee.approve = lambda *args: f'approve{args}'
os.geteuid = lambda: int(user)
def execv(*args):
    print('runs', *args)
    raise SystemExit
os.execv = execv
try:
    kaylee.main(args)
except kaylee.Refusal as why:
    print(why)
";
        let etc = projects.list.parent().unwrap().to_str().unwrap();
        let (root, user) = (projects.list_owner.to_string(), user.to_string());
        run_script(run, &[&[etc, &root, &user], args].concat())
    }

    /// Python code that uses the script as the module `kaylee`. The umask is one that takes rights from
    /// others and leaves some to the group, and the alarm ends a script that hangs.
    pub fn run_script(run: &str, args: &[&str]) -> String {
        let load = "
import importlib.machinery, importlib.util, os, signal, sys
signal.alarm(20)
os.umask(0o027)
sys.dont_write_bytecode = True
loader = importlib.machinery.SourceFileLoader('kaylee', sys.argv[1])
kaylee = importlib.util.module_from_spec(importlib.util.spec_from_loader('kaylee', loader))
loader.exec_module(kaylee)
";
        let output = Command::new("/usr/bin/python3")
            .args(["-I", "-c", &format!("{load}{run}"), concat!(env!("CARGO_MANIFEST_DIR"), "/kaylee")])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// Reading one waits for a writer, unless it is opened with care.
    pub fn make_pipe(path: &Path) {
        assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
    }

    fn why<T: std::fmt::Debug>(result: Result<T>) -> String {
        result.unwrap_err().0
    }

    #[test]
    fn a_request_gives_nothing_until_it_is_approved() {
        let temp = tempfile::tempdir().unwrap();
        let projects = fake_projects(temp.path(), &["kaylee"]);
        let code = temp.path().canonicalize().unwrap().join("code");
        fs::create_dir_all(code.join("garden/.git")).unwrap();

        projects.request("garden", &code).unwrap();
        assert!(why(projects.find("garden")).contains("not approved"));
        assert_eq!(projects.requested(), ["garden"]);
        assert!(why(projects.request("garden", &code)).contains("already requested"));

        assert!(approve(&projects, "garden", None, "no").contains("nothing was changed"));
        assert!(projects.find("garden").is_err());

        assert_eq!(approve(&projects, "garden", None, "yes"), "");
        assert_eq!(projects.find("Garden").unwrap(), Project { name: "garden".into(), folder: code.join("garden") });
        assert!(projects.find("kaylee").is_ok());
        assert!(projects.requested().is_empty());
        assert!(approve(&projects, "GARDEN", Some(&code.join("garden")), "yes").contains("already approved"));
    }

    #[test]
    fn odd_requests_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let projects = fake_projects(temp.path(), &[]);
        let code = temp.path().canonicalize().unwrap().join("code");
        fs::create_dir_all(code.join("real/.git")).unwrap();
        fs::create_dir(code.join("plain")).unwrap();
        symlink(code.join("real"), code.join("link")).unwrap();

        for name in ["", "..", "../real", ".hidden", "a/b", "a b", "bell\x07", "ünïcode", "new\n", &"x".repeat(41)] {
            assert!(projects.request(name, &code).is_err(), "{name:?}");
            assert!(
                approve(&projects, name, Some(&code.join("real")), "yes").contains("a project name is"),
                "{name:?}"
            );
        }
        for name in ["missing", "plain", "link"] {
            assert!(projects.request(name, &code).is_err(), "{name}");
            assert_ne!(approve(&projects, name, Some(&code.join(name)), "yes"), "", "{name}");
        }

        // Requests written by something other than the server.
        let trick = projects.requests.join("trick");
        let asks = |text: String| {
            fs::write(&trick, text).unwrap();
            approve(&projects, "trick", None, "yes")
        };
        assert!(asks(format!("{}\n", code.join("link").display())).contains("is really"));
        assert!(asks(format!("{}/../real\n", code.join("real").display())).contains("is really"));
        assert!(asks(format!("{}\nroot /\n", code.join("real").display())).contains("plain characters"));
        assert!(asks(format!("{}\x1b[2K\n", code.join("real").display())).contains("plain characters"));
        assert!(asks("real\n".into()).contains("full path"));

        fs::remove_file(&trick).unwrap();
        symlink("/etc/hostname", &trick).unwrap();
        assert!(approve(&projects, "trick", None, "yes").contains("ordinary file"));
        fs::remove_file(&trick).unwrap();
        make_pipe(&trick);
        assert!(approve(&projects, "trick", None, "yes").contains("ordinary file"));

        // The folder with the requests could be swapped if somebody else could write the one above it.
        fs::remove_file(&trick).unwrap();
        fs::write(&trick, format!("{}\n", code.join("real").display())).unwrap();
        let state = projects.requests.parent().unwrap();
        fs::set_permissions(state, Permissions::from_mode(0o777)).unwrap();
        assert!(approve(&projects, "trick", None, "yes").contains("must belong to root"));
        fs::set_permissions(state, Permissions::from_mode(0o755)).unwrap();
        fs::rename(&projects.requests, state.join("moved")).unwrap();
        symlink(state.join("moved"), &projects.requests).unwrap();
        assert!(approve(&projects, "trick", None, "yes").contains("is not a folder"));
        assert!(approve(&projects, "trick", Some(&code.join("real")), "yes").contains("is not a folder"));
        assert!(projects.approved().unwrap().is_empty());
        assert!(state.join("moved/trick").exists());
    }

    #[test]
    fn approval_does_not_depend_on_the_request() {
        let temp = tempfile::tempdir().unwrap();
        let projects = fake_projects(temp.path(), &["kaylee"]);
        let code = temp.path().canonicalize().unwrap().join("code");
        fs::create_dir_all(code.join("garden/.git")).unwrap();

        projects.request("garden", &code).unwrap();
        assert!(approve(&projects, "garden", None, "swap").contains("could not be removed"));
        assert!(projects.find("garden").is_ok());

        // Before the server was ever set up.
        fs::remove_dir_all(projects.requests.parent().unwrap()).unwrap();
        assert!(approve(&projects, "pond", None, "yes").contains("nobody requested"));
        assert_eq!(approve(&projects, "pond", Some(&code.join("garden")), "yes"), "");
        assert!(projects.find("pond").is_ok());
    }

    #[test]
    fn a_list_others_could_have_written_is_not_used() {
        let temp = tempfile::tempdir().unwrap();
        let projects = fake_projects(temp.path(), &["kaylee"]);
        let mode = |path: &Path, mode| fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();

        let not_root = Projects { list_owner: projects.list_owner + 1, ..projects.clone() };
        assert!(not_root.find("kaylee").is_err());
        let folder = projects.find("kaylee").unwrap().folder;
        assert!(approve(&not_root, "other", Some(&folder), "yes").contains("must belong to root"));

        mode(&projects.list, 0o664);
        assert!(projects.find("kaylee").is_err());
        mode(&projects.list, 0o644);
        assert!(projects.find("kaylee").is_ok());

        let folder = projects.list.parent().unwrap();
        mode(folder, 0o777);
        assert!(projects.find("kaylee").is_err());
        mode(folder, 0o755);

        let moved = folder.join("moved");
        fs::rename(&projects.list, &moved).unwrap();
        symlink(&moved, &projects.list).unwrap();
        assert!(projects.find("kaylee").is_err());
    }

    #[test]
    fn the_script_approves_only_into_a_list_that_the_server_can_use() {
        let temp = tempfile::tempdir().unwrap();
        let projects = fake_projects(temp.path(), &["kaylee"]);
        let folder = projects.find("kaylee").unwrap().folder;
        let line = fs::read_to_string(&projects.list).unwrap();

        fs::write(&projects.list, format!("# für später\r\n\n{line}")).unwrap();
        assert_eq!(approve(&projects, "other", Some(&folder), "yes"), "");
        assert!(projects.find("kaylee").is_ok() && projects.find("other").is_ok());
        assert!(fs::read_to_string(&projects.list).unwrap().starts_with("# für später\n\nkaylee /"));

        for odd in ["kaylee\n", "kaylee  /x\n", "kaylee /x \n", "kaylee /x\r", "käylee /x\n"] {
            fs::write(&projects.list, odd).unwrap();
            assert!(projects.approved().is_err(), "{odd:?}");
            assert!(approve(&projects, "third", Some(&folder), "yes").contains("neither an entry"), "{odd:?}");
        }
        fs::write(&projects.list, b"# f\xfcr\n").unwrap();
        assert!(approve(&projects, "third", Some(&folder), "yes").contains("not valid UTF-8"));
    }

    #[test]
    fn a_folder_swapped_after_approval_is_not_used() {
        let temp = tempfile::tempdir().unwrap();
        let projects = fake_projects(temp.path(), &["kaylee", "other"]);
        let folder = projects.find("kaylee").unwrap().folder;
        fs::rename(&folder, folder.with_extension("old")).unwrap();
        symlink(folder.with_file_name("other"), &folder).unwrap();
        assert!(why(projects.find("kaylee")).contains("is really"));
    }
}
