//! The whole server over HTTP, with a fake AuthKit, a fake T3 and a fake Aboard.

use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::get};
use jsonwebtoken::{
    Algorithm, EncodingKey, Header, encode, get_current_timestamp,
    jwk::{Jwk, JwkSet, PublicKeyUse},
};
use reqwest::{Response, StatusCode};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ServerCapabilities, ServerConfig},
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

use crate::{
    Refusal,
    auth::Auth,
    config::{Config, Limits, MailConfig},
    http,
    mail::Mail,
    projects::{
        Projects,
        tests::{command_line, fake_projects, make_pipe, run_script, switch_tool},
    },
    switches::{RENAMED, Switches},
    t3::tests::FakeT3,
    tools,
};

const OWNER: &str = "user_01OWNER";
const ISSUER: &str = "https://example.authkit.app";
const URL: &str = "https://host.example.ts.net/mcp";

/// How Tailscale marks a request of Claude's, through Funnel, and one from a device on the tailnet.
const CLAUDE: &[(&str, &str)] = &[(FUNNEL, "?1"), (FROM, "160.79.104.10")];
const DEVICE: &[(&str, &str)] = &[(FROM, "100.101.102.103")];
const FUNNEL: &str = "Tailscale-Funnel-Request";
const FROM: &str = "X-Forwarded-For";

/// The MCP version that sends what it is about in `_meta` and again in headers, with no `initialize` first.
const NEW_MCP: &str = "2026-07-28";
const VERSION: &str = "MCP-Protocol-Version";
const METHOD: &str = "Mcp-Method";
const NAME: &str = "Mcp-Name";

/// What the tools of all tests logged.
pub static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub struct Kaylee {
    pub temp: TempDir,
    address: String,
    key: EncodingKey,
    board: Board,
    pub t3: FakeT3,
    pub projects: Projects,
    /// What the fake AuthKit publishes.
    published: Arc<Mutex<JwkSet>>,
}

