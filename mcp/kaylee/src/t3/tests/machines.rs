//! The T3 tools on another machine that the owner approved, and only there.

use super::*;

#[tokio::test]
async fn every_t3_tool_works_on_another_machine_and_only_there() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "50")]).await;
    let (t3, there) = (&kaylee.t3, kaylee.t3.there());
    assert_eq!(approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes"), "");
    let call = async |tool: &str, arguments: Value| {
        kaylee.call(tool, arguments.clone()).await.unwrap_or_else(|why| panic!("{tool} {arguments}: {why}"))
    };

    // Both machines have a thread with this id.
    let tools: Vec<_> = thread_tools("bridge/thread-1").into_iter().chain(other_tools_there()).collect();
    for (tool, arguments) in tools {
        let result = call(tool, arguments).await;
        let said = result.to_string();
        assert!(said.contains("bridge/") || result["machine"] == "bridge", "{tool}: {said}");
        assert!(result.get("thread_id").is_none_or(|id| id.as_str().unwrap().starts_with("bridge/")), "{tool}");
    }
    let thread = call("kaylee_t3_get_thread", json!({ "thread_id": "Bridge/thread-1" })).await;
    assert_eq!(
        [&thread["thread_id"], &thread["machine"], &thread["project"], &thread["title"], &thread["last_reply"]],
        ["bridge/thread-1", "bridge", "garden", "There", "Done."]
    );

    // A start, in each of the three places. The result's id finds it again.
    let start = json!({ "machine": "bridge", "project_name": "Garden", "title": "t", "prompt": "p" });
    let mut checkout = start.clone();
    checkout["worktree"] = false.into();
    let mut worktree = start.clone();
    worktree["worktree"] = true.into();
    for (tool, arguments, project, mode) in [
        ("kaylee_t3_start_thread", &worktree, json!("garden"), "full-access"),
        ("kaylee_t3_start_thread", &start, json!("garden"), "auto"),
        ("kaylee_t3_start_thread", &checkout, json!("garden"), "auto"),
        ("kaylee_t3_start_scratch_thread", &start, Value::Null, "auto"),
    ] {
        let started = call(tool, arguments.clone()).await;
        assert_eq!([&started["machine"], &started["permission_mode"]], ["bridge", mode]);
        assert_eq!(started["project"], project);
        let sent = there.calls_to("t3_thread_launch").pop().unwrap();
        let (id, scratch) =
            if project.is_null() { (Value::Null, json!(true)) } else { (json!("b-garden"), Value::Null) };
        assert_eq!([&sent["projectId"], &sent["scratch"]], [&id, &scratch]);
        let thread = call("kaylee_t3_get_thread", json!({ "thread_id": started["thread_id"] })).await;
        assert_eq!([&thread["project"], &thread["machine"]], [&project, &json!("bridge")]);
    }

    // What takes more calls to find out: questions, cards, long and earlier replies, and errors.
    let one = json!({ "thread_id": "bridge/thread-1" });
    there.add("thread-1", "b-garden", json!({ "pendingRequestCount": 1, "pendingQuestionRequestIds": ["request-1"] }));
    there.lock().questions = json!([{ "id": "q", "header": "h", "question": "Which?", "options": [] }]);
    assert_eq!(call("kaylee_t3_get_thread", one.clone()).await["questions"][0]["question"], "Which?");
    let sent = call("kaylee_t3_send_message", json!({ "thread_id": "bridge/thread-1", "message": "This" })).await;
    assert_eq!([&sent["thread_id"], &sent["answered"]], [&json!("bridge/thread-1"), &json!(["Which?"])]);
    there.add("thread-1", "b-garden", json!({ "status": "failed" }));
    let mut long = message("agent", "assistant_message", "x");
    long["nextTextOffset"] = 1.into();
    let error = json!({ "type": "error", "runId": "run-1", "text": "No quota" });
    there.set_items("thread-1", &[message("user", "user_message", "Go"), long, Value::Null, error]);
    let thread = call("kaylee_t3_get_thread", one).await;
    assert!(thread["last_reply"].as_str().unwrap().starts_with("xyyy"), "{thread}");

    // Every single call named the other machine, so nothing happened on the host. Only the list of links, which
    // a start reads for the link's access, is the host's own.
    for (tool, arguments) in t3.calls().into_iter().filter(|(tool, _)| tool != "t3_environment_links") {
        assert_eq!(arguments["environmentId"], BRIDGE, "{tool}");
    }
    assert!(t3.lock().done.is_empty());
    assert!(there.changes().len() >= 8);
}

