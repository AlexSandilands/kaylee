//! The script that runs as root, `mcp/kaylee/kaylee`: who can change what with it, and that nothing else can
//! block it.

use super::*;

#[test]
fn only_root_can_change_something_with_the_script() {
    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &[]);
    let etc = projects.list.parent().unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    // Nothing is left behind where nothing was changed.
    assert!(switch_tool(&projects, "on", "kaylee_mail_read").contains("already on"));
    for args in [&["tool", "off", "kaylee_mail_read"][..], &["approve", "kaylee"], &["approve-machine", "b", "id"]] {
        assert!(command_line(&projects, 1000, args).contains("run it with sudo"), "{args:?}");
    }
    for args in [
        &["tool"][..],
        &["tool", "kaylee_mail_read"],
        &["tool", "maybe", "kaylee_mail_read"],
        &["approve"],
        &["approve-machine", "bridge"],
        &["approve-machine", "bridge", "id", "all"],
        &["approve-machine", "bridge", "id", "scratch", "x"],
    ] {
        assert!(command_line(&projects, 0, args).starts_with("usage"), "{args:?}");
    }
    // Everything else, the setup above all, is refused as root. As the owner it is passed on.
    for (args, runs) in [
        (&["serve"][..], "/usr/lib/kaylee/kaylee-server ['kaylee', 'serve']"),
        (&[], "/usr/lib/kaylee/kaylee-server ['kaylee']"),
        (&["setup", "rc"], "/usr/lib/kaylee/setup.sh ['setup.sh', 'setup', 'rc']"),
        (&["status"], "/usr/lib/kaylee/service.sh ['service.sh', 'status']"),
        (&["restart", "mcp"], "/usr/lib/kaylee/service.sh ['service.sh', 'restart', 'mcp']"),
        (&["remove"], "/usr/lib/kaylee/service.sh ['service.sh', 'remove']"),
        (&["unlock-mail"], "/usr/lib/kaylee/unlock-mail.sh ['unlock-mail.sh']"),
        (&["claude-mail", "Any news?"], "/usr/lib/kaylee/claude-mail.sh ['claude-mail.sh', 'Any news?']"),
        (&["finance", "check"], "/usr/lib/kaylee/finance.sh ['finance.sh', 'check']"),
    ] {
        assert!(command_line(&projects, 0, args).contains("only `approve`, `approve-machine` and `tool`"), "{args:?}");
        assert_eq!(command_line(&projects, 1000, args), format!("runs {runs}\n"));
    }
    assert!(!etc.exists());

    assert!(command_line(&projects, 0, &["approve", "kaylee"]).contains("Approved kaylee"));
    for (more, scratch) in [(&[][..], "False"), (&["scratch"], "True")] {
        let said = command_line(&projects, 0, &[&["approve-machine", "bridge", "id"], more].concat());
        assert!(said.contains("Approved bridge") && said.contains(scratch), "{said}");
    }
    assert!(switch_tool(&projects, "off", "kaylee_mail_read").contains("now off"));
    // The server can read it, whatever root's umask is, and only root can take the lock.
    assert_eq!((mode(etc), mode(&etc.join("disabled-tools")), mode(&etc.join("lock"))), (0o755, 0o644, 0o600));
}

#[test]
fn other_programs_cannot_block_the_script() {
    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &["kaylee"]);
    let etc = projects.list.parent().unwrap();
    let lock = etc.join("lock");
    let switch = |switch: &str| switch_tool(&projects, switch, "kaylee_mail_read");

    // Anyone can open these two, and so lock them.
    let open = [etc, &projects.list].map(|path| fs::File::open(path).unwrap());
    open.iter().for_each(|file| file.lock().unwrap());
    assert!(switch("off").contains("now off"));

    let other_run = fs::File::open(&lock).unwrap();
    other_run.lock().unwrap();
    assert!(switch("on").contains("already running"));
    drop(other_run);
    assert!(switch("on").contains("now on"));

    fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(switch("off").contains("only root can open"));
    fs::remove_file(&lock).unwrap();
    symlink(&projects.list, &lock).unwrap();
    assert!(switch("off").contains("cannot be opened"));
    fs::remove_file(&lock).unwrap();
    make_pipe(&lock);
    assert!(switch("off").contains("only root can open"));
    assert!(Switches::beside(&projects).names().unwrap().is_empty());
}
