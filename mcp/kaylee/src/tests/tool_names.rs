//! The names of the tools: the rule in AGENTS.md, and that the script knows the same ones as the server.

use super::*;

#[test]
fn every_tool_is_named_by_the_rule() {
    // The rule is in AGENTS.md. A new area is added here and there.
    let rule = regex::Regex::new("^kaylee_(t3|projects|mail|finance|backup)_[a-z0-9]+(_[a-z0-9]+)*$").unwrap();
    for tool in tools::all_tools() {
        assert!(rule.is_match(&tool), "{tool} is not named kaylee_<area>_<action>");
    }
}

#[test]
fn the_script_and_the_server_know_the_same_old_names() {
    let listed = run_script("print(' '.join(f'{old}={new}' for new, old in kaylee.OLD_NAMES.items()), end='')", &[]);
    let mut listed: Vec<_> = listed.split(' ').map(str::to_owned).collect();
    let mut renamed: Vec<_> = RENAMED.iter().map(|(old, new)| format!("{old}={new}")).collect();
    listed.sort();
    renamed.sort();
    assert_eq!(listed, renamed);
    let tools = tools::all_tools();
    assert!(RENAMED.iter().all(|(old, new)| tools.iter().any(|tool| tool == new) && !tools.iter().any(|t| t == old)));
}

#[test]
fn the_script_knows_exactly_the_tools_there_are() {
    let listed = run_script("print(' '.join(sorted(kaylee.TOOLS)), end='')", &[]);
    assert_eq!(listed.split(' ').collect::<Vec<_>>(), tools::all_tools());

    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &[]);
    for name in ["kaylee_mail_raed", "KAYLEE_MAIL_READ", "read_mail", "", "kaylee_mail_read\n"] {
        assert!(switch_tool(&projects, "off", name).contains("there is no tool"), "{name:?}");
    }
    assert!(!projects.list.parent().unwrap().exists());
}

#[tokio::test]
async fn a_caller_gets_every_area_and_no_aboard_tools() {
    let temp = tempfile::tempdir().unwrap();
    let mut settings = mail_settings(temp.path());
    settings.push(("KAYLEE_FINANCE_SOCKET", "/nowhere/query.sock".into()));
    settings.push(("KAYLEE_BACKUP_FOLDER", "/nowhere/backups".into()));
    let settings: Vec<_> = settings.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let kaylee = Kaylee::start(&settings).await;

    let tools = kaylee.tools().await;
    assert_eq!(tools, tools::all_tools());
    for area in ["t3", "projects", "mail", "finance", "backup"] {
        assert!(tools.iter().any(|tool| tool.starts_with(&format!("kaylee_{area}_"))), "{area}");
    }
    for gone in ["create_task", "get_task", "list_tasks", "run_task"].map(|name| format!("kaylee_aboard_{name}")) {
        assert!(!tools.contains(&gone), "{gone}");
        let (_, answer) = kaylee.ask_new("tools/call", json!({ "name": gone, "arguments": {} }), &[]).await;
        assert_eq!(answer["error"]["message"], "tool not found", "{gone}: {answer}");
    }
}

/// An installation from before the Aboard tools were removed still has their settings and switches.
#[tokio::test]
async fn what_is_left_of_the_aboard_tools_does_no_harm() {
    let left = [("KAYLEE_ABOARD_URL", "https://elsewhere.example/mcp"), ("KAYLEE_NEW_TASKS_PER_HOUR", "ten")];
    let kaylee = Kaylee::start(&left).await;
    let all = kaylee.tools().await;
    let file = kaylee.projects.list.with_file_name("disabled-tools");
    let switches = "kaylee_aboard_run_task\ncreate_aboard_task\n";
    fs::write(&file, switches).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();

    assert_eq!(kaylee.tools().await, all);
    kaylee.call("kaylee_projects_list", json!({})).await.unwrap();
    assert!(switch_tool(&kaylee.projects, "off", "kaylee_mail_read").contains("now off"));
    assert!(switch_tool(&kaylee.projects, "on", "kaylee_mail_read").contains("now on"));
    assert_eq!(fs::read_to_string(&file).unwrap(), switches);
}