#[tokio::test]
async fn without_a_machine_everything_stays_on_the_host() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "50")]).await;
    approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes");
    let file = kaylee.projects.list.with_file_name("machines");
    // A list of machines that cannot be used stops nothing here.
    for text in [format!("bridge {BRIDGE} scratch\n"), "nonsense\n".into()] {
        fs::write(&file, text).unwrap();
        for (tool, mut arguments) in thread_tools("thread-1").into_iter().chain(other_tools()) {
            for machine in [None, Some("")] {
                if let Some(machine) = machine {
                    arguments["machine"] = machine.into();
                }
                let result = kaylee.call(tool, arguments.clone()).await.unwrap();
                assert!(result.get("machine").is_none() && !result.to_string().contains("bridge"), "{tool}: {result}");
            }
        }
    }
    assert!(
        kaylee
            .t3
            .calls()
            .iter()
            .all(|(tool, arguments)| { tool != "t3_environment_links" && arguments.get("environmentId").is_none() })
    );
    assert!(kaylee.t3.there().calls().is_empty());
}

#[tokio::test]
async fn nothing_on_a_machine_that_is_not_approved_can_be_used() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, projects) = (&kaylee.t3, &kaylee.projects);
    let all_refuse = async |machine: &str, why: &str| {
        for (tool, arguments) in thread_tools(&format!("{machine}/thread-1")) {
            let said = kaylee.call(tool, arguments).await.unwrap_err();
            assert!(said.contains(why) || said.contains("not a thread id"), "{tool} {machine}: {said}");
        }
        for (tool, mut arguments) in other_tools_there() {
            arguments["machine"] = machine.into();
            let said = kaylee.call(tool, arguments).await.unwrap_err();
            assert!(said.contains(why), "{tool} {machine}: {said}");
        }
    };
    // T3 is linked to it, which is not enough.
    all_refuse("bridge", "not approved. Approved: none yet").await;
    approve_machine(projects, "bridge", BRIDGE, false, "yes");
    for machine in ["laptop", "engine", BRIDGE, "Bridge2", "bridge/x", "../bridge", "--help"] {
        all_refuse(machine, "not approved. Approved: bridge.").await;
    }
    for id in ["bridge/", "/thread-1", "bridge//thread-1", "bridge/bridge/thread-1", "bridge/../thread-1", "bridge/a b"]
    {
        for (tool, arguments) in thread_tools(id) {
            assert!(kaylee.call(tool, arguments).await.unwrap_err().contains("not a thread id"), "{tool} {id}");
        }
    }
    assert!(t3.calls().is_empty());

    // Another machine in the place of the approved one: T3 has no link to the id that root's list has.
    fs::write(projects.list.with_file_name("machines"), "bridge another-id scratch\n").unwrap();
    all_refuse("bridge", "not linked to the machine that was approved as bridge").await;
    assert!(t3.there().calls().is_empty());
}