impl Kaylee {
    /// Two approved projects, and the given settings on top of the ones that are always needed.
    pub async fn start(settings: &[(&str, &str)]) -> Kaylee {
        let temp = tempfile::tempdir().unwrap();
        let projects = fake_projects(temp.path(), &["kaylee", "aboard"]);
        let key = rsa_key();
        let published = Arc::new(Mutex::new(JwkSet { keys: vec![public(&key, "k1")] }));
        let keys = published.clone();
        let keys = get(move || async move { Json(keys.lock().unwrap().clone()) });
        let keys = listen(Router::new().route("/jwks", keys)).await;

        let board = Board { code: temp.path().canonicalize().unwrap().join("code"), calls: Arc::default() };
        let fake = board.clone();
        let fake = StreamableHttpService::new(
            move || Ok(fake.clone()),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        let board_address = listen(Router::new().route_service("/mcp", fake)).await;

        let t3 = FakeT3::start(&temp.path().canonicalize().unwrap()).await;
        let mut env: HashMap<&str, String> = HashMap::from([
            ("HOME", temp.path().canonicalize().unwrap().display().to_string()),
            ("KAYLEE_PUBLIC_URL", URL.into()),
            ("KAYLEE_AUTHKIT_URL", ISSUER.into()),
            ("KAYLEE_OWNER_ID", OWNER.into()),
            ("KAYLEE_ABOARD_URL", format!("{board_address}/mcp")),
            ("KAYLEE_T3_URL", t3.url.clone()),
        ]);
        env.extend(settings.iter().map(|(name, value)| (*name, value.to_string())));
        let config = Config::load(|name| env.get(name).cloned()).unwrap();
        let auth = Auth::new(&config).with_keys_from(format!("{keys}/jwks"));
        let address = listen(http::app(&config, auth, http::kaylee(&config, projects.clone()))).await;
        Kaylee { temp, address, key, board, t3, projects, published }
    }

    fn token(&self, change: Value) -> String {
        token(&self.key, change)
    }

    async fn post(&self, token: Option<&str>, body: &Value) -> Response {
        self.post_from(CLAUDE, token, body).await
    }

    async fn post_from(&self, origin: &[(&str, &str)], token: Option<&str>, body: &Value) -> Response {
        let mut request = reqwest::Client::new()
            .post(format!("{}/mcp", self.address))
            .header("Host", "host.example.ts.net")
            .header("Accept", "application/json, text/event-stream")
            .json(body);
        for (name, value) in origin {
            request = request.header(*name, *value);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send().await.unwrap()
    }

    pub async fn ask(&self, method: &str, params: Value) -> Value {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let answer = self.post(Some(&self.token(json!({}))), &body).await;
        assert_eq!(answer.status(), StatusCode::OK);
        answer.json::<Value>().await.unwrap()["result"].clone()
    }

    /// Asks as `NEW_MCP` does, with headers that match the body except for the given ones.
    async fn ask_new(&self, method: &str, params: Value, other: &[(&str, &str)]) -> (StatusCode, Value) {
        self.ask_version(NEW_MCP, method, params, other).await
    }

    async fn ask_version(
        &self,
        version: &str,
        method: &str,
        mut params: Value,
        other: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let mut headers = HashMap::from([(VERSION, version), (METHOD, method)]);
        let name = params["name"].as_str().map(str::to_owned);
        if let Some(name) = &name {
            headers.insert(NAME, name);
        }
        headers.extend(other.iter().copied());
        let headers: Vec<_> = CLAUDE.iter().copied().chain(headers).collect();

        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": version,
            "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let answer = self.post_from(&headers, Some(&self.token(json!({}))), &body).await;
        (answer.status(), answer.json().await.unwrap())
    }

    pub async fn tools(&self) -> Vec<String> {
        let tools = self.ask("tools/list", json!({})).await;
        tools["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().into()).collect()
    }

    /// The tool's result, or why it refused.
    pub async fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let result = self.ask("tools/call", json!({ "name": tool, "arguments": arguments })).await;
        let text = result["content"][0]["text"].as_str().unwrap();
        if result["isError"] == true { Err(text.into()) } else { Ok(serde_json::from_str(text).unwrap()) }
    }
}

pub async fn listen(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    address
}

fn rsa_key() -> EncodingKey {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256).unwrap();
    EncodingKey::from_rsa_pem(key.serialize_pem().as_bytes()).unwrap()
}

fn public(key: &EncodingKey, id: &str) -> Jwk {
    let mut public = Jwk::from_encoding_key(key, Algorithm::RS256).unwrap();
    public.common.key_id = Some(id.into());
    public
}

/// A token as AuthKit makes it, with some claims changed.
fn token(key: &EncodingKey, change: Value) -> String {
    token_by(key, "k1", change)
}

fn token_by(key: &EncodingKey, id: &str, change: Value) -> String {
    let mut claims =
        json!({ "iss": ISSUER, "aud": URL, "sub": OWNER, "exp": get_current_timestamp() + 300, "client_id": "c" });
    claims.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    claims.as_object_mut().unwrap().retain(|_, value| !value.is_null());
    let header = Header { kid: Some(id.into()), ..Header::new(Algorithm::RS256) };
    encode(&header, &claims, key).unwrap()
}

/// Answers like Aboard, and remembers what it was asked.
#[derive(Clone)]
struct Board {
    code: PathBuf,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Board {
    fn calls_to(&self, tool: &str) -> Vec<Value> {
        let calls = self.calls.lock().unwrap();
        calls.iter().filter(|(name, _)| name == tool).map(|(_, arguments)| arguments.clone()).collect()
    }
}

impl ServerHandler for Board {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = json!(request.arguments);
        let text = match (request.name.as_ref(), arguments["task"].as_str()) {
            ("create_task", _) => "Created task #7 in Planned.".into(),
            ("get_task", Some("#7")) => self.task("Title", "Planned", "kaylee", "Autopilot: flagged off"),
            ("get_task", Some("#8")) => self.task("Title", "Planned", "kaylee", "Auto-merge: on (merge_task_pr, or"),
            // The same name as an approved project, in another folder.
            ("get_task", Some("#9")) => self.task("Title", "Planned", "elsewhere/kaylee", "Priority: yes"),
            ("get_task", Some("#10")) => self.task("Not [Planned]", "Done", "kaylee", "Priority: yes"),
            ("get_task", Some("#11")) => {
                let fake = self.task("Title", "Planned", "kaylee", "");
                self.task(&fake, "Planned", "elsewhere", "Priority: yes")
            }
            _ => "ok".into(),
        };
        self.calls.lock().unwrap().push((request.name.to_string(), arguments));
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
    }
}

impl Board {
    /// The shape of `get_task` in Aboard's `apps/server/src/mcp/format.ts`.
    fn task(&self, title: &str, status: &str, folder: &str, flag: &str) -> String {
        let (name, folder) = (folder.rsplit('/').next().unwrap(), self.code.join(folder));
        format!(
            "#1 {title} [{status}]\nProject: {name} ({})  ·  task id: 0b5e7c1c-5d0f-4c55-9a53-111111111111\n\
             Labels: backend\n{flag}\nProgress: 0/2 steps\n\nDescription:\nProject: kaylee (/code/kaylee)",
            folder.display()
        )
    }
}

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
    let file = |name: &str| {
        let path = temp.path().join(name);
        fs::write(&path, "x").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path.display().to_string()
    };
    let (password, certificate) = (file("password"), file("cert.pem"));
    let settings = [
        ("KAYLEE_MAIL_USERNAME", "owner"),
        ("KAYLEE_MAIL_PASSWORD_FILE", &password),
        ("KAYLEE_MAIL_CERT_FILE", &certificate),
    ];
    let without = Kaylee::start(&[]).await.tools().await;
    assert!(!without.iter().any(|tool| tool.contains("mail")), "{without:?}");

