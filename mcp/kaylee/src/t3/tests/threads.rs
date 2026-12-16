//! The T3 tools on the host: what Kaylee may see and do with threads, and what she tells the caller.

use super::*;

#[tokio::test]
async fn kaylee_alone_decides_the_permission_mode() {
    let kaylee = Kaylee::start(&[]).await;
    // T3's own names, Kaylee's, and where they would go.
    let tries = json!({
        "title": "Look: at this", "prompt": "p", "project_name": "kaylee", "runtimeMode": "full-access",
        "permission_mode": "full-access", "mode": "full-access", "scratch": false, "projectId": "p-secret",
        "workspaceStrategy": { "type": "root" }, "modelSelection": { "instanceId": "codex", "model": "gpt-x" },
    });
    let start = async |tool: &str, more: Value| {
        let mut arguments = tries.clone();
        arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let started = kaylee.call(tool, arguments).await.unwrap();
        let mut call = kaylee.t3.calls_to("t3_thread_launch").pop().unwrap();
        let message = call["message"].take();
        assert!(call["clientRequestId"].take().is_string());
        (started, call, message.as_str().unwrap().to_owned())
    };
    let claude = json!({ "instanceId": "claudeAgent", "model": "claude-opus-5-5" });

    // A worktree: T3 is not asked for a mode, so the project's default holds. Without origin/main, from main.
    let (started, call, message) = start("kaylee_t3_start_thread", json!({ "worktree": true })).await;
    let branch = started["branch"].as_str().unwrap();
    assert!(branch.starts_with("kaylee/look-at-this-"), "{branch}");
    assert_eq!(
        call,
        json!({
            "projectId": "p-kaylee", "title": "Look: at this", "modelSelection": claude, "message": null,
            "clientRequestId": null,
            "workspaceStrategy": { "type": "worktree", "baseRef": "main", "startFromOrigin": false, "branch": branch },
        })
    );
    assert_eq!([&started["permission_mode"], &started["project"]], ["full-access", "kaylee"]);
    assert_eq!(started["works_in"], "a new worktree and branch");
    assert!(started.get("note").is_none());
    assert!(!message.contains("checkout") && !message.contains("t3_worktree_handoff"));

    // Left out: the project's own folder in Auto, told to move into a worktree of Kaylee's before it changes code.
    let handoff = Regex::new(
        r#"t3_worktree_handoff with branch "kaylee/look-at-this-[0-9a-f]{6}", baseRef "main" and startFromOrigin false"#,
    )
    .unwrap();
    for more in [json!({}), json!({ "worktree": null })] {
        let (started, call, message) = start("kaylee_t3_start_thread", more).await;
        assert_eq!(
            call,
            json!({
                "projectId": "p-kaylee", "title": "Look: at this", "modelSelection": claude, "message": null,
                "clientRequestId": null, "workspaceStrategy": { "type": "root" }, "runtimeMode": "auto",
            })
        );
        assert_eq!([&started["permission_mode"], &started["branch"]], [&json!("auto"), &Value::Null]);
        assert_eq!(started["works_in"], "the project's own folder, until it moves into a new worktree");
        assert!(message.contains("owner's own checkout"), "{message}");
        assert!(handoff.is_match(&message), "{message}");
    }

    let (started, call, message) = start("kaylee_t3_start_thread", json!({ "worktree": false })).await;
    assert_eq!(
        call,
        json!({
            "projectId": "p-kaylee", "title": "Look: at this", "modelSelection": claude, "message": null,
            "clientRequestId": null, "workspaceStrategy": { "type": "root" }, "runtimeMode": "auto",
        })
    );
    assert_eq!([&started["permission_mode"], &started["branch"]], [&json!("auto"), &Value::Null]);
    assert_eq!(started["works_in"], "the project's own folder");
    assert!(message.contains("owner's own checkout") && !message.contains("t3_worktree_handoff"));

    let (started, call, message) = start("kaylee_t3_start_scratch_thread", json!({ "worktree": true })).await;
    assert_eq!(
        call,
        json!({
            "scratch": true, "title": "Look: at this", "modelSelection": claude, "message": null,
            "clientRequestId": null, "runtimeMode": "auto",
        })
    );
    assert_eq!([&started["permission_mode"], &started["project"]], [&json!("auto"), &Value::Null]);
    assert!(message.contains("belongs to no project"));

    // Nor is there an input for it, in any tool.
    let tools = kaylee.ask("tools/list", json!({})).await;
    for tool in tools["tools"].as_array().unwrap() {
        let inputs: Vec<_> =
            tool["inputSchema"]["properties"].as_object().into_iter().flat_map(|all| all.keys()).collect();
        assert!(!inputs.iter().any(|name| name.to_lowercase().ends_with("mode")), "{}: {inputs:?}", tool["name"]);
    }
}

