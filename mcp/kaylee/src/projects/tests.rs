//! Approving projects and machines with the root script, and how the server reads what it wrote.

use std::{
    fs::Permissions,
    os::unix::fs::{PermissionsExt, symlink},
};

use super::*;
use crate::tests::fixtures::{approve, approve_machine, fake_projects, make_pipe, run_script};

/// T3's id for another machine.
const BRIDGE: &str = "291830e0-c85c-4b9b-be22-95f586487e55";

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
        assert!(approve(&projects, name, Some(&code.join("real")), "yes").contains("a project name is"), "{name:?}");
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

#[test]
fn a_machine_is_approved_by_its_id_and_scratch_threads_on_their_own() {
    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &["kaylee"]);
    let file = projects.list.with_file_name("machines");
    let machine = |scratch| Machine { name: "bridge".into(), id: BRIDGE.into(), scratch };
    assert!(projects.machines().unwrap().is_empty());
    assert!(why(projects.machine("bridge")).contains("Approved: none yet"));

    assert!(approve_machine(&projects, "bridge", BRIDGE, false, "no").contains("nothing was changed"));
    assert!(!file.exists());
    assert_eq!(approve_machine(&projects, "bridge", BRIDGE, false, "yes"), "");
    assert_eq!(projects.machine(" Bridge ").unwrap(), machine(false));
    for other in [BRIDGE, "bridge2", "", "bridge/x"] {
        assert!(why(projects.machine(other)).contains("not approved. Approved: bridge."), "{other}");
    }

    // One approval does not become another: not of the same name, and not of the same machine.
    for (name, id, said) in [
        ("bridge", BRIDGE, "already approved"),
        ("BRIDGE", BRIDGE, "take that line out first"),
        ("bridge", "another-id", "take that line out first"),
        ("bridge2", BRIDGE, "take that line out first"),
    ] {
        assert!(approve_machine(&projects, name, id, false, "yes").contains(said), "{name} {id}");
    }
    assert_eq!(projects.machines().unwrap(), [machine(false)]);

    fs::write(&file, format!("# mine\n\nbridge {BRIDGE}\n")).unwrap();
    assert_eq!(approve_machine(&projects, "laptop", "id:2", true, "yes"), "");
    assert_eq!(approve_machine(&projects, "bridge", BRIDGE, true, "yes"), "");
    assert!(approve_machine(&projects, "bridge", BRIDGE, false, "yes").contains("already approved"));
    assert!(approve_machine(&projects, "bridge", BRIDGE, true, "yes").contains("already approved"));
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("# mine\n\nlaptop id:2 scratch\nbridge {BRIDGE} scratch\n"));
    assert_eq!(projects.machine("bridge").unwrap(), machine(true));
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o644);
    assert!(projects.find("kaylee").is_ok());

    // It asks for the machine's name and nothing else will do.
    for (typed, same) in [("bridge", "True"), ("yes", "False"), ("", "False")] {
        let run = "import io
sys.stdin = io.StringIO(sys.argv[2] + chr(10))
print(kaylee.ask_machine('bridge', 'id', False))";
        let shown = run_script(run, &[typed]);
        assert!(shown.contains("EVERY project") && shown.contains("added later"), "{shown}");
        assert!(shown.contains("outside any project: not allowed") && shown.trim().ends_with(same), "{shown}");
    }
}

#[test]
fn odd_machines_are_refused_by_the_script_and_the_server() {
    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &["kaylee"]);
    let file = projects.list.with_file_name("machines");
    for name in ["", "..", "a/b", "a b", "bell\x07", "ünïcode", "new\n", &"x".repeat(41)] {
        assert!(approve_machine(&projects, name, BRIDGE, false, "yes").contains("a machine name is"), "{name:?}");
    }
    for id in ["", "-x", "a b", "a/b", "id\n", "$(id)", &"x".repeat(101)] {
        assert!(approve_machine(&projects, "bridge", id, false, "yes").contains("not the id of"), "{id:?}");
        assert!(!is_machine_id(id), "{id:?}");
    }
    assert!(!file.exists());

    for odd in ["bridge\n", "bridge  id\n", "bridge id \n", "bridge id all\n", "bridge id scratch x\n", "/ id\n"] {
        fs::write(&file, odd).unwrap();
        assert!(why(projects.machines()).contains("is not used"), "{odd:?}");
        assert!(approve_machine(&projects, "laptop", "id", false, "yes").contains("neither an entry"), "{odd:?}");
    }
    for twice in ["bridge id\nBridge id-2\n", "bridge id\nlaptop id\n", "bridge id\nbridge id scratch\n"] {
        fs::write(&file, twice).unwrap();
        assert!(why(projects.machine("bridge")).contains("twice"), "{twice:?}");
    }

    // Nor a file that others could have written, or that is somewhere else.
    let unsafe_file = |said: &str| {
        assert!(projects.machines().is_err(), "{said}");
        assert!(approve_machine(&projects, "laptop", "id-2", false, "yes").contains("must belong to root"), "{said}");
        assert!(projects.find("kaylee").is_ok(), "{said}");
    };
    fs::write(&file, "bridge id\n").unwrap();
    assert!(projects.machines().is_ok());
    fs::set_permissions(&file, Permissions::from_mode(0o664)).unwrap();
    unsafe_file("the group can write it");
    fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
    fs::rename(&file, file.with_extension("moved")).unwrap();
    symlink(file.with_extension("moved"), &file).unwrap();
    unsafe_file("a link");
    fs::remove_file(&file).unwrap();
    make_pipe(&file);
    unsafe_file("a pipe");
    let not_root = Projects { list_owner: projects.list_owner + 1, ..projects.clone() };
    assert!(not_root.machines().is_err());
    assert!(approve_machine(&not_root, "laptop", "id-2", false, "yes").contains("must belong to root"));
}