    // Setting mail up adds these four, all marked read-only, and nothing else.
    let kaylee = Kaylee::start(&settings).await;
    let tools = kaylee.ask("tools/list", json!({})).await["tools"].as_array().unwrap().clone();
    let added: Vec<_> = tools.iter().filter(|tool| !without.iter().any(|name| tool["name"] == **name)).collect();
    let names: Vec<_> = added.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["kaylee_mail_list", "kaylee_mail_list_mailboxes", "kaylee_mail_read", "kaylee_mail_search"]);
    assert!(added.iter().all(|tool| tool["annotations"]["readOnlyHint"] == true));

    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "kaylee_mail_list_mailboxes" } });
    for origin in [CLAUDE, DEVICE] {
        for token in [None, Some("nonsense")] {
            assert_eq!(kaylee.post_from(origin, token, &body).await.status(), StatusCode::UNAUTHORIZED);
        }
    }
}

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
    let defaults = Limits { starts: 30, messages: 60, new_tasks: 30 };
    let names = ["KAYLEE_STARTS_PER_HOUR", "KAYLEE_MESSAGES_PER_HOUR", "KAYLEE_NEW_TASKS_PER_HOUR"];

    assert_eq!(load(&[]).ok().unwrap(), defaults);
    // An empty one is as good as none.
    assert_eq!(load(&names.map(|name| (name, " "))).ok().unwrap(), defaults);
    let changed = load(&[(names[0], "5"), (names[1], " 200 "), (names[2], "0")]);
    assert_eq!(changed.ok().unwrap(), Limits { starts: 5, messages: 200, new_tasks: 0 });
    for name in names {
        for bad in ["ten", "-1", "1.5", "99999999999999999999"] {
            let Err(Refusal(why)) = load(&[(name, bad)]) else { panic!("{name}={bad} was taken") };
            assert_eq!(why, format!("{name} must be a whole number in range"));
        }
    }
}

#[test]
fn a_used_up_limit_says_when_it_frees_up() {
    let limit = crate::limit::Limit::new(2, "messages", "KAYLEE_MESSAGES_PER_HOUR");
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let used_up = |wait: &str| {
        format!(
            "Kaylee's limit of 2 messages per hour (KAYLEE_MESSAGES_PER_HOUR) is used up; \
             the next one frees up in {wait}"
        )
    };
    let refused = |seconds| {
        let Err(Refusal(why)) = limit.check_at(after(seconds)) else { panic!("room after {seconds}s") };
        why
    };
    limit.take_at(after(0)).ok().unwrap();
    // Asking for room does not count.
    limit.check_at(after(600)).ok().unwrap();
    limit.take_at(after(600)).ok().unwrap();

    // The oldest one counts for an hour. Part of a minute is a whole one.
    for (seconds, wait) in [(600, "50 minutes"), (601, "50 minutes"), (3540, "1 minute"), (3599, "1 minute")] {
        assert_eq!(refused(seconds), used_up(wait), "after {seconds}s");
    }
    assert!(limit.take_at(after(3599)).is_err());
    // Now there is room for one, and then the second one is the oldest.
    limit.take_at(after(3600)).ok().unwrap();
    assert_eq!(refused(3600), used_up("10 minutes"));
}