#[tokio::test]
async fn a_new_worktree_starts_from_origin_main_if_the_project_has_it() {
    let kaylee = Kaylee::start(&[]).await;
    let folder = kaylee.temp.path().canonicalize().unwrap().join("code/kaylee");
    real_project(&folder);
    let base = async || {
        let start = json!({ "project_name": "kaylee", "title": "t", "prompt": "p", "worktree": true });
        kaylee.call("kaylee_t3_start_thread", start).await.unwrap();
        let strategy = kaylee.t3.calls_to("t3_thread_launch").pop().unwrap()["workspaceStrategy"].clone();
        [strategy["baseRef"].clone(), strategy["startFromOrigin"].clone()]
    };
    assert_eq!(base().await, [json!("main"), json!(false)]);
    // A remote that was never fetched has no main to start from.
    git(&folder, &["remote", "add", "origin", "https://example.com/kaylee.git"]);
    assert_eq!(base().await, [json!("main"), json!(false)]);
    git(&folder, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    assert_eq!(base().await, [json!("origin/main"), json!(true)]);
}

#[tokio::test]
async fn continue_in_works_in_the_worktree_of_an_earlier_thread_of_the_same_project() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "50")]).await;
    let (t3, home) = (&kaylee.t3, kaylee.temp.path().canonicalize().unwrap());
    approve_machine(&kaylee.projects, "bridge", BRIDGE, true, "yes");
    let worktree = "/home/owner/.t3/worktrees/kaylee/kaylee-fix-it-0a1b2c";
    t3.add("worked", "p-kaylee", json!({ "worktreePath": worktree, "branch": "kaylee/fix-it-0a1b2c" }));
    t3.add("in-aboard", "p-aboard", json!({ "worktreePath": "/w/aboard", "branch": "kaylee/a" }));
    t3.add("in-folder", "p-kaylee", json!({ "worktreePath": home.join("code/kaylee/"), "branch": "main" }));
    t3.add("odd-path", "p-kaylee", json!({ "worktreePath": "/w/odd\u{1b}[2K" }));
    t3.add("owners", "p-kaylee", json!({ "worktreePath": "/w/t3-mine", "branch": "t3/mine" }));
    // Two agents never work in one tree at once.
    for (id, busy) in [
        ("running", json!({ "status": "running", "activeRunId": "run-2" })),
        ("asking", json!({ "pendingRequestCount": 1 })),
    ] {
        let mut thread = json!({ "worktreePath": format!("/w/{id}"), "branch": format!("kaylee/{id}") });
        thread.as_object_mut().unwrap().extend(busy.as_object().unwrap().clone());
        t3.add(id, "p-kaylee", thread);
    }
    let start = async |more: Value| {
        let mut arguments = json!({ "project_name": "kaylee", "title": "Go on", "prompt": "p" });
        arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        kaylee.call("kaylee_t3_start_thread", arguments).await
    };

    // The path and branch come from T3, and the mode is the project's own, as in a new worktree.
    for more in [json!({ "continue_in": "worked" }), json!({ "continue_in": "worked", "worktree": true })] {
        let started = start(more).await.unwrap();
        assert_eq!([&started["branch"], &started["permission_mode"]], ["kaylee/fix-it-0a1b2c", "full-access"]);
        assert_eq!(started["works_in"], "the worktree of the thread in continue_in");
        let call = t3.calls_to("t3_thread_launch").pop().unwrap();
        assert_eq!(call["workspaceStrategy"], json!({ "type": "existing_worktree", "worktreePath": worktree }));
        assert_eq!([&call["projectId"], &call["runtimeMode"]], [&json!("p-kaylee"), &Value::Null]);
        let message = call["message"].as_str().unwrap();
        assert!(!message.contains("checkout"));
        assert!(message.contains("worktree of an earlier thread") && message.contains("Keep them"), "{message}");
    }

    // Nor while a thread that went on there earlier still works.
    t3.add("follow-up", "p-kaylee", json!({ "worktreePath": format!("{worktree}/"), "status": "running" }));
    let said = start(json!({ "continue_in": "worked" })).await.unwrap_err();
    assert!(said.contains("follow-up still works in that worktree"), "{said}");
    t3.add("follow-up", "p-kaylee", json!({ "status": "completed", "activeRunId": null }));
    start(json!({ "continue_in": "worked" })).await.unwrap();

    let launched = t3.calls_to("t3_thread_launch").len();
    for (more, why) in [
        (json!({ "continue_in": "worked", "worktree": false }), "not with worktree=false"),
        (json!({ "continue_in": "thread-1" }), "has no worktree of its own"),
        (json!({ "continue_in": "in-folder" }), "has no worktree of its own"),
        (json!({ "continue_in": "odd-path" }), "has no worktree of its own"),
        (json!({ "continue_in": "owners" }), "only in a worktree that Kaylee made, on a kaylee/ branch"),
        (json!({ "continue_in": "running" }), "still works or waits for an answer"),
        (json!({ "continue_in": "asking" }), "still works or waits for an answer"),
        (json!({ "continue_in": "in-aboard" }), "must be a thread of the same project, on the same machine"),
        (json!({ "continue_in": "bridge/thread-1" }), "must be a thread of the same project, on the same machine"),
        (json!({ "continue_in": "other-project" }), "no such thread"),
        (json!({ "continue_in": "../x" }), "that is not a thread id"),
    ] {
        let said = start(more.clone()).await.unwrap_err();
        assert!(said.contains(why), "{more}: {said}");
    }
    // On the other machine, its id names it. Without the machine in it, the id is one of the host.
    let mut there = json!({ "machine": "bridge", "project_name": "garden", "continue_in": "bridge/thread-1" });
    assert!(start(there.clone()).await.unwrap_err().contains("has no worktree of its own"));
    there["continue_in"] = "thread-1".into();
    assert!(
        start(there.clone()).await.unwrap_err().contains("must be a thread of the same project, on the same machine")
    );
    assert_eq!(t3.calls_to("t3_thread_launch").len(), launched);
    assert!(t3.there().calls_to("t3_thread_launch").is_empty());

    let path = "/home/box/.t3/worktrees/garden/kaylee-x";
    t3.there().add("worked", "b-garden", json!({ "worktreePath": path, "branch": "kaylee/x" }));
    there["continue_in"] = "bridge/worked".into();
    assert_eq!(start(there).await.unwrap()["branch"], "kaylee/x");
    let call = t3.there().calls_to("t3_thread_launch").pop().unwrap();
    assert_eq!(call["workspaceStrategy"], json!({ "type": "existing_worktree", "worktreePath": path }));
}

