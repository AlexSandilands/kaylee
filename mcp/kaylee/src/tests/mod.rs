//! The whole server over HTTP, with a fake AuthKit, a fake T3 and a fake Aboard. Here: the server under test and
//! the fake Aboard, which every test file below uses. `fixtures` runs the root script on folders of the test's own.

mod access;
mod finance;
pub mod fixtures;
mod root_script;
mod switches;
mod tool_names;
mod work;

use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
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

use self::fixtures::{command_line, fake_projects, mail_settings, make_pipe, run_script, switch_tool};
use crate::{
    Refusal,
    auth::Auth,
    config::{Config, Limits, MailConfig},
    http,
    mail::Mail,
    projects::Projects,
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
