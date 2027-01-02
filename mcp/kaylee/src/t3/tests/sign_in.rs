//! Kaylee's sign-in to T3: how the owner gives it, what happens without it, and that its token goes nowhere
//! else.

use std::time::{Duration, Instant};

use super::*;

/// A `t3` command that does this, in a folder of its own.
fn command(script: &str) -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("t3");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    (folder, path)
}

/// One that gives this pairing code, if it is asked as the real one has to be.
fn gives(code: &str) -> (tempfile::TempDir, PathBuf) {
    command(&format!(
        r#"[ "$*" = "auth pairing create --ttl 1m --label Kaylee --json" ] || exit 1
echo '{{"id":"1","credential":"{code}","label":"Kaylee","scopes":[],"expiresAt":"2027-01-02T00:00:00.000Z"}}'"#
    ))
}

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
        kaylee.call("kaylee_projects_list", json!({})).await.unwrap();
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

#[tokio::test]
async fn the_t3_command_signs_kaylee_in_without_a_browser() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, file) = (&kaylee.t3, file(&kaylee.t3.home));
    let (_folder, t3_command) = gives(PAIRING);
    let sign_in = async |file: &Path| {
        pairing::sign_in(&t3.url, file, Some(&t3_command), pairing::PATIENCE, |why, _| panic!("a browser: {why}")).await
    };
    for _ in 0..2 {
        let new = sign_in(&file).await.unwrap_or_else(|why| panic!("{why}"));
        assert!([29, 30].contains(&new.days_left()));
        kaylee.call("kaylee_t3_list_threads", json!({ "project_name": "kaylee" })).await.unwrap();
    }
    // Each ended the one before: the one that was there, and the first of these two.
    assert_eq!(t3.lock().tokens.len(), 1);
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);

    // Exactly what T3's own page sends.
    let sent = t3.lock().decisions[0].clone();
    let asked = &sent["authorization"];
    let expected = json!({
        "authorization": {
            "response_type": "code", "client_id": "client-1", "redirect_uri": "http://127.0.0.1:38765/callback",
            "code_challenge": asked["code_challenge"], "code_challenge_method": "S256", "state": asked["state"],
            "resource": t3.url,
        },
        "decision": { "_tag": "pairing-code", "code": PAIRING, "access": "full-access" },
    });
    assert_eq!(sent, expected);
    assert!(asked["code_challenge"].as_str().unwrap().len() == 43 && asked["state"].as_str().unwrap().len() == 43);

    // A browser would not help here. The new sign-in does not stay behind in T3.
    let in_the_way = file.parent().unwrap().join("t3-token/file");
    let why = sign_in(&in_the_way).await.err().unwrap().0;
    assert!(why.contains("could not be saved"), "{why}");
    assert_eq!(t3.lock().tokens.len(), 1);
}

#[tokio::test]
async fn a_new_sign_in_ends_one_that_others_could_read() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, file) = (&kaylee.t3, file(&kaylee.t3.home));
    let (_folder, t3_command) = gives(PAIRING);
    let list = async || kaylee.call("kaylee_t3_list_threads", json!({ "project_name": "kaylee" })).await;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(list().await.unwrap_err().contains("can be read by others"));

    let new = pairing::sign_in(&t3.url, &file, Some(&t3_command), pairing::PATIENCE, |why, _| panic!("{why}")).await;
    let new = new.unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
    assert_eq!(t3.lock().tokens, [new.token()]);
    list().await.unwrap();

    // Whoever copied the old one cannot use it.
    t3.sign_in(TOKEN, DAY);
    assert!(list().await.unwrap_err().contains("no longer accepts"));
}

#[tokio::test]
async fn the_browser_is_there_when_the_t3_command_cannot_do_it() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, file) = (&kaylee.t3, file(&kaylee.t3.home));
    let (_works, works) = gives(PAIRING);
    // Its reason, with the scope that T3 gives when the pairing code is used.
    for ((_folder, path), reason, scope) in [
        (gives("SECRETOTHER"), "refused the pairing code, with status 400", FULL),
        (gives(""), "no pairing code", FULL),
        (command(&format!("echo {PAIRING}; echo {PAIRING} >&2; exit 1")), "could not make a pairing code", FULL),
        (command(&format!("echo {PAIRING}")), "no pairing code", FULL),
        (command(&format!("echo {PAIRING}; exec sleep 60")), "did not finish in time", FULL),
        ((tempfile::tempdir().unwrap(), "/nowhere/t3".into()), "did not start", FULL),
        ((tempfile::tempdir().unwrap(), works), "no sign-in with Full access", "orchestration:read"),
    ] {
        t3.lock().scope = scope.into();
        let begun = Instant::now();
        let patience = if reason.contains("in time") { Duration::from_millis(300) } else { pairing::PATIENCE };
        let signed_in = pairing::sign_in(&t3.url, &file, Some(&path), patience, |why, link| {
            assert!(why.0.contains(reason), "{reason}: {why}");
            assert!(!why.0.contains("SECRET") && !why.0.contains("secret"), "{why}");
            t3.lock().scope = FULL.into();
            Ok(t3.approve(link))
        });
        signed_in.await.unwrap_or_else(|why| panic!("{reason}: {why}"));
        assert!(begun.elapsed() < Duration::from_secs(10), "{reason}");
        assert_eq!(t3.lock().tokens.len(), 1, "{reason}");
    }
    let none = pairing::sign_in(&t3.url, &file, None, pairing::PATIENCE, |why, _| {
        assert!(why.0.contains("not found"), "{why}");
        crate::refuse("the owner gave up")
    });
    assert_eq!(none.await.err().unwrap().0, "the owner gave up");

    // Without T3 there is no link to open either.
    let nowhere = "http://127.0.0.1:1/mcp";
    let gone = pairing::sign_in(nowhere, &file, None, pairing::PATIENCE, |_, _| panic!("there is no T3"));
    assert!(gone.await.err().unwrap().0.contains("cannot reach T3"));
}

#[test]
fn the_t3_command_is_found_as_setup_finds_it() {
    let home = tempfile::tempdir().unwrap();
    let (folder, on_path) = command("");
    let path = format!("/nowhere:{}", folder.path().display());
    assert_eq!(pairing::find(home.path(), "/nowhere"), None);
    assert_eq!(pairing::find(home.path(), &path), Some(on_path));
    let own = home.path().join(".local/bin/t3");
    fs::create_dir_all(own.parent().unwrap()).unwrap();
    fs::write(&own, "").unwrap();
    assert_ne!(pairing::find(home.path(), &path), Some(own.clone()), "it cannot be run");
    fs::set_permissions(&own, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(pairing::find(home.path(), &path), Some(own));
}