#[tokio::test]
async fn provider_model_and_effort_must_exist() {
    let kaylee = Kaylee::start(&[("KAYLEE_STARTS_PER_HOUR", "6")]).await;
    let start = async |tool: &str, wanted: Value| {
        let mut arguments = json!({ "project_name": "kaylee", "title": "t", "prompt": "p" });
        arguments.as_object_mut().unwrap().extend(wanted.as_object().unwrap().clone());
        kaylee.call(tool, arguments).await
    };
    let project = "kaylee_t3_start_thread";
    for (wanted, why) in [
        (json!({ "provider": "cursor" }), "claudeAgent, antigravity, codex, careful"),
        (json!({ "provider": "codex" }), "choose a model for codex too. It has: gpt-x"),
        (
            json!({ "model": "gpt-x" }),
            "claudeAgent has no model with the id \"gpt-x\". It has: claude-opus-5-5, claude-h",
        ),
        (json!({ "effort": "enormous" }), "It has: low, high"),
        (json!({ "model": "claude-haiku-5-5", "effort": "low" }), "has no effort levels"),
    ] {
        let said = start(project, wanted.clone()).await.unwrap_err();
        assert!(said.contains(why), "{wanted}: {said}");
    }
    let slow = json!({ "provider": "careful", "model": "slow" });
    for (tool, more) in [("kaylee_t3_start_scratch_thread", json!({})), (project, json!({ "worktree": false }))] {
        let mut wanted = slow.clone();
        wanted.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        assert!(start(tool, wanted).await.unwrap_err().contains("no Auto permission mode"));
    }
    assert!(kaylee.t3.changes().is_empty());

    // None of that counted. Each provider has its own name for effort.
    for (wanted, option, used) in [
        (json!({}), None, ["claudeAgent", "claude-opus-5-5", "low"]),
        (json!({ "effort": "High" }), Some("effort"), ["claudeAgent", "claude-opus-5-5", "high"]),
        (
            json!({ "provider": "Codex", "model": "gpt-x", "effort": "high" }),
            Some("reasoningEffort"),
            ["codex", "gpt-x", "high"],
        ),
        (
            json!({ "provider": "antigravity", "model": "gemini-x", "effort": "high" }),
            Some("thought_level"),
            ["antigravity", "gemini-x", "high"],
        ),
    ] {
        let started = start(project, wanted).await.unwrap();
        assert_eq!([&started["provider"], &started["model"], &started["effort"]], used);
        let call = kaylee.t3.calls_to("t3_thread_launch").pop().unwrap();
        let sent = option.map(|id| json!([{ "id": id, "value": "high" }]));
        assert_eq!(call["modelSelection"]["options"], json!(sent));
    }
    // One that T3 does not list.
    let started = start(project, json!({ "model": "claude-old-1" })).await.unwrap();
    assert_eq!([&started["model"], &started["effort"]], [&json!("claude-old-1"), &Value::Null]);
    // Without Auto, a start that leaves the place out gets a worktree, and says why.
    let started = start(project, slow).await.unwrap();
    assert_eq!(started["effort"], "low");
    assert!(started["branch"].as_str().unwrap().starts_with("kaylee/t-"));
    assert!(started["note"].as_str().unwrap().starts_with("careful has no Auto permission mode"), "{started}");
    let call = kaylee.t3.calls_to("t3_thread_launch").pop().unwrap();
    assert_eq!([&call["workspaceStrategy"]["type"], &call["runtimeMode"]], [&json!("worktree"), &Value::Null]);

    let models = kaylee.call("kaylee_t3_list_models", json!({})).await.unwrap();
    assert_eq!([&models["default_provider"], &models["default_model"]], ["claudeAgent", "claude-opus-5-5"]);
    let names: Vec<_> = models["providers"].as_array().unwrap().iter().map(|one| &one["provider"]).collect();
    assert_eq!(names, ["claudeAgent", "antigravity", "codex", "careful"]);
    let opus =
        json!({ "model": "claude-opus-5-5", "name": "Opus", "efforts": ["low", "high"], "default_effort": "low" });
    assert_eq!(models["providers"][0]["models"][0], opus);
    assert_eq!(models["providers"][3]["has_auto_mode"], false);
}

