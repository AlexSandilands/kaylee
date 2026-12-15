//! Tools that the owner switched off, for every client.

use super::*;

#[tokio::test]
async fn a_tool_is_off_for_every_client_until_it_is_on_again() {
    let kaylee = Kaylee::start(&[]).await;
    let all = kaylee.tools().await;
    let start = json!({ "project_name": "kaylee", "title": "t", "prompt": "p" });
    let switch = |switch: &str, tool: &str| switch_tool(&kaylee.projects, switch, tool);

    assert!(switch("off", "kaylee_t3_start_thread").contains("now off"));
    assert!(switch("off", "kaylee_t3_start_thread").contains("already off"));
    assert!(switch("off", "kaylee_mail_list").contains("now off"));
    let without: Vec<_> = all.iter().filter(|name| *name != "kaylee_t3_start_thread").cloned().collect();
    assert_eq!(kaylee.tools().await, without);
    assert!(kaylee.call("kaylee_t3_start_thread", start.clone()).await.unwrap_err().contains("switched this tool off"));
    assert!(kaylee.t3.calls().is_empty());
    kaylee.call("kaylee_projects_list", json!({})).await.unwrap();

    // The mail-only server, in one long session.
    let config = MailConfig { port: 1, username: "owner".into(), password: "x".into(), certificate: "/nowhere".into() };
    let mail = tools::Kaylee::only_mail(Mail::new(config), Switches::beside(&kaylee.projects));
    let (here, there) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move { mail.serve(there).await.unwrap().waiting().await });
    let client = ().serve(here).await.unwrap();
    let names = async || client.list_all_tools().await.unwrap().into_iter().map(|tool| tool.name).collect::<Vec<_>>();
    assert_eq!(names().await, ["kaylee_mail_list_mailboxes", "kaylee_mail_read", "kaylee_mail_search"]);
    let refused = client.call_tool(CallToolRequestParams::new("kaylee_mail_list")).await.unwrap();
    assert!(serde_json::to_string(&refused).unwrap().contains("switched this tool off"));
    assert!(switch("on", "kaylee_mail_list").contains("now on"));
    assert_eq!(names().await.len(), 4);

    // There too, the name a tool had before counts in the file, and cannot be called.
    let file = kaylee.projects.list.with_file_name("disabled-tools");
    let before = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{before}read_mail\n")).unwrap();
    assert_eq!(names().await, ["kaylee_mail_list", "kaylee_mail_list_mailboxes", "kaylee_mail_search"]);
    let refused = client.call_tool(CallToolRequestParams::new("kaylee_mail_read")).await.unwrap();
    assert!(serde_json::to_string(&refused).unwrap().contains("switched this tool off"));
    assert!(switch("on", "kaylee_mail_read").contains("now on"));
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    assert!(client.call_tool(CallToolRequestParams::new("read_mail")).await.is_err());

    assert!(switch("on", "kaylee_t3_start_thread").contains("now on"));
    assert!(switch("on", "kaylee_t3_start_thread").contains("already on"));
    assert_eq!(kaylee.tools().await, all);
    kaylee.call("kaylee_t3_start_thread", start).await.unwrap();
}

