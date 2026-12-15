//! Approved projects in a temporary folder, and the root script, `mcp/kaylee/kaylee`, run on it as Python code with
//! the test's own user in the place of root.

use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::Command,
};

use crate::projects::Projects;

/// Mail settings with files of the test's own, so that the server offers the mail tools. Calls that reach mail fail.
pub fn mail_settings(folder: &Path) -> Vec<(&'static str, String)> {
    let file = |name: &str| {
        let path = folder.join(name);
        fs::write(&path, "x").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path.display().to_string()
    };
    vec![
        ("KAYLEE_MAIL_USERNAME", "owner".into()),
        ("KAYLEE_MAIL_PASSWORD_FILE", file("password")),
        ("KAYLEE_MAIL_CERT_FILE", file("cert.pem")),
    ]
}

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
pub fn approve(projects: &Projects, name: &str, folder: Option<&Path>, answer: &str) -> String {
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

/// `sudo kaylee approve-machine`, on the folders of the test. What it refuses, or nothing.
pub fn approve_machine(projects: &Projects, name: &str, id: &str, scratch: bool, answer: &str) -> String {
    let run = "
name, id, scratch, etc, root, answer = sys.argv[2:]
try:
    kaylee.approve_machine(name, id, scratch == 'true', etc=etc, root=int(root), confirm=lambda *shown: answer == 'yes')
except kaylee.Refusal as why:
    print(why)
";
    let etc = projects.list.parent().unwrap().to_str().unwrap();
    run_script(run, &[name, id, &scratch.to_string(), etc, &projects.list_owner.to_string(), answer])
}

/// `sudo kaylee tool`, on the folders of the test. What it says or refuses.
pub fn switch_tool(projects: &Projects, switch: &str, tool: &str) -> String {
    command_line(projects, 0, &["tool", switch, tool])
}

/// The script's command line as this user runs it, on the folders of the test. The approvals and the
/// server are only named, not run.
pub fn command_line(projects: &Projects, user: u32, args: &[&str]) -> String {
    let run = "
etc, root, user, *args = sys.argv[2:]
kaylee.switch_tool.__kwdefaults__.update(etc=etc, root=int(root))
kaylee.approve = lambda *args: f'approve{args}'
kaylee.approve_machine = lambda *args, scratch: f'approve_machine{args} {scratch}'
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