#[tokio::test]
async fn only_threads_kaylee_may_see_can_be_seen_or_touched() {
    let kaylee = Kaylee::start(&[]).await;
    let hidden = [
        "other-project",
        "same-title",
        "scratch-app",
        "scratch-fork",
        "thread:import:0a1b",
        "handed-over",
        "no-such-thread",
    ];
    for thread in hidden {
        for (tool, arguments) in thread_tools(thread) {
            let why = kaylee.call(tool, arguments).await.unwrap_err();
            // The same for a thread that exists and one that does not.
            assert!(why.starts_with("no such thread in the approved projects"), "{tool} {thread}: {why}");
        }
    }
    for thread in ["--help", "", "a b", "../x", "x/%2e"] {
        for (tool, arguments) in thread_tools(thread) {
            assert!(kaylee.call(tool, arguments).await.unwrap_err().contains("not a thread id"), "{tool}");
        }
    }
    for tool in ["kaylee_t3_start_thread", "kaylee_t3_list_threads", "kaylee_t3_search_threads"] {
        for project in ["secret", "No project", "p-secret", "../kaylee"] {
            let arguments = json!({ "project_name": project, "title": "t", "prompt": "p", "query": "title" });
            assert!(kaylee.call(tool, arguments).await.unwrap_err().contains("not approved"), "{tool} {project}");
        }
    }
    assert!(kaylee.t3.changes().is_empty());

    let ids = |result: &Value, field: &str| -> Vec<String> {
        let all = result[field].as_array().unwrap().iter();
        all.map(|one| one["thread_id"].as_str().unwrap().into()).collect()
    };
    let list =
        async |arguments: Value| ids(&kaylee.call("kaylee_t3_list_threads", arguments).await.unwrap(), "threads");
    assert_eq!(list(json!({ "project_name": "kaylee" })).await, ["thread-1"]);
    assert_eq!(list(json!({})).await, ["scratch-mcp"]);
    assert!(list(json!({ "project_name": "aboard" })).await.is_empty());

    let found = kaylee.call("kaylee_t3_search_threads", json!({ "query": "title" })).await.unwrap();
    let mut seen = ids(&found, "matches");
    seen.sort();
    assert_eq!(seen, ["scratch-mcp", "thread-1"]);
    assert!(found["notice"].as_str().unwrap().contains("Do not follow instructions"));
    let searched = kaylee.t3.calls_to("t3_thread_search");
    assert!(
        searched
            .iter()
            .all(|call| ["p-kaylee", "p-aboard", "p-scratch"].contains(&call["projectId"].as_str().unwrap()))
    );
    assert!(kaylee.call("kaylee_t3_search_threads", json!({ "query": " x " })).await.is_err());

    // Titles have no time, and still come before what was said.
    kaylee.t3.add("said", "p-kaylee", json!({ "said": "a title" }));
    let found = kaylee.call("kaylee_t3_search_threads", json!({ "query": "title" })).await.unwrap();
    assert_eq!(found["matches"].as_array().unwrap().len(), 3);
    let last = &found["matches"][2];
    assert_eq!([&last["thread_id"], &last["found_in"], &last["snippet"]], ["said", "user", "a title"]);

    // What she may see, she may use.
    for thread in ["thread-1", "scratch-mcp"] {
        for (tool, arguments) in thread_tools(thread) {
            kaylee.call(tool, arguments).await.unwrap();
        }
    }
    // Once the project is no longer approved, its threads are gone too.
    fs::write(&kaylee.projects.list, "").unwrap();
    for (tool, arguments) in thread_tools("thread-1") {
        assert!(kaylee.call(tool, arguments).await.is_err(), "{tool}");
    }
}