#[test]
fn a_limit_of_0_allows_none() {
    let limit = crate::limit::Limit::new(0, "agent starts", "KAYLEE_STARTS_PER_HOUR");
    let why = "Kaylee's limit of agent starts is 0 per hour (KAYLEE_STARTS_PER_HOUR), so none are allowed";
    let now = Instant::now();
    for refused in [limit.check_at(now), limit.take_at(now)] {
        let Err(Refusal(said)) = refused else { panic!("room for one") };
        assert_eq!(said, why);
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

#[test]
fn only_root_can_change_something_with_the_script() {
    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &[]);
    let etc = projects.list.parent().unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    // Nothing is left behind where nothing was changed.
    assert!(switch_tool(&projects, "on", "kaylee_mail_read").contains("already on"));
    for args in [&["tool", "off", "kaylee_mail_read"][..], &["approve", "kaylee"], &["approve-machine", "b", "id"]] {
        assert!(command_line(&projects, 1000, args).contains("run it with sudo"), "{args:?}");
    }
    for args in [
        &["tool"][..],
        &["tool", "kaylee_mail_read"],
        &["tool", "maybe", "kaylee_mail_read"],
        &["approve"],
        &["approve-machine", "bridge"],
        &["approve-machine", "bridge", "id", "all"],
        &["approve-machine", "bridge", "id", "scratch", "x"],
    ] {
        assert!(command_line(&projects, 0, args).starts_with("usage"), "{args:?}");
    }
    // Everything else, the setup above all, is refused as root. As the owner it is passed on.
    for (args, runs) in [
        (&["serve"][..], "/usr/lib/kaylee/kaylee-server ['kaylee', 'serve']"),
        (&[], "/usr/lib/kaylee/kaylee-server ['kaylee']"),
        (&["setup", "rc"], "/usr/lib/kaylee/setup.sh ['setup.sh', 'setup', 'rc']"),
        (&["status"], "/usr/lib/kaylee/service.sh ['service.sh', 'status']"),
        (&["restart", "mcp"], "/usr/lib/kaylee/service.sh ['service.sh', 'restart', 'mcp']"),
        (&["remove"], "/usr/lib/kaylee/service.sh ['service.sh', 'remove']"),
        (&["unlock-mail"], "/usr/lib/kaylee/unlock-mail.sh ['unlock-mail.sh']"),
        (&["claude-mail", "Any news?"], "/usr/lib/kaylee/claude-mail.sh ['claude-mail.sh', 'Any news?']"),
    ] {
        assert!(command_line(&projects, 0, args).contains("only `approve`, `approve-machine` and `tool`"), "{args:?}");
        assert_eq!(command_line(&projects, 1000, args), format!("runs {runs}\n"));
    }
    assert!(!etc.exists());

    assert!(command_line(&projects, 0, &["approve", "kaylee"]).contains("Approved kaylee"));
    for (more, scratch) in [(&[][..], "False"), (&["scratch"], "True")] {
        let said = command_line(&projects, 0, &[&["approve-machine", "bridge", "id"], more].concat());
        assert!(said.contains("Approved bridge") && said.contains(scratch), "{said}");
    }
    assert!(switch_tool(&projects, "off", "kaylee_mail_read").contains("now off"));
    // The server can read it, whatever root's umask is, and only root can take the lock.
    assert_eq!((mode(etc), mode(&etc.join("disabled-tools")), mode(&etc.join("lock"))), (0o755, 0o644, 0o600));
}

#[test]
fn the_running_version_is_recorded() {
    let temp = tempfile::tempdir().unwrap();
    http::record_version(temp.path());
    assert_eq!(fs::read_to_string(temp.path().join("version")).unwrap(), format!("{}\n", crate::VERSION));
    // A folder that is gone is no reason to stop.
    http::record_version(&temp.path().join("missing"));
}

#[test]
fn other_programs_cannot_block_the_script() {
    let temp = tempfile::tempdir().unwrap();
    let projects = fake_projects(temp.path(), &["kaylee"]);
    let etc = projects.list.parent().unwrap();
    let lock = etc.join("lock");
    let switch = |switch: &str| switch_tool(&projects, switch, "kaylee_mail_read");

    // Anyone can open these two, and so lock them.
    let open = [etc, &projects.list].map(|path| fs::File::open(path).unwrap());
    open.iter().for_each(|file| file.lock().unwrap());
    assert!(switch("off").contains("now off"));

    let other_run = fs::File::open(&lock).unwrap();
    other_run.lock().unwrap();
    assert!(switch("on").contains("already running"));
    drop(other_run);
    assert!(switch("on").contains("now on"));

    fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(switch("off").contains("only root can open"));
    fs::remove_file(&lock).unwrap();
    symlink(&projects.list, &lock).unwrap();
    assert!(switch("off").contains("cannot be opened"));
    fs::remove_file(&lock).unwrap();
    make_pipe(&lock);
    assert!(switch("off").contains("only root can open"));
    assert!(Switches::beside(&projects).names().unwrap().is_empty());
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

#[test]
fn every_tool_is_named_by_the_rule() {
    // The rule is in AGENTS.md. A new area is added here and there.
    let rule = regex::Regex::new("^kaylee_(t3|aboard|projects|mail)_[a-z0-9]+(_[a-z0-9]+)*$").unwrap();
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