#[tokio::test]
async fn a_list_of_switches_that_cannot_be_trusted_turns_everything_off() {
    let kaylee = Kaylee::start(&[]).await;
    let all = kaylee.tools().await;
    let folder = kaylee.projects.list.parent().unwrap();
    let file = folder.join("disabled-tools");
    let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    let all_off = async |what: &str| {
        assert!(kaylee.tools().await.is_empty(), "{what}");
        let why = kaylee.call("kaylee_projects_list", json!({})).await.unwrap_err();
        assert!(why.contains("every tool is off"), "{what}: {why}");
        let before = fs::read(&file).ok();
        assert!(!switch_tool(&kaylee.projects, "off", "kaylee_mail_read").contains("now off"), "{what}");
        assert_eq!(fs::read(&file).ok(), before, "{what}");
    };

    // Comments, and tools that are gone, do no harm.
    assert!(!file.exists());
    fs::write(&file, "# why\n\nsome_old_tool\n").unwrap();
    mode(&file, 0o644);
    assert_eq!(kaylee.tools().await, all);
    assert!(switch_tool(&kaylee.projects, "off", "kaylee_mail_read").contains("now off"));
    assert!(switch_tool(&kaylee.projects, "on", "kaylee_mail_read").contains("now on"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "# why\n\nsome_old_tool\n");

    for text in [
        "kaylee_mail_read, kaylee_mail_list\n",
        "Kaylee_Mail_Read\n",
        " kaylee_mail_read\n",
        "\x1c\n",
        "kaylee_mail_read\rkaylee_mail_list\n",
        "kaylee_mail_read\r",
    ] {
        fs::write(&file, text).unwrap();
        all_off(text).await;
    }
    fs::write(&file, b"# f\xfcr\n").unwrap();
    all_off("not UTF-8").await;
    fs::write(&file, "# für später\r\nkaylee_mail_read\r\n").unwrap();
    assert_eq!(kaylee.tools().await, all);
    assert!(switch_tool(&kaylee.projects, "off", "kaylee_mail_read").contains("already off"));
    assert!(switch_tool(&kaylee.projects, "on", "kaylee_mail_read").contains("now on"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "# für später\n");
    mode(&file, 0o664);
    all_off("file others can write").await;
    mode(&file, 0o000);
    assert!(kaylee.tools().await.is_empty());
    // The server would be somebody else than the owner of these.
    mode(&file, 0o600);
    assert!(switch_tool(&kaylee.projects, "on", "kaylee_mail_read").contains("server cannot read"));
    mode(&file, 0o644);
    mode(folder, 0o700);
    assert!(switch_tool(&kaylee.projects, "off", "kaylee_mail_read").contains("server cannot read"));
    mode(folder, 0o755);

    let moved = folder.join("moved");
    fs::rename(&file, &moved).unwrap();
    symlink(&moved, &file).unwrap();
    all_off("link").await;
    fs::remove_file(&moved).unwrap();
    all_off("link to nothing").await;
    fs::remove_file(&file).unwrap();
    assert_eq!(kaylee.tools().await, all);

    // The folder counts too when there is no file in it.
    mode(folder, 0o777);
    all_off("folder others can write").await;
    mode(folder, 0o755);
    let real = folder.with_file_name("real");
    fs::rename(folder, &real).unwrap();
    assert_eq!(kaylee.tools().await, all);
    symlink(&real, folder).unwrap();
    all_off("folder is a link").await;
    fs::remove_dir_all(&real).unwrap();
    assert!(kaylee.tools().await.is_empty());
}

#[test]
fn a_pipe_in_the_place_of_the_file_does_not_hang_the_server() {
    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &["kaylee"]);
    make_pipe(&projects.list.with_file_name("disabled-tools"));
    let (done, result) = std::sync::mpsc::channel();
    // In a thread of its own, as one that hangs cannot be stopped.
    std::thread::spawn(move || done.send(Switches::beside(&projects).names()));
    assert!(result.recv_timeout(Duration::from_secs(10)).unwrap().is_err());
}

#[test]
fn the_mail_only_server_reads_the_real_file() {
    let config = MailConfig { port: 1, username: "owner".into(), password: "x".into(), certificate: "/nowhere".into() };
    let switches = tools::mail_server(Mail::new(config)).switches;
    assert_eq!(switches, Switches { file: "/etc/kaylee/disabled-tools".into(), owner: 0 });
}

#[tokio::test]
async fn a_tool_that_was_off_by_its_old_name_stays_off() {
    let kaylee = Kaylee::start(&[]).await;
    let all = kaylee.tools().await;
    let file = kaylee.projects.list.with_file_name("disabled-tools");
    let write = |text: &str| {
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    };
    let switch = |switch: &str, tool: &str| switch_tool(&kaylee.projects, switch, tool);

    for (old, new) in RENAMED {
        write(&format!("{old}\n"));
        let without: Vec<_> = all.iter().filter(|name| *name != new).cloned().collect();
        assert_eq!(kaylee.tools().await, without, "{old}");
        assert!(Switches::beside(&kaylee.projects).read().check(new).is_err(), "{old}");
    }

    write("# why\nstart_t3_thread\nlist_projects\n");
    let start = json!({ "project_name": "kaylee", "title": "t", "prompt": "p" });
    let refused = kaylee.call("kaylee_t3_start_thread", start.clone()).await.unwrap_err();
    assert!(refused.contains("switched this tool off"), "{refused}");
    assert!(kaylee.t3.calls().is_empty());

    // It is off already, and the script says so. Switching it on clears both names, and nothing else.
    assert!(switch("off", "kaylee_t3_start_thread").contains("already off"));
    write("# why\nstart_t3_thread\nlist_projects\nkaylee_t3_start_thread\n");
    assert!(switch("on", "kaylee_t3_start_thread").contains("now on"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "# why\nlist_projects\n");
    assert!(switch("on", "kaylee_projects_list").contains("now on"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "# why\n");
    assert_eq!(kaylee.tools().await, all);
    kaylee.call("kaylee_t3_start_thread", start).await.unwrap();
}

#[tokio::test]
async fn a_mail_change_tool_that_is_off_is_not_listed_and_refused() {
    let temp = tempfile::tempdir().unwrap();
    let settings = mail_settings(temp.path());
    let settings: Vec<_> = settings.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let kaylee = Kaylee::start(&settings).await;
    assert!(kaylee.tools().await.contains(&"kaylee_mail_archive".to_owned()));

    assert!(switch_tool(&kaylee.projects, "off", "kaylee_mail_archive").contains("now off"));
    let tools = kaylee.tools().await;
    assert!(!tools.contains(&"kaylee_mail_archive".to_owned()) && tools.contains(&"kaylee_mail_move".to_owned()));
    let why = kaylee.call("kaylee_mail_archive", json!({ "message_ids": ["1.1:INBOX"] })).await.unwrap_err();
    assert!(why.contains("switched this tool off"), "{why}");
}

#[tokio::test]
async fn the_mail_only_server_has_no_tool_that_changes_mail() {
    let temp = tempfile::tempdir().unwrap();
    let config = MailConfig { port: 1, username: "owner".into(), password: "x".into(), certificate: "/nowhere".into() };
    let projects = fake_projects(temp.path(), &[]);
    let mail = tools::Kaylee::only_mail(Mail::new(config), Switches::beside(&projects));
    let (here, there) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move { mail.serve(there).await.unwrap().waiting().await });
    let client = ().serve(here).await.unwrap();

    let names: Vec<_> = client.list_all_tools().await.unwrap().into_iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["kaylee_mail_list", "kaylee_mail_list_mailboxes", "kaylee_mail_read", "kaylee_mail_search"]);
    let arguments = json!({ "message_ids": ["1.1:INBOX"] }).as_object().unwrap().clone();
    let call = CallToolRequestParams::new("kaylee_mail_archive").with_arguments(arguments);
    assert!(client.call_tool(call).await.is_err());
    let instructions = client.peer_info().unwrap().instructions.clone().unwrap();
    assert!(instructions.contains("read-only") && !instructions.contains("Archive"), "{instructions}");
}