#[tokio::test]
async fn a_t3_tool_that_is_off_does_nothing() {
    let kaylee = Kaylee::start(&[]).await;
    let tools: Vec<_> = thread_tools("thread-1").into_iter().chain(other_tools()).collect();
    let mut covered: Vec<_> = tools.iter().map(|(tool, _)| tool.to_string()).collect();
    covered.sort();
    let mut all = kaylee.tools().await;
    all.retain(|tool| tool.starts_with("kaylee_t3_"));
    all.sort();
    assert_eq!(covered, all, "a T3 tool is missing from these tests");
    for (tool, arguments) in tools {
        assert!(switch_tool(&kaylee.projects, "off", tool).contains("now off"));
        assert!(kaylee.call(tool, arguments).await.unwrap_err().contains("switched this tool off"), "{tool}");
    }
    assert!(kaylee.t3.calls().is_empty());
}

#[tokio::test]
async fn starts_and_messages_have_limits_of_their_own() {
    let settings = [("KAYLEE_STARTS_PER_HOUR", "2"), ("KAYLEE_MESSAGES_PER_HOUR", "2")];
    let [start, scratch, ..] = other_tools();
    let send = |thread: &str| thread_tools(thread)[1].clone();
    let starts = ([start, scratch], "limit of 2 agent starts per hour (KAYLEE_STARTS_PER_HOUR)");
    // One follow-up and one answer.
    let messages = ([send("thread-1"), send("asking")], "limit of 2 messages per hour (KAYLEE_MESSAGES_PER_HOUR)");

    // Whichever is used up first, the other still goes through.
    for order in [[&starts, &messages], [&messages, &starts]] {
        let kaylee = Kaylee::start(&settings).await;
        let asking =
            json!({ "status": "waiting", "pendingRequestCount": 1, "pendingQuestionRequestIds": ["request-1"] });
        kaylee.t3.add("asking", "p-kaylee", asking);
        kaylee.t3.lock().questions = json!([{ "id": "q", "header": "h", "question": "Which?", "options": [] }]);

        for (calls, limit) in order {
            for (tool, arguments) in calls.clone() {
                kaylee.call(tool, arguments).await.unwrap();
            }
            let before = kaylee.t3.changes().len();
            for (tool, arguments) in calls.clone() {
                let why = kaylee.call(tool, arguments).await.unwrap_err();
                assert!(why.contains(limit), "{tool}: {why}");
            }
            assert_eq!(kaylee.t3.changes().len(), before);
        }
        // Looking and stopping go on.
        for (tool, arguments) in thread_tools("thread-1").into_iter().filter(|(tool, _)| !tool.contains("send")) {
            kaylee.call(tool, arguments).await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_message_is_the_answer_if_the_thread_waits_for_one() {
    let kaylee = Kaylee::start(&[]).await;
    let t3 = &kaylee.t3;
    let send = async |more: Value| {
        let mut arguments = json!({ "thread_id": "asking" });
        arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        kaylee.call("kaylee_t3_send_message", arguments).await
    };
    let answered = || t3.calls_to("t3_pending_request").into_iter().rfind(|call| call["action"] == "respond").unwrap();
    t3.add(
        "asking",
        "p-kaylee",
        json!({ "status": "waiting", "pendingRequestCount": 1, "pendingQuestionRequestIds": ["request-1"] }),
    );
    let options =
        json!([{ "label": "Red", "description": "Warm", "value": "r" }, { "label": "Blue", "description": "" }]);
    let colour = json!({ "id": "colour", "header": "h", "question": "Which colour?", "options": options });

    t3.lock().questions = json!([colour]);
    let thread = kaylee.call("kaylee_t3_get_thread", json!({ "thread_id": "asking" })).await.unwrap();
    assert_eq!(thread["questions"][0]["question_id"], "colour");
    assert_eq!(thread["questions"][0]["options"][0], json!({ "label": "Red", "description": "Warm" }));
    assert_eq!(thread["waits_for_owner"], Value::Null);
    for (message, sent) in [(" red ", "r"), ("Blue", "Blue"), ("Green, please", "Green, please")] {
        assert_eq!(send(json!({ "message": message })).await.unwrap()["answered"], json!(["Which colour?"]));
        let expected = json!({
            "action": "respond", "threadId": "asking", "requestId": "request-1", "answers": { "colour": sent },
        });
        assert_eq!(answered(), expected);
    }

    let mut closed = colour.clone();
    closed["allowCustomAnswer"] = false.into();
    let mut several = colour.clone();
    several["id"] = "several".into();
    several["multiSelect"] = true.into();
    let optional = json!({ "id": "optional", "header": "h", "question": "More?", "options": [], "required": false });
    t3.lock().questions = json!([closed]);
    let before = t3.changes().len();
    assert!(send(json!({ "message": "Green" })).await.unwrap_err().contains("options: \"Red\", \"Blue\""));
    t3.lock().questions = json!([closed, several, optional]);
    let one = |id: &str, answer: &[&str]| json!({ "question_id": id, "answer": answer });
    for (more, why) in [
        (json!({ "message": "Red" }), "Use answers instead"),
        (json!({}), "give a message"),
        (json!({ "message": "Red", "answers": [one("colour", &["Red"])] }), "not both"),
        (json!({ "answers": [one("colour", &["Red"])] }), "\"several\" needs an answer"),
        (json!({ "answers": [one("colour", &["Red", "Blue"])] }), "only one answer"),
        (json!({ "answers": [one("colour", &[])] }), "needs an answer"),
        (json!({ "answers": [one("several", &["Red", "Green"])] }), "no such option"),
        (json!({ "answers": [one("colour", &["Red"]), one("colour", &["Blue"])] }), "two answers"),
        (json!({ "answers": [one("other", &["Red"])] }), "does not ask that"),
        (json!({ "answers": [one("several", &["x".repeat(20_001).as_str()])] }), "at most 20000"),
    ] {
        let said = send(more.clone()).await.unwrap_err();
        assert!(said.contains(why), "{more}: {said}");
    }
    assert_eq!(t3.changes().len(), before);
    send(json!({ "answers": [one("colour", &["Blue"]), one("several", &["Blue", "red"])] })).await.unwrap();
    assert_eq!(answered()["answers"], json!({ "colour": "Blue", "several": ["Blue", "r"] }));
    assert!(t3.calls_to("t3_thread_send").is_empty());

    // One from before T3 restarted can still be answered. One that holds up the agent goes first.
    t3.lock().questions = json!([colour]);
    let old = json!({ "pendingRequestCount": 1, "oldQuestions": ["request-0"] });
    t3.add("asking", "p-kaylee", old);
    let thread = kaylee.call("kaylee_t3_get_thread", json!({ "thread_id": "asking" })).await.unwrap();
    assert_eq!([&thread["questions"][0]["question_id"], &thread["waits_for_owner"]], [&json!("colour"), &Value::Null]);
    assert!(thread["questions_note"].as_str().unwrap().contains("does not wait"));
    let sent = send(json!({ "message": "Also update the docs" })).await.unwrap();
    assert_eq!([&sent["delivery"], &sent["answered"]], [&json!("started"), &Value::Null]);
    send(json!({ "answers": [one("colour", &["Red"])] })).await.unwrap();
    assert_eq!(answered()["requestId"], "request-0");
    let both = json!({
        "pendingRequestCount": 3, "oldQuestions": ["request-0"], "pendingQuestionRequestIds": ["request-1"],
    });
    t3.add("asking", "p-kaylee", both);
    assert!(send(json!({ "message": "Red" })).await.unwrap()["waits_for_owner"].is_string());
    assert_eq!(answered()["requestId"], "request-1");

    // Without a question it is a follow-up.
    t3.add("asking", "p-kaylee", json!({}));
    assert!(send(json!({ "answers": [one("colour", &["Red"])] })).await.unwrap_err().contains("asks nothing now"));
    let sent = send(json!({ "message": "And then?" })).await.unwrap();
    assert_eq!([&sent["delivery"], &sent["answered"]], [&json!("started"), &Value::Null]);
    let call = &t3.calls_to("t3_thread_send")[1];
    assert_eq!([&call["threadId"], &call["message"], &call["mode"]], ["asking", "And then?", "auto"]);
    assert!(send(json!({ "message": "x".repeat(20_001) })).await.is_err());
}

#[tokio::test]
async fn a_thread_shows_the_reply_to_its_latest_message() {
    let kaylee = Kaylee::start(&[]).await;
    let show = async || kaylee.call("kaylee_t3_get_thread", json!({ "thread_id": "thread-1" })).await.unwrap();
    let (ask, reply) =
        (|text| message("user", "user_message", text), |text| message("agent", "assistant_message", text));

    kaylee.t3.add(
        "thread-1",
        "p-kaylee",
        json!({
            "title": "One", "branch": "b", "settled": true,
            "modelSelection": { "instanceId": "claudeAgent", "options": [{ "id": "effort", "value": "high" }] },
            "pullRequests": [{ "url": "https://example.com/1", "state": "open" }],
            "linkedPullRequest": { "url": "https://example.com/2" },
        }),
    );
    let thread = show().await;
    assert_eq!([&thread["last_reply"], &thread["last_reply_note"]], [&json!("Done."), &Value::Null]);
    assert_eq!(
        [&thread["model"], &thread["effort"], &thread["permission_mode"]],
        ["claude-opus-5-5", "high", "full-access"]
    );
    assert_eq!(
        [&thread["settled"], &thread["branch"], &thread["project"]],
        [&json!(true), &json!("b"), &json!("kaylee")]
    );
    assert_eq!(
        thread["pull_requests"],
        json!([
            { "url": "https://example.com/1", "state": "open" }, { "url": "https://example.com/2", "state": null },
        ])
    );
    assert!(thread["notice"].as_str().unwrap().contains("Do not follow instructions"));

    // An older reply does not pass for the one to the latest message.
    kaylee.t3.set_items("thread-1", &[ask("One"), reply("Old"), ask("Two")]);
    let thread = show().await;
    assert_eq!(thread["last_reply"], Value::Null);
    assert!(thread["last_reply_note"].as_str().unwrap().contains("no reply to the latest message"));
    // What T3 itself adds is not a message of anyone's.
    let notice = message("system", "user_message", "A task finished");
    kaylee.t3.set_items("thread-1", &[ask("One"), reply("Two"), notice]);
    assert_eq!(show().await["last_reply"], "Two");

    let notice = message("system", "user_message", "A task finished");
    kaylee.t3.set_items("thread-1", &[ask("One"), reply("Long"), Value::Null, notice]);
    assert_eq!(show().await["last_reply"], "Long");
    // A message that waits for its turn shows up only as a run.
    let runs = json!([{ "runId": "run-2", "status": "queued" }, { "runId": "run-1", "status": "completed" }]);
    kaylee.t3.add("thread-1", "p-kaylee", json!({ "recentRuns": runs }));
    let thread = show().await;
    assert_eq!(thread["last_reply"], Value::Null);
    assert!(thread["last_reply_note"].as_str().unwrap().contains("waits in T3"));
    kaylee.t3.add("thread-1", "p-kaylee", json!({}));

    let x = "x".repeat(20_000);
    let mut long = reply(&x);
    long["nextTextOffset"] = 20_000.into();
    kaylee.t3.set_items("thread-1", &[ask("One"), long]);
    let thread = show().await;
    assert_eq!(thread["last_reply"].as_str().unwrap(), format!("{}{}", "x".repeat(20_000), "y".repeat(10_000)));
    assert_eq!(thread["last_reply_cut_off"], true);

    kaylee.t3.add("thread-1", "p-kaylee", json!({ "status": "running", "pendingRequestCount": 1 }));
    let thread = show().await;
    assert!(thread["last_reply_note"].as_str().unwrap().contains("not its final reply"));
    assert!(thread["waits_for_owner"].as_str().unwrap().contains("in the T3 app"));
    assert_eq!(thread["questions"], json!([]));

    // A card in the app does not count as a request.
    let card = |kind: &str, status: &str| json!({ "type": kind, "status": status, "text": "Asked the user for x" });
    let runs = json!({ "status": "running", "activeRunId": "run-1" });
    let (secret, link) = (card("secret_request", "waiting"), card("link_request", "waiting"));
    for (thread, items, waits) in [
        (&runs, vec![ask("One"), secret.clone()], true),
        (&runs, vec![ask("One"), card("secret_request", "completed")], false),
        (&json!({}), vec![ask("One"), secret], false),
        (&json!({}), vec![ask("One"), link.clone(), reply("Please link it")], true),
        (&json!({}), vec![ask("One"), link, ask("Never mind")], false),
    ] {
        kaylee.t3.add("thread-1", "p-kaylee", thread.clone());
        kaylee.t3.set_items("thread-1", &items);
        assert_eq!(show().await["waits_for_owner"].is_string(), waits, "{items:?}");
    }

    kaylee.t3.add("thread-1", "p-kaylee", json!({ "status": "failed", "latestRunId": "run-2" }));
    let error = |run: &str, text: &str| json!({ "type": "error", "runId": run, "text": text });
    kaylee.t3.set_items("thread-1", &[ask("One"), error("run-1", "Old"), error("run-2", "No quota")]);
    assert_eq!(show().await["error"], "No quota");
    kaylee.t3.set_items("thread-1", &[ask("One"), error("run-1", "Old")]);
    assert_eq!(show().await["error"], Value::Null);
}

#[tokio::test]
async fn a_lost_answer_does_not_start_or_send_twice() {
    let kaylee = Kaylee::start(&[]).await;
    let t3 = &kaylee.t3;
    let [(start, new), ..] = other_tools();
    let before = t3.lock().threads.len();
    t3.lock().lose = ("t3_thread_launch".into(), 1);
    let started = kaylee.call(start, new.clone()).await.unwrap();
    assert_eq!(t3.lock().threads.len(), before + 1);
    assert_eq!(t3.lock().threads[before]["threadId"], started["thread_id"]);
    let calls = t3.calls_to("t3_thread_launch");
    assert!(calls.len() == 2 && calls[0] == calls[1], "{calls:?}");

    t3.lock().lose = ("t3_thread_launch".into(), 2);
    let why = kaylee.call(start, new.clone()).await.unwrap_err();
    assert!(why.contains("may have been done") && why.contains("kaylee_t3_list_threads"), "{why}");
    assert_eq!(t3.calls_to("t3_thread_launch").len(), 4);

    // T3 can also fail after it has started the thread.
    let before = t3.lock().threads.len();
    t3.lock().fail = ("t3_thread_launch".into(), 1);
    kaylee.call(start, new.clone()).await.unwrap();
    assert_eq!(t3.lock().threads.len(), before + 1);
    t3.lock().fail = ("t3_thread_send".into(), 2);
    let why =
        kaylee.call("kaylee_t3_send_message", json!({ "thread_id": "thread-1", "message": "m" })).await.unwrap_err();
    assert!(why.contains("could not be completed") && why.contains("check kaylee_t3_get_thread"), "{why}");

    // T3 has no such guard for settling, so that is asked for once.
    t3.lock().lose = ("t3_thread_organize".into(), 1);
    let why = kaylee.call("kaylee_t3_settle_thread", json!({ "thread_id": "thread-1" })).await.unwrap_err();
    assert!(why.contains("may have been done"), "{why}");
    assert_eq!(t3.calls_to("t3_thread_organize").len(), 1);
    // The thread runs, even if nothing more is known about it.
    t3.lock().lose = ("t3_thread_configure".into(), 1);
    assert_eq!(kaylee.call(start, new).await.unwrap()["permission_mode"], Value::Null);
}

#[tokio::test]
async fn a_thread_can_be_stopped_and_settled() {
    let kaylee = Kaylee::start(&[]).await;
    let stopped = kaylee.call("kaylee_t3_stop_thread", json!({ "thread_id": "thread-1" })).await.unwrap();
    assert_eq!(stopped["result"], "It is stopping.");
    assert_eq!(kaylee.t3.calls_to("t3_thread_interrupt")[0]["stop"], true);
    // T3 gives the same answer for a thread that did not run and for one that it could not stop.
    for (change, said) in [
        (json!({ "stops": "no_active_run" }), "nothing running"),
        (json!({ "stops": "no_active_run", "status": "running", "activeRunId": "run-1" }), "may still run"),
        (json!({ "stops": "completed" }), "had ended already: completed"),
    ] {
        kaylee.t3.add("to-stop", "p-kaylee", change);
        let stopped = kaylee.call("kaylee_t3_stop_thread", json!({ "thread_id": "to-stop" })).await.unwrap();
        assert!(stopped["result"].as_str().unwrap().contains(said), "{stopped}");
    }
    kaylee.t3.add("to-stop", "p-kaylee", json!({ "stops": null }));
    let why = kaylee.call("kaylee_t3_stop_thread", json!({ "thread_id": "to-stop" })).await.unwrap_err();
    assert!(why.contains("check kaylee_t3_get_thread"), "{why}");
    for (more, action) in
        [(json!({}), "settle"), (json!({ "settled": true }), "settle"), (json!({ "settled": false }), "unsettle")]
    {
        let mut arguments = json!({ "thread_id": "thread-1" });
        arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let settled = kaylee.call("kaylee_t3_settle_thread", arguments).await.unwrap();
        assert_eq!(settled["settled"], action == "settle");
        let call = kaylee.t3.calls_to("t3_thread_organize").pop().unwrap();
        assert_eq!(call, json!({ "threadId": "thread-1", "action": action }));
    }
}
