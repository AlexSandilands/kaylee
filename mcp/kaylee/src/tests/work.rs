//! The tools for projects, and the hourly limits on what callers start.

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

    // Threads outside any project share the limit. What was refused does not count.
    kaylee.call("kaylee_t3_start_scratch_thread", json!({ "title": "t", "prompt": "p" })).await.unwrap();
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
    let defaults = Limits { starts: 30, messages: 60, mail_changes: 200 };
    let names = ["KAYLEE_STARTS_PER_HOUR", "KAYLEE_MESSAGES_PER_HOUR", "KAYLEE_MAIL_CHANGES_PER_HOUR"];

    assert_eq!(load(&[]).ok().unwrap(), defaults);
    // An empty one is as good as none.
    assert_eq!(load(&names.map(|name| (name, " "))).ok().unwrap(), defaults);
    let changed = load(&[(names[0], "5"), (names[1], " 200 "), (names[2], "0")]);
    assert_eq!(changed.ok().unwrap(), Limits { starts: 5, messages: 200, mail_changes: 0 });
    for name in names {
        for bad in ["ten", "-1", "1.5", "99999999999999999999"] {
            let Err(Refusal(why)) = load(&[(name, bad)]) else { panic!("{name}={bad} was taken") };
            assert_eq!(why, format!("{name} must be a whole number in range"));
        }
    }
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