#[tokio::test]
async fn threads_outside_a_project_there_need_an_approval_of_their_own() {
    let kaylee = Kaylee::start(&[]).await;
    let there = kaylee.t3.there();
    approve_machine(&kaylee.projects, "bridge", BRIDGE, false, "yes");
    let list = async |more: Value| {
        let mut arguments = json!({ "machine": "bridge" });
        arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        kaylee.call("kaylee_t3_list_threads", arguments).await
    };
    let search = async || {
        let found = kaylee.call("kaylee_t3_search_threads", json!({ "machine": "bridge", "query": "title" })).await;
        ids(&found.unwrap(), "matches")
    };
    let machines = async || kaylee.call("kaylee_projects_list", json!({})).await.unwrap()["other_machines"][0].clone();

    for refused in [
        list(json!({})).await,
        kaylee
            .call("kaylee_t3_start_scratch_thread", json!({ "machine": "bridge", "title": "t", "prompt": "p" }))
            .await,
    ] {
        let why = refused.unwrap_err();
        assert!(why.contains("not approved on bridge") && why.contains("kaylee projects"), "{why}");
    }
    for (tool, arguments) in thread_tools("bridge/scratch-mcp") {
        assert!(kaylee.call(tool, arguments).await.unwrap_err().starts_with("no such thread"), "{tool}");
    }
    // Nor is either of the two folders for them a project.
    for tool in ["kaylee_t3_list_threads", "kaylee_t3_start_thread", "kaylee_t3_search_threads"] {
        let arguments =
            json!({ "machine": "bridge", "project_name": "scratch", "title": "t", "prompt": "p", "query": "title" });
        let why = kaylee.call(tool, arguments).await.unwrap_err();
        assert!(why.ends_with("no project with that name. It has: garden, kaylee, twin, Twin"), "{tool}: {why}");
    }
    assert_eq!(search().await, ["bridge/same-name", "bridge/thread-1"]);
    assert!(there.calls_to("t3_thread_search").iter().all(|call| !call["projectId"].to_string().contains("scratch")));
    let machine = machines().await;
    assert_eq!(
        machine,
        json!({
            "machine": "bridge", "answers": true, "scratch_threads_allowed": false,
            "projects": ["garden", "kaylee", "twin", "Twin"],
        })
    );
    assert!(there.changes().is_empty());

    // With it, the rule for which of them show is the same as on the host.
    approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes");
    assert_eq!(ids(&list(json!({})).await.unwrap(), "threads"), ["bridge/scratch-mcp"]);
    assert_eq!(search().await, ["bridge/same-name", "bridge/scratch-mcp", "bridge/thread-1"]);
    assert_eq!(machines().await["scratch_threads_allowed"], true);
    for hidden in ["scratch-app", "thread:import:0a1b", "handed-over", "other-scratch", "no-such-thread"] {
        for (tool, arguments) in thread_tools(&format!("bridge/{hidden}")) {
            assert!(kaylee.call(tool, arguments).await.unwrap_err().starts_with("no such thread"), "{tool} {hidden}");
        }
    }
    assert!(there.changes().is_empty());

    // A project goes by its folder there. The one with a name from the host is another one.
    assert_eq!(ids(&list(json!({ "project_name": "kaylee" })).await.unwrap(), "threads"), ["bridge/same-name"]);
    assert!(list(json!({ "project_name": "aboard" })).await.unwrap_err().contains("no project with that name"));
    let why = list(json!({ "project_name": "twin" })).await.unwrap_err();
    assert!(why.contains("several projects") && why.contains("/srv/twin, /home/box/Twin"), "{why}");
}

#[tokio::test]
async fn a_machine_that_cannot_be_used_is_named_with_the_reason() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "50")]).await;
    let t3 = &kaylee.t3;
    approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes");
    let tools = || thread_tools("bridge/thread-1").into_iter().chain(other_tools_there());
    let plain = |why: &str| {
        let leaks = ["100.64", "environment_link", "no such thread", "revoked", "capability_denied"];
        assert!(!leaks.iter().any(|leak| why.contains(leak)), "{why}");
    };
    let broken = |t3: &FakeT3, what: &str| match what {
        "links are off" => t3.lock().links = None,
        "not linked" => t3.lock().links = Some(Vec::new()),
        "does not fit" => t3.link("reachable", "It answered at https://100.64.0.9 in another version.".into()),
        status => t3.link(status, Value::Null),
    };
    for (what, said) in [
        ("links are off", "does not give its links"),
        ("not linked", "Only the owner can link it"),
        ("expired", "has expired. Only the owner can link it again"),
        ("unreachable", "bridge does not answer. It may be off"),
        ("does not fit", "up to date on both"),
    ] {
        broken(t3, what);
        for (tool, arguments) in tools() {
            let why = kaylee.call(tool, arguments).await.unwrap_err();
            assert!(why.contains(said), "{what}, {tool}: {why}");
            plain(&why);
        }
        // The projects on the host still show.
        let list = kaylee.call("kaylee_projects_list", json!({})).await.unwrap();
        assert_eq!(list["approved"], json!(["kaylee", "aboard"]));
        let machine = &list["other_machines"][0];
        assert_eq!([&machine["answers"], &machine["projects"]], [&json!(false), &json!([])]);
        assert!(machine["problem"].as_str().unwrap().contains(said), "{machine}");
        // And the host goes on.
        kaylee.call("kaylee_t3_list_threads", json!({ "project_name": "kaylee" })).await.unwrap();
    }
    assert!(t3.there().changes().is_empty());
}

