//! The public side: where requests come from, the sign-in, the request formats of MCP, and which tools a
//! signed-in caller gets.

use super::*;

#[tokio::test]
async fn only_the_owner_gets_in() {
    let kaylee = Kaylee::start(&[]).await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let now = get_current_timestamp();

    let answer = kaylee.post(None, &list).await;
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    let place = "https://host.example.ts.net/.well-known/oauth-protected-resource/mcp";
    assert_eq!(answer.headers()["www-authenticate"], format!("Bearer resource_metadata=\"{place}\""));

    let shared_secret = encode(
        &Header { kid: Some("k1".into()), ..Header::new(Algorithm::HS256) },
        &json!({ "iss": ISSUER, "aud": URL, "sub": OWNER, "exp": now + 300 }),
        &EncodingKey::from_secret(b"a secret that is long enough for it").unwrap(),
    );
    let bad = [
        ("not a token", "nonsense".to_owned()),
        ("another algorithm", shared_secret.unwrap()),
        ("another key", token(&rsa_key(), json!({}))),
        ("expired", kaylee.token(json!({ "exp": now - 300 }))),
        ("never expires", kaylee.token(json!({ "exp": null }))),
        ("another issuer", kaylee.token(json!({ "iss": "https://other.authkit.app" }))),
        ("for another server", kaylee.token(json!({ "aud": "https://other.example/mcp" }))),
        ("for any server", kaylee.token(json!({ "aud": null }))),
    ];
    for (what, token) in bad {
        assert_eq!(kaylee.post(Some(&token), &list).await.status(), StatusCode::UNAUTHORIZED, "{what}");
    }
    let not_owner = [
        ("another user", json!({ "sub": "user_01OTHER" })),
        ("an agent identity", json!({ "sub_profile": "ai_agent" })),
        ("somebody acting as the owner", json!({ "act": { "sub": "admin" } })),
    ];
    for (what, change) in not_owner {
        let token = kaylee.token(change);
        assert_eq!(kaylee.post(Some(&token), &list).await.status(), StatusCode::FORBIDDEN, "{what}");
    }
    assert_eq!(kaylee.post(Some(&kaylee.token(json!({}))), &list).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn new_keys_are_fetched_without_stopping_the_known_ones() {
    let kaylee = Kaylee::start(&[]).await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let status = async |token: String| kaylee.post(Some(&token), &list).await.status();
    let new = rsa_key();

    // Nothing published at first, as when AuthKit fails. It is asked again soon.
    let keys = std::mem::take(&mut kaylee.published.lock().unwrap().keys);
    assert_eq!(status(kaylee.token(json!({}))).await, StatusCode::UNAUTHORIZED);
    kaylee.published.lock().unwrap().keys = keys;
    let mut encrypts = public(&new, "k2");
    encrypts.common.public_key_use = Some(PublicKeyUse::Encryption);
    kaylee.published.lock().unwrap().keys.push(encrypts);
    tokio::time::sleep(Duration::from_millis(3100)).await;
    assert_eq!(status(kaylee.token(json!({}))).await, StatusCode::OK);
    assert_eq!(status(token_by(&new, "k2", json!({}))).await, StatusCode::UNAUTHORIZED);

    // An unknown key does not cause another fetch so soon, and the known one keeps working.
    kaylee.published.lock().unwrap().keys = vec![public(&new, "k3")];
    assert_eq!(status(token_by(&new, "k3", json!({}))).await, StatusCode::UNAUTHORIZED);
    assert_eq!(status(kaylee.token(json!({}))).await, StatusCode::OK);
}

#[tokio::test]
async fn hanging_up_does_not_allow_more_key_fetches() {
    let fetches = Arc::new(Mutex::new(0));
    let count = fetches.clone();
    let slow = get(move || async move {
        *count.lock().unwrap() += 1;
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
    let keys = listen(Router::new().route("/jwks", slow)).await;
    let env = HashMap::from([
        ("HOME", "/nowhere"),
        ("KAYLEE_PUBLIC_URL", URL),
        ("KAYLEE_AUTHKIT_URL", ISSUER),
        ("KAYLEE_OWNER_ID", OWNER),
    ]);
    let config = Config::load(|name| env.get(name).map(|value| value.to_string())).unwrap();
    let auth = Auth::new(&config).with_keys_from(format!("{keys}/jwks"));
    let header = format!("Bearer {}", token(&rsa_key(), json!({})));
    for _ in 0..3 {
        let hung_up = tokio::time::timeout(Duration::from_millis(300), auth.check_token(Some(&header))).await;
        assert!(hung_up.is_err() || *fetches.lock().unwrap() == 1);
    }
    assert_eq!(*fetches.lock().unwrap(), 1);
}

#[tokio::test]
async fn from_the_internet_only_claude_gets_to_the_sign_in() {
    let kaylee = Kaylee::start(&[]).await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let token = kaylee.token(json!({}));

    let known: [&[(&str, &str)]; 6] = [
        CLAUDE,
        &[(FUNNEL, "?1"), (FROM, "153.61.223.255")],
        DEVICE,
        &[(FROM, "fd7a:115c:a1e0::1")],
        &[(FROM, "::ffff:100.101.102.103")],
        // A device's other headers change nothing.
        &[(FROM, "100.64.0.1"), ("Tailscale-User-Login", "someone@example.com")],
    ];
    for origin in known {
        assert_eq!(kaylee.post_from(origin, None, &list).await.status(), StatusCode::UNAUTHORIZED, "{origin:?}");
        assert_eq!(kaylee.post_from(origin, Some(&token), &list).await.status(), StatusCode::OK, "{origin:?}");
    }

    let refused: [(&str, &[(&str, &str)]); 14] = [
        ("outside the ranges", &[(FUNNEL, "?1"), (FROM, "203.0.113.5")]),
        ("just below one", &[(FUNNEL, "?1"), (FROM, "160.79.103.255")]),
        ("just above one", &[(FUNNEL, "?1"), (FROM, "160.79.112.0")]),
        ("Funnel with a tailnet address", &[(FUNNEL, "?1"), (FROM, "100.101.102.103")]),
        ("an internet address without the Funnel mark", &[(FROM, "160.79.104.10")]),
        ("just outside the tailnet", &[(FROM, "100.128.0.0")]),
        ("only a tailnet name", &[(FROM, "203.0.113.5"), ("Tailscale-User-Login", "someone@example.com")]),
        ("an internet address in another spelling", &[(FROM, "::ffff:203.0.113.5")]),
        ("a program on this machine", &[(FROM, "127.0.0.1")]),
        ("two addresses in one", &[(FROM, "100.101.102.103, 203.0.113.5")]),
        ("two addresses", &[(FROM, "100.101.102.103"), (FROM, "100.101.102.103")]),
        ("an odd Funnel mark", &[(FUNNEL, "?0"), (FROM, "100.101.102.103")]),
        ("two Funnel marks", &[(FUNNEL, "?1"), (FUNNEL, "?1"), (FROM, "160.79.104.10")]),
        ("nothing", &[]),
    ];
    for (what, origin) in refused {
        assert_eq!(kaylee.post_from(origin, Some(&token), &list).await.status(), StatusCode::FORBIDDEN, "{what}");
    }
}

#[tokio::test]
async fn claude_finds_the_sign_in_without_one() {
    let kaylee = Kaylee::start(&[]).await;
    for path in ["", "/mcp"] {
        let url = format!("{}/.well-known/oauth-protected-resource{path}", kaylee.address);
        for origin in [CLAUDE, DEVICE] {
            let request =
                origin.iter().fold(reqwest::Client::new().get(&url), |all, (name, value)| all.header(*name, *value));
            let metadata: Value = request.send().await.unwrap().json().await.unwrap();
            assert_eq!(metadata["resource"], URL);
            assert_eq!(metadata["authorization_servers"], json!([ISSUER]));
        }
        assert_eq!(reqwest::get(url).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn large_requests_and_other_hosts_are_refused() {
    let kaylee = Kaylee::start(&[]).await;
    let token = kaylee.token(json!({}));
    let large = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "x": "x".repeat(300_000) } });
    assert_eq!(kaylee.post(Some(&token), &large).await.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let request = reqwest::Client::new().post(format!("{}/mcp", kaylee.address)).bearer_auth(token);
    let request = request.header("Accept", "application/json, text/event-stream").json(&json!({}));
    let answer = request.header(FROM, "100.101.102.103").send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    assert!(answer.text().await.unwrap().contains("Host"));

    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    for (origin, status) in [("https://claude.ai", StatusCode::OK), ("https://evil.example", StatusCode::FORBIDDEN)] {
        let headers = [DEVICE[0], ("Origin", origin)];
        assert_eq!(
            kaylee.post_from(&headers, Some(&kaylee.token(json!({}))), &list).await.status(),
            status,
            "{origin}"
        );
    }
}

#[tokio::test]
async fn the_new_request_format_works() {
    let kaylee = Kaylee::start(&[]).await;

    let (status, answer) = kaylee.ask_new("server/discover", json!({}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let versions = answer["result"]["supportedVersions"].as_array().unwrap();
    assert!(versions.contains(&json!(NEW_MCP)), "{answer}");
    assert!(answer["result"]["capabilities"]["tools"].is_object(), "{answer}");

    let (status, answer) = kaylee.ask_new("tools/list", json!({}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let tools = answer["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    assert_eq!(names, kaylee.tools().await);

    let (status, answer) =
        kaylee.ask_new("tools/call", json!({ "name": "kaylee_projects_list", "arguments": {} }), &[]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_ne!(answer["result"]["isError"], true, "{answer}");
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        kaylee.call("kaylee_projects_list", json!({})).await.unwrap()
    );
}

#[tokio::test]
async fn the_new_request_format_refuses_what_does_not_match() {
    let kaylee = Kaylee::start(&[]).await;
    let call = json!({ "name": "kaylee_projects_list", "arguments": {} });
    for wrong in [(METHOD, "tools/list"), (NAME, "kaylee_t3_list_threads"), (VERSION, "2025-11-25")] {
        let (status, answer) = kaylee.ask_new("tools/call", call.clone(), &[wrong]).await;
        assert_eq!(
            (status, &answer["error"]["code"]),
            (StatusCode::BAD_REQUEST, &json!(-32020)),
            "{wrong:?}: {answer}"
        );
    }

    let (status, answer) = kaylee.ask_new("no/such/method", json!({}), &[]).await;
    assert_eq!((status, &answer["error"]["code"]), (StatusCode::NOT_FOUND, &json!(-32601)), "{answer}");

    let (status, answer) = kaylee.ask_version("2099-01-01", "tools/list", json!({}), &[]).await;
    assert_eq!((status, &answer["error"]["code"]), (StatusCode::BAD_REQUEST, &json!(-32022)), "{answer}");
}

#[tokio::test]
async fn the_older_request_format_still_works() {
    let kaylee = Kaylee::start(&[]).await;
    let client = json!({ "name": "test", "version": "1" });
    let params = json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": client });
    let answer = kaylee.ask("initialize", params).await;
    assert_eq!(answer["protocolVersion"], "2025-11-25", "{answer}");
    assert!(answer["capabilities"]["tools"].is_object(), "{answer}");
}

#[tokio::test]
async fn mail_is_offered_once_set_up_and_only_after_signing_in() {
    let temp = tempfile::tempdir().unwrap();
    let settings = mail_settings(temp.path());
    let settings: Vec<_> = settings.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let without = Kaylee::start(&[]).await.tools().await;
    assert!(!without.iter().any(|tool| tool.contains("mail")), "{without:?}");

    // Setting mail up adds these four, all marked read-only, and the eight that change mail, marked destructive.
    let kaylee = Kaylee::start(&settings).await;
    let tools = kaylee.ask("tools/list", json!({})).await["tools"].as_array().unwrap().clone();
    let added: Vec<_> = tools.iter().filter(|tool| !without.iter().any(|name| tool["name"] == **name)).collect();
    let names: Vec<_> = added.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    let reads = ["kaylee_mail_list", "kaylee_mail_list_mailboxes", "kaylee_mail_read", "kaylee_mail_search"];
    let changes = [
        "kaylee_mail_add_label",
        "kaylee_mail_archive",
        "kaylee_mail_mark_read",
        "kaylee_mail_mark_unread",
        "kaylee_mail_move",
        "kaylee_mail_remove_label",
        "kaylee_mail_star",
        "kaylee_mail_unstar",
    ];
    let mut all: Vec<_> = reads.iter().chain(&changes).copied().collect();
    all.sort();
    assert_eq!(names, all);
    for tool in added {
        let reads_only = reads.contains(&tool["name"].as_str().unwrap());
        assert_eq!(tool["annotations"]["readOnlyHint"], reads_only, "{tool}");
        assert_eq!(tool["annotations"]["destructiveHint"] == true, !reads_only, "{tool}");
    }

    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "kaylee_mail_list_mailboxes" } });
    for origin in [CLAUDE, DEVICE] {
        for token in [None, Some("nonsense")] {
            assert_eq!(kaylee.post_from(origin, token, &body).await.status(), StatusCode::UNAUTHORIZED);
        }
    }
}

#[test]
fn the_running_version_is_recorded() {
    let temp = tempfile::tempdir().unwrap();
    http::record_version(temp.path());
    assert_eq!(fs::read_to_string(temp.path().join("version")).unwrap(), format!("{}\n", crate::VERSION));
    // A folder that is gone is no reason to stop.
    http::record_version(&temp.path().join("missing"));
}
