//! Kaylee's sign-in to T3: how the owner gives it, what happens without it, and that its token goes nowhere
//! else.

use super::*;

#[tokio::test]
async fn the_owner_signs_kaylee_in_to_t3() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, file) = (&kaylee.t3, file(&kaylee.t3.home));
    let list = async || kaylee.call("kaylee_t3_list_threads", json!({ "project_name": "kaylee" })).await;
    let refused = async |address: &dyn Fn(String) -> String| {
        let login = Login::begin(&t3.url).await.unwrap();
        let address = address(t3.approve(&login.link));
        login.finish(&address, &file).await.err().expect("it is refused").0
    };

    assert!(refused(&|_| "nonsense".into()).await.contains("not an address"));
    assert!(
        refused(&|_| "http://127.0.0.1:38765/callback?code=code-1&state=x".into()).await.contains("for this sign-in")
    );
    assert!(refused(&|real| real.replace("127.0.0.1", "evil.example")).await.contains("for this sign-in"));
    assert!(refused(&|real| real.replace("code=code-1", "error=access_denied")).await.contains("not approved"));
    assert!(refused(&|real| real.replace("code-1", "code-2")).await.contains("did not accept"));
    // Less than full access is not kept, and what there was still works.
    t3.lock().scope = "orchestration:read".into();
    let why = refused(&|real| real).await;
    assert!(why.contains("Full access"), "{why}");
    assert_eq!(t3.lock().tokens, [TOKEN]);
    list().await.unwrap();

    // The server uses the new one at once, and the old one ends.
    t3.lock().scope = FULL.into();
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
    assert!(list().await.unwrap_err().contains("not signed in"));
    for _ in 0..2 {
        let login = Login::begin(&t3.url).await.unwrap();
        let address = t3.approve(&login.link);
        let sign_in = login.finish(&format!(" {address}\n"), &file).await.unwrap_or_else(|why| panic!("{why}"));
        assert!([29, 30].contains(&sign_in.days_left()) && sign_in.warning().is_none());
        list().await.unwrap();
    }
    assert_eq!(t3.lock().tokens, [TOKEN, "t3-secret-token-3"]);
    let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));
    assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);

    let nowhere = Login::begin("http://127.0.0.1:1/mcp").await.err().unwrap();
    assert!(nowhere.0.contains("cannot reach T3"));
}

#[tokio::test]
async fn without_a_good_sign_in_only_the_t3_tools_stop() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, file) = (&kaylee.t3, file(&kaylee.t3.home));
    let all_refuse = async |why: &str| {
        for (tool, arguments) in thread_tools("thread-1").into_iter().chain(other_tools()) {
            let said = kaylee.call(tool, arguments).await.unwrap_err();
            assert!(said.contains(why) && !said.contains(TOKEN), "{tool}: {said}");
        }
        kaylee.call("kaylee_aboard_list_tasks", json!({ "project_name": "kaylee" })).await.unwrap();
        assert!(t3.calls().is_empty());
    };

    t3.sign_in(TOKEN, 0);
    all_refuse("has expired").await;
    t3.sign_in(TOKEN, DAY);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    all_refuse("can be read by others").await;
    t3.sign_in(TOKEN, DAY);
    fs::write(&file, TOKEN).unwrap();
    all_refuse("damaged").await;
    fs::remove_file(&file).unwrap();
    all_refuse("not signed in").await;
    // Ended in T3 itself.
    t3.sign_in("t3-secret-token-gone", DAY);
    all_refuse("no longer accepts").await;

    let kaylee = Kaylee::start(&[("KAYLEE_T3_URL", "http://127.0.0.1:1/mcp")]).await;
    let why = kaylee.call("kaylee_t3_list_models", json!({})).await.unwrap_err();
    assert!(why.contains("cannot reach T3"), "{why}");
}

#[tokio::test]
async fn every_t3_result_warns_in_the_last_week() {
    let kaylee = Kaylee::start(&[]).await;
    for (seconds, warning) in [
        (8 * DAY, None),
        (7 * DAY + 60, None),
        (7 * DAY - 60, Some("in 6 days")),
        (DAY + 60, Some("in 1 day.")),
        (DAY - 60, Some("in less than a day")),
    ] {
        kaylee.t3.sign_in(TOKEN, seconds);
        let tools = if seconds == DAY + 60 { thread_tools("thread-1").to_vec() } else { Vec::new() };
        for (tool, arguments) in tools.into_iter().chain(other_tools()) {
            if seconds != DAY + 60 && tool.contains("start") {
                continue; // these have a limit
            }
            let result = kaylee.call(tool, arguments).await.unwrap();
            match warning {
                Some(when) => assert!(result["sign_in_warning"].as_str().unwrap().contains(when), "{tool}: {result}"),
                None => assert!(result.get("sign_in_warning").is_none(), "{tool}: {result}"),
            }
        }
    }
}

#[test]
fn the_sign_in_only_goes_to_this_machine() {
    let url = |value: &'static str| config::t3_url(move |_| Some(value.into()));
    assert_eq!(config::t3_url(|_| None).unwrap(), "http://127.0.0.1:3773/mcp");
    assert_eq!(url(" http://127.0.0.1:4000/mcp ").unwrap(), "http://127.0.0.1:4000/mcp");
    for bad in [
        "https://127.0.0.1:3773/mcp",
        "http://localhost:3773/mcp",
        "http://127.0.0.1/mcp",
        "http://127.0.0.1:/mcp",
        "http://127.0.0.1:+80/mcp",
        "http://127.0.0.1:99999/mcp",
        "http://127.0.0.1:1@evil.example/mcp",
        "http://127.0.0.1:3773/mcp?x=/mcp",
        "http://127.0.0.1:3773/x/mcp",
        "http://127.0.0.1.evil.example:80/mcp",
    ] {
        assert!(url(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn nothing_private_is_logged_or_returned() {
    let kaylee = Kaylee::start(&[]).await;
    let secret = "private words";
    let start = json!({ "project_name": "kaylee", "title": secret, "prompt": secret });
    let scratch = json!({ "title": secret, "prompt": secret });
    let send = json!({ "thread_id": "thread-1", "message": secret });
    let unknown = json!({ "thread_id": secret });
    let mut results = Vec::new();
    for (tool, arguments) in [
        ("kaylee_t3_start_thread", start),
        ("kaylee_t3_start_scratch_thread", scratch),
        ("kaylee_t3_send_message", send),
        ("kaylee_t3_get_thread", unknown),
        ("kaylee_t3_search_threads", json!({ "query": secret })),
    ] {
        results.push(format!("{:?}", kaylee.call(tool, arguments).await));
    }
    assert!(!results.join("\n").contains(TOKEN));

    // The log of every test that ran until now.
    let log = LOG.lock().unwrap().join("\n");
    assert!(log.contains("kaylee_t3_send_message ok"));
    let line = regex::Regex::new(r"\A(kaylee_[a-z0-9_]+|unknown tool) (ok|refused) [0-9]+\.[0-9]s\z").unwrap();
    for logged in log.lines() {
        assert!(line.is_match(logged), "{logged}");
    }
}

#[test]
fn a_damaged_sign_in_does_not_show_its_token() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("t3-token");
    fs::write(&path, format!("{{\"token\":\"{TOKEN}\"}}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let Err(Refusal(why)) = SignIn::read(&path) else { panic!("it was read") };
    assert!(!why.contains(TOKEN), "{why}");
}