#[tokio::test]
async fn a_refusal_from_another_machine_keeps_only_what_the_caller_can_use() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "50")]).await;
    let there = kaylee.t3.there();
    approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes");
    let [_, (send, message), (stop, thread), ..] = thread_tools("bridge/thread-1");
    let [(start, new), ..] = other_tools_there();
    for (t3_tool, code, words, tool, arguments, said) in [
        (
            "t3_thread_launch",
            "invalid_request",
            "No branch main.",
            start,
            &new,
            "T3 on bridge refused: No branch main.",
        ),
        ("t3_thread_send", "thread_not_sendable", "It asks.", send, &message, "T3 on bridge refused: It asks."),
        ("t3_thread_launch", "runtime_mode_escalation_denied", "SECRET", start, &new, "does not allow that"),
        ("t3_thread_interrupt", "capability_denied", "SECRET", stop, &thread, "does not allow that"),
        ("t3_thread_interrupt", "orchestration_error", "SECRET", stop, &thread, "or the connection to it broke off"),
        // It is there, so this is not the same as no such thread.
        ("t3_thread_read", "orchestration_error", "SECRET", stop, &thread, "or the connection to it broke off"),
    ] {
        there.lock().no = Some((t3_tool, code, words));
        let why = kaylee.call(tool, arguments.clone()).await.unwrap_err();
        assert!(why.contains(said) && !why.contains("SECRET") && !why.contains("no such thread"), "{code}: {why}");
        assert_eq!(why.contains("nothing was done, check"), t3_tool != "t3_thread_read", "{why}");
    }
}

#[tokio::test]
async fn a_lost_answer_does_not_start_or_send_twice_on_another_machine() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "50")]).await;
    let (t3, there) = (&kaylee.t3, kaylee.t3.there());
    approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes");
    let [(start, new), ..] = other_tools_there();
    let [_, (send, message), _, (settle, thread)] = thread_tools("bridge/thread-1");

    let before = there.lock().threads.len();
    t3.lock().lose = ("t3_thread_launch".into(), 1);
    let started = kaylee.call(start, new.clone()).await.unwrap();
    assert_eq!(there.lock().threads.len(), before + 1);
    assert!(started["thread_id"].as_str().unwrap().starts_with("bridge/"));
    t3.lock().lose = ("t3_thread_send".into(), 1);
    kaylee.call(send, message.clone()).await.unwrap();
    for tool in ["t3_thread_launch", "t3_thread_send"] {
        let calls = there.calls_to(tool);
        assert!(calls.len() == 2 && calls[0] == calls[1], "{calls:?}");
    }

    // Still no answer, although the machine is there.
    t3.lock().lose = ("t3_thread_launch".into(), 2);
    let why = kaylee.call(start, new).await.unwrap_err();
    assert!(why.contains("may have been done") && why.contains("kaylee_t3_list_threads with machine bridge"), "{why}");
    t3.lock().lose = ("t3_thread_organize".into(), 1);
    let why = kaylee.call(settle, thread.clone()).await.unwrap_err();
    assert!(why.contains("may have been done"), "{why}");
    assert_eq!(there.calls_to("t3_thread_organize").len(), 1);

    // It goes off in the middle. What was asked may have been done just before.
    t3.lock().off_after = "t3_thread_organize".into();
    t3.lock().lose = ("t3_thread_organize".into(), 1);
    let why = kaylee.call(settle, thread).await.unwrap_err();
    assert!(why.contains("bridge does not answer") && why.contains("may have been done all the same"), "{why}");
    assert!(why.contains("check kaylee_t3_get_thread"), "{why}");
}

