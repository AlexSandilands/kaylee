//! The tools for projects and Aboard tasks, and the hourly limits on what callers start.

use super::*;

#[tokio::test]
async fn agents_start_only_in_approved_projects_and_not_too_often() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "2")]).await;
    let start = |project: &str| {
        let arguments = json!({ "project_name": project, "title": "Fix  it; now", "prompt": "Please $(fix) it" });
        kaylee.call("kaylee_t3_start_thread", arguments)
    };

    assert!(start("elsewhere").await.unwrap_err().contains("Approved: kaylee, aboard"));
    assert!(start("../kaylee").await.is_err());
    assert!(kaylee.t3.calls().is_empty());

    let started = start("Kaylee").await.unwrap();
    assert_eq!(started["project"], "kaylee");
    let call = &kaylee.t3.calls_to("t3_thread_launch")[0];
    assert_eq!([&call["projectId"], &call["title"]], ["p-kaylee", "Fix it; now"]);
    assert!(call["message"].as_str().unwrap().ends_with("\n\nPlease $(fix) it"));

    // Threads and tasks share the limit. What was refused does not count.
    assert!(kaylee.call("kaylee_aboard_run_task", json!({ "task": "#10" })).await.is_err());
    kaylee.call("kaylee_aboard_run_task", json!({ "task": "7" })).await.unwrap();
    assert!(start("kaylee").await.unwrap_err().contains("limit of 2"));
}

#[test]
fn the_limits_are_settings_with_defaults() {
    let load = |settings: &[(&str, &str)]| {
        let env: HashMap<&str, &str> = HashMap::from([
            ("HOME", "/nowhere"),
            ("KAYLEE_PUBLIC_URL", URL),
            ("KAYLEE_AUTHKIT_URL", ISSUER),
            ("KAYLEE_OWNER_ID", OWNER),
        ])
        .into_iter()
        .chain(settings.iter().copied())
        .collect();
        Config::load(|name| env.get(name).map(|value| value.to_string())).map(|config| config.limits)
    };
    let defaults = Limits { starts: 30, messages: 60, new_tasks: 30, mail_changes: 200 };
    let names = [
        "KAYLEE_STARTS_PER_HOUR",
        "KAYLEE_MESSAGES_PER_HOUR",
        "KAYLEE_NEW_TASKS_PER_HOUR",
        "KAYLEE_MAIL_CHANGES_PER_HOUR",
    ];

    assert_eq!(load(&[]).ok().unwrap(), defaults);
    // An empty one is as good as none.
    assert_eq!(load(&names.map(|name| (name, " "))).ok().unwrap(), defaults);
    let changed = load(&[(names[0], "5"), (names[1], " 200 "), (names[2], "0"), (names[3], "7")]);
    assert_eq!(changed.ok().unwrap(), Limits { starts: 5, messages: 200, new_tasks: 0, mail_changes: 7 });
    for name in names {
        for bad in ["ten", "-1", "1.5", "99999999999999999999"] {
            let Err(Refusal(why)) = load(&[(name, bad)]) else { panic!("{name}={bad} was taken") };
            assert_eq!(why, format!("{name} must be a whole number in range"));
        }
    }
}

#[tokio::test]
async fn a_task_refused_by_one_limit_does_not_use_up_the_other() {
    let task =
        |run: bool| json!({ "project_name": "kaylee", "title": "t", "description": "d", "steps": ["s"], "run": run });
    let run = json!({ "task": "7" });

    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "1"), ("KAYLEE_NEW_TASKS_PER_HOUR", "1")]).await;
    kaylee.call("kaylee_aboard_create_task", task(false)).await.unwrap();
    let why = kaylee.call("kaylee_aboard_create_task", task(true)).await.unwrap_err();
    assert!(why.contains("limit of 1 new tasks per hour (KAYLEE_NEW_TASKS_PER_HOUR)"), "{why}");
    kaylee.call("kaylee_aboard_run_task", run).await.unwrap();

    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "0"), ("KAYLEE_NEW_TASKS_PER_HOUR", "1")]).await;
    let why = kaylee.call("kaylee_aboard_create_task", task(true)).await.unwrap_err();
    assert!(why.contains("0 per hour (KAYLEE_STARTS_PER_HOUR)"), "{why}");
    kaylee.call("kaylee_aboard_create_task", task(false)).await.unwrap();
    assert_eq!(kaylee.board.calls_to("create_task").len(), 1);
}

#[tokio::test]
async fn a_remote_caller_can_request_a_project_but_not_approve_it() {
    let kaylee = Kaylee::start(&[]).await;
    let garden = kaylee.temp.path().join("Projects/garden");
    fs::create_dir_all(garden.join(".git")).unwrap();

    kaylee.call("kaylee_projects_request", json!({ "project_name": "garden" })).await.unwrap();
    let projects = kaylee.call("kaylee_projects_list", json!({})).await.unwrap();
    assert_eq!(projects, json!({ "approved": ["kaylee", "aboard"], "requested": ["garden"] }));
    let start = json!({ "project_name": "garden", "title": "t", "prompt": "p" });
    assert!(kaylee.call("kaylee_t3_start_thread", start).await.unwrap_err().contains("not approved"));
    assert!(!kaylee.tools().await.iter().any(|tool| tool.contains("approve")));
}

#[tokio::test]
async fn auto_merge_is_never_turned_on() {
    let kaylee = Kaylee::start(&[]).await;
    for run in [false, true] {
        let task = json!({
            "project_name": "kaylee", "title": "t", "description": "d", "steps": ["s"], "run": run, "autoMerge": "on",
        });
        assert_eq!(kaylee.call("kaylee_aboard_create_task", task).await.unwrap()["task"], "#7");
    }
    let created = kaylee.board.calls_to("create_task");
    assert_eq!([&created[0]["autoMerge"], &created[1]["autoMerge"]], ["off", "off"]);
    assert_eq!([&created[0]["autopilot"], &created[1]["autopilot"]], [&Value::Null, &json!("on")]);

    let run = |task: &str| kaylee.call("kaylee_aboard_run_task", json!({ "task": task }));
    assert!(run("#8").await.unwrap_err().contains("auto-merge"));
    assert!(run("#9").await.unwrap_err().contains("not in an approved project"));
    assert!(run("#11").await.unwrap_err().contains("looks like that of another task"));
    assert!(run("#10").await.unwrap_err().contains("not in Planned"));
    assert!(kaylee.call("kaylee_aboard_get_task", json!({ "task": "#9" })).await.is_err());
    assert!(kaylee.board.calls_to("update_task").is_empty());

    run("#7").await.unwrap();
    let updated = json!({ "task": "#7", "autopilot": "on", "autoMerge": "off", "actor": "Kaylee (remote)" });
    assert_eq!(kaylee.board.calls_to("update_task"), [updated]);
}