#[tokio::test]
async fn the_owner_sees_the_links_and_how_they_are() {
    let kaylee = Kaylee::start(&[]).await;
    let t3 = &kaylee.t3;
    let links = async || show_links(&t3.url, &t3.home, &kaylee.projects.machines().unwrap()).await;
    let mut odd = t3.lock().links.clone().unwrap()[0].clone();
    odd["label"] = "\u{1b}[2K; rm -rf ~ $(x)".into();
    odd["environmentId"] = "id-2".into();
    let mut worse = odd.clone();
    worse["label"] = "***".into();
    worse["environmentId"] = "$(reboot)".into();
    t3.lock().links.as_mut().unwrap().extend([odd, worse]);
    let shown = links().await.unwrap();
    assert_eq!(shown[0], format!("linked     \"Bridge\"  (sudo /usr/bin/kaylee approve-machine bridge {BRIDGE})"));
    assert!(shown[1].ends_with("(sudo /usr/bin/kaylee approve-machine 2k-rm-rf-x id-2)"), "{}", shown[1]);
    assert!(shown[2].ends_with("(its id cannot be used)"), "{}", shown[2]);
    // `kaylee setup mcp` takes this word for an approved project.
    assert!(!shown.concat().contains('\u{1b}') && !shown.concat().contains("approved"));
    approve_machine(&kaylee.projects, "box", BRIDGE, false, "yes");
    assert_eq!(links().await.unwrap().len(), 2);
    let machine = show_machine(&kaylee.projects.machines().unwrap()[0]);
    let more = format!("(sudo /usr/bin/kaylee approve-machine box {BRIDGE} scratch)");
    assert_eq!(machine, format!("machine    box  {BRIDGE}, all projects  {more}"));

    let server = T3 {
        client: Client::new(&t3.url, &t3.home),
        model: String::new(),
        projects: kaylee.projects.clone(),
        scratch: PathBuf::new(),
    };
    let check = async || server.check_machines().await.join("\n");
    assert_eq!(check().await, "ok      machine box: answers, linked with auto access, 29 days left, 4 projects");
    // What is wrong with another machine is a note: it does not make the check of this one fail.
    t3.link("unreachable", Value::Null);
    assert!(check().await.starts_with("note    machine box: box does not answer"));
    t3.link("expired", Value::Null);
    assert!(check().await.starts_with("note    machine box: the link from T3 on the host to box has expired"));
    t3.lock().links = None;
    let note = check().await;
    assert!(note.starts_with("note    other machines: ") && note.contains("does not give its links"), "{note}");
    // T3 hides its links while they are switched off, and that is fine too.
    server.check().await.unwrap();
    let file = kaylee.projects.list.with_file_name("machines");
    fs::write(&file, "damaged\n").unwrap();
    assert!(check().await.starts_with("note    other machines: "));
    fs::remove_file(file).unwrap();
    let before = t3.calls().len();
    assert!(server.check_machines().await.is_empty() && server.machines().await.unwrap().is_empty());
    assert_eq!(t3.calls().len(), before);
}

#[tokio::test]
async fn another_machine_starts_from_origin_and_without_auto_in_a_worktree() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "50")]).await;
    let (t3, there) = (&kaylee.t3, kaylee.t3.there());
    approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes");
    let start = json!({ "machine": "bridge", "project_name": "garden", "title": "Fix it", "prompt": "p" });

    // Kaylee cannot look there, so a new worktree always starts from origin/main.
    let mut worktree = start.clone();
    worktree["worktree"] = true.into();
    let started = kaylee.call("kaylee_t3_start_thread", worktree).await.unwrap();
    let sent = there.calls_to("t3_thread_launch").pop().unwrap();
    let strategy =
        json!({ "type": "worktree", "baseRef": "origin/main", "startFromOrigin": true, "branch": started["branch"] });
    assert_eq!(sent["workspaceStrategy"], strategy);
    let started = kaylee.call("kaylee_t3_start_thread", start.clone()).await.unwrap();
    assert!(started.get("note").is_none());
    let sent = there.calls_to("t3_thread_launch").pop().unwrap();
    assert!(sent["message"].as_str().unwrap().contains(r#"baseRef "origin/main" and startFromOrigin true"#));

    // A link below Auto: a new worktree instead of the folder there, which T3 would refuse.
    for access in ["auto-accept-edits", "approval-required", "something new"] {
        t3.lock().links.as_mut().unwrap()[0]["access"] = access.into();
        let started = kaylee.call("kaylee_t3_start_thread", start.clone()).await.unwrap();
        let note = started["note"].as_str().unwrap();
        assert!(note.starts_with("the link to bridge does not allow Auto"), "{note}");
        assert!(started["branch"].as_str().unwrap().starts_with("kaylee/fix-it-"));
        let sent = there.calls_to("t3_thread_launch").pop().unwrap();
        assert_eq!([&sent["workspaceStrategy"]["type"], &sent["runtimeMode"]], [&json!("worktree"), &Value::Null]);
    }
    t3.lock().links.as_mut().unwrap()[0]["access"] = "full-access".into();
    let started = kaylee.call("kaylee_t3_start_thread", start).await.unwrap();
    assert_eq!([&started["permission_mode"], &started["branch"]], [&json!("auto"), &Value::Null]);
}
