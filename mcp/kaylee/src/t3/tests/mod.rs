//! The T3 tools, with a fake T3 that keeps threads, questions and sign-ins as the real one does. The fake is here,
//! and the tests are in `sign_in`, `threads`, `machines` and `cleanup`.

mod cleanup;
mod machines;
mod sign_in;
mod threads;

use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Form, Json, Router,
    body::{Body, to_bytes},
    extract::Request,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use regex::Regex;
use reqwest::{StatusCode, Url};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult, PaginatedRequestParams,
        ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    T3,
    client::Client,
    login::{Login, SignIn, file},
    pairing, show_links, show_machine,
};
use crate::{
    Refusal, config,
    tests::fixtures::{approve, approve_machine, switch_tool},
    tests::{Kaylee, LOG, listen},
};

const TOKEN: &str = "t3-secret-token";
/// The pairing code that the fake T3 takes, once.
const PAIRING: &str = "SECRETPAIRING";
/// T3's id for the other machine.
const BRIDGE: &str = "291830e0-c85c-4b9b-be22-95f586487e55";
const DAY: u64 = 24 * 60 * 60;
const FULL: &str = "orchestration:read orchestration:operate settings:write source-control:write";

/// The thread tools, each with arguments that are fine apart from the thread.
fn thread_tools(thread: &str) -> [(&'static str, Value); 4] {
    [
        ("kaylee_t3_get_thread", json!({ "thread_id": thread })),
        ("kaylee_t3_send_message", json!({ "thread_id": thread, "message": "Go on" })),
        ("kaylee_t3_stop_thread", json!({ "thread_id": thread })),
        ("kaylee_t3_settle_thread", json!({ "thread_id": thread })),
    ]
}

/// The others, with arguments that work on the other machine.
fn other_tools_there() -> [(&'static str, Value); 5] {
    other_tools().map(|(tool, mut arguments)| {
        arguments["machine"] = "bridge".into();
        if arguments["project_name"].is_string() {
            arguments["project_name"] = "garden".into();
        }
        (tool, arguments)
    })
}

/// The others, with arguments that work.
fn other_tools() -> [(&'static str, Value); 5] {
    [
        ("kaylee_t3_start_thread", json!({ "project_name": "kaylee", "title": "t", "prompt": "p" })),
        ("kaylee_t3_start_scratch_thread", json!({ "title": "t", "prompt": "p" })),
        ("kaylee_t3_list_threads", json!({ "project_name": "kaylee" })),
        ("kaylee_t3_search_threads", json!({ "query": "title" })),
        ("kaylee_t3_list_models", json!({})),
    ]
}

#[derive(Clone)]
pub struct FakeT3 {
    pub url: String,
    home: PathBuf,
    state: Arc<Mutex<State>>,
    /// The T3 on the other machine. It has a thread `thread-1` too, and projects with names from here.
    bridge: Option<Box<FakeT3>>,
}

#[derive(Default)]
struct State {
    threads: Vec<Value>,
    items: HashMap<String, Vec<Value>>,
    questions: Value,
    calls: Vec<(String, Value)>,
    /// The launches and messages that were done, by request id.
    done: HashMap<String, Value>,
    tokens: Vec<String>,
    /// How many tokens it has given, so that no two are the same.
    given: usize,
    /// So many times this tool does its work and then says that it failed.
    fail: (String, usize),
    /// So many answers to this tool get lost on the way, after it has done its work.
    lose: (String, usize),
    /// This tool refuses with this code and message, and does nothing.
    no: Option<(&'static str, &'static str, &'static str)>,
    /// The other machine goes off once it has done this tool's work.
    off_after: String,
    /// What `t3_environment_links` lists. Without any, T3 hides that tool.
    links: Option<Vec<Value>>,
    /// The projects on the other machine, by id and folder. The host has fixed ones.
    projects: Vec<(&'static str, &'static str)>,
    /// What the owner chooses on the approval page.
    scope: String,
    /// What was sent to approve a sign-in with a pairing code.
    decisions: Vec<Value>,
    /// What the owner approved, by the names that the token request uses, with the challenge for its verifier.
    approved: Option<HashMap<&'static str, String>>,
}

impl FakeT3 {
    /// A T3 with Kaylee signed in for 30 days, one thread `thread-1` in the project kaylee, and others that
    /// she may not see.
    pub async fn start(home: &Path) -> FakeT3 {
        let mut t3 = FakeT3 { url: String::new(), home: home.into(), state: Arc::default(), bridge: None };
        t3.bridge = Some(FakeT3::bridge().into());
        t3.link("reachable", Value::Null);
        t3.lock().tokens = vec![TOKEN.into()];
        t3.lock().scope = FULL.into();
        let nothing = json!({});
        t3.add("thread-1", "p-kaylee", json!({ "title": "One", "creationSource": "web" }));
        t3.add("other-project", "p-secret", nothing.clone());
        t3.add("same-title", "p-elsewhere", nothing.clone());
        t3.add("scratch-mcp", "p-scratch", json!({ "title": "Scratch" }));
        t3.add("scratch-app", "p-scratch", json!({ "creationSource": "web" }));
        t3.add("scratch-fork", "p-scratch", json!({ "parentThreadId": "scratch-app", "relationshipToParent": "fork" }));
        t3.add("thread:import:0a1b", "p-scratch", nothing);
        t3.add("handed-over", "p-scratch", json!({ "delegatedFrom": { "environmentId": "other", "threadId": "x" } }));

        let fake = t3.clone();
        let service = StreamableHttpService::new(
            move || Ok(fake.clone()),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        let (gate, token, revoke, decide) = (t3.clone(), t3.clone(), t3.clone(), t3.clone());
        let app = Router::new()
            .route_service("/mcp", service)
            .route_layer(middleware::from_fn(move |request, next| gate.clone().gate(request, next)))
            .route(
                "/oauth/mcp/register",
                post(async |Json(new): Json<Value>| {
                    assert_eq!(new["client_name"], "Kaylee");
                    (StatusCode::CREATED, Json(json!({ "client_id": "client-1" })))
                }),
            )
            .route("/oauth/mcp/decision", post(async move |Json(asked): Json<Value>| decide.decide(asked)))
            .route("/oauth/mcp/token", post(async move |Form(form)| token.token(&form)))
            .route(
                "/oauth/mcp/revoke",
                post(async move |Form(form): Form<HashMap<String, String>>| {
                    revoke.lock().tokens.retain(|token| *token != form["token"]);
                }),
            );
        t3.url = format!("{}/mcp", listen(app).await);
        t3.sign_in(TOKEN, 30 * DAY);
        t3
    }

    /// A T3 that only the one on the host talks to.
    fn bridge() -> FakeT3 {
        let t3 = FakeT3 { url: String::new(), home: "/home/box".into(), state: Arc::default(), bridge: None };
        t3.lock().projects = vec![
            ("b-garden", "/home/box/code/garden"),
            ("b-kaylee", "/srv/kaylee/"),
            ("b-twin", "/srv/twin"),
            ("b-twin-2", "/home/box/Twin"),
            ("b-scratch", "/home/box/.t3/scratch"),
            ("b-other-scratch", "/data/t3/scratch"),
            ("b-odd", "/srv/odd\u{1b}[2K"),
            ("b-root", "/"),
        ];
        t3.add("thread-1", "b-garden", json!({ "title": "There" }));
        t3.add("same-name", "b-kaylee", json!({ "title": "Not the one on the host" }));
        t3.add("scratch-mcp", "b-scratch", json!({ "title": "Scratch there" }));
        t3.add("scratch-app", "b-scratch", json!({ "creationSource": "web" }));
        t3.add("thread:import:0a1b", "b-scratch", json!({}));
        t3.add("handed-over", "b-scratch", json!({ "delegatedFrom": { "environmentId": "engine", "threadId": "x" } }));
        t3.add("other-scratch", "b-other-scratch", json!({}));
        t3
    }

    fn there(&self) -> &FakeT3 {
        self.bridge.as_ref().unwrap()
    }

    /// The link to the other machine, as T3 lists it.
    fn link(&self, status: &str, last_error: Value) {
        let ends = chrono::Utc::now() + chrono::Duration::hours(29 * 24 + 1);
        self.lock().links = Some(vec![json!({
            "environmentId": BRIDGE, "label": "Bridge", "status": status, "access": "auto",
            "expiresAt": ends.to_rfc3339(), "lastError": last_error,
        })]);
    }

    /// A call for the other machine, as the T3 on the host passes it on.
    fn pass_on(&self, tool: &str, asked: &Value) -> Result<Value, String> {
        let no = |code: &str, why: &str| Err(json!({ "code": code, "message": why }).to_string());
        let links = self.lock().links.clone().unwrap_or_default();
        let Some(link) = links.iter().find(|link| link["environmentId"] == asked["environmentId"]) else {
            return no("invalid_request", "This environment is not linked to it. Call t3_environment_link.");
        };
        match link["status"].as_str() {
            Some("expired") => no("capability_denied", "The link to Bridge expired. Link it again."),
            Some("unreachable") => no("orchestration_error", "Bridge did not answer at https://100.64.0.9:3773."),
            _ if link["lastError"].is_string() => no("capability_denied", "It was revoked there; link it again."),
            _ => {
                let mut asked = asked.clone();
                asked.as_object_mut().unwrap().remove("environmentId");
                self.there().lock().calls.push((tool.into(), asked.clone()));
                let answer = self.there().answer(tool, &asked);
                if self.lock().off_after == tool {
                    self.link("unreachable", Value::Null);
                }
                answer
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Writes the file that `kaylee t3-login` makes.
    fn sign_in(&self, token: &str, seconds: u64) {
        let path = file(&self.home);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, json!({ "token": token, "expires_at": super::login::now() + seconds }).to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    pub fn calls(&self) -> Vec<(String, Value)> {
        self.lock().calls.clone()
    }

    pub fn calls_to(&self, tool: &str) -> Vec<Value> {
        self.calls().into_iter().filter(|(name, _)| name == tool).map(|(_, arguments)| arguments).collect()
    }

    /// Calls that change something.
    fn changes(&self) -> Vec<(String, Value)> {
        let acts = ["t3_thread_launch", "t3_thread_send", "t3_thread_interrupt", "t3_thread_organize"];
        let is_change = |(name, arguments): &(String, Value)| {
            acts.contains(&name.as_str())
                || arguments["action"] == "respond"
                || (name == "t3_thread_configure" && arguments.as_object().unwrap().len() > 1)
        };
        self.calls().into_iter().filter(is_change).collect()
    }

    /// A completed thread, started through MCP, with some things changed. It has one question and one reply.
    fn add(&self, id: &str, project: &str, change: Value) {
        let mut thread = json!({
            "threadId": id, "projectId": project, "title": "A title", "creationSource": "mcp", "parentThreadId": null,
            "relationshipToParent": null, "status": "completed", "latestRunId": "run-1",
            "providerInstanceId": "claudeAgent", "model": "claude-opus-5-5", "runtimeMode": "full-access",
            "linkedPullRequest": null, "pullRequests": [], "branch": null, "pendingRequestCount": 0, "settled": false,
            "stops": "interrupt_requested", "updatedAt": "2026-12-14T00:00:00Z", "recentRuns": [{ "runId": "run-1", "status": "completed" }],
        });
        thread.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        let items = vec![message("user", "user_message", "Do it"), message("agent", "assistant_message", "Done.")];
        let mut state = self.lock();
        state.threads.retain(|known| known["threadId"] != id);
        state.threads.push(thread);
        state.items.insert(id.into(), items);
    }

    fn set_items(&self, id: &str, items: &[Value]) {
        self.lock().items.insert(id.into(), items.into());
    }

    /// What the owner does in the browser: opens the link and approves. The address they end up at.
    fn approve(&self, link: &str) -> String {
        let link = Url::parse(link).unwrap();
        let get: HashMap<_, _> = link.query_pairs().into_owned().collect();
        assert_eq!(link.as_str().split('?').next(), Some(self.url.replace("/mcp", "/oauth/mcp/authorize").as_str()));
        assert_eq!(
            [&get["response_type"], &get["code_challenge_method"], &get["client_id"]],
            ["code", "S256", "client-1"]
        );
        assert_eq!(get["resource"], self.url);
        let back = get["redirect_uri"].clone();
        self.lock().approved = Some(HashMap::from([
            ("code", "code-1".into()),
            ("code_verifier", get["code_challenge"].clone()),
            ("redirect_uri", back.clone()),
            ("client_id", get["client_id"].clone()),
            ("resource", get["resource"].clone()),
            ("grant_type", "authorization_code".into()),
        ]));
        format!("{back}?code=code-1&state={}&iss=x", get["state"])
    }

    /// T3's answer to an approval with a pairing code. It repeats the code in a refusal, which Kaylee must not.
    fn decide(&self, asked: Value) -> Response {
        self.lock().decisions.push(asked.clone());
        let decision = json!({ "_tag": "pairing-code", "code": PAIRING, "access": "full-access" });
        if asked["decision"] != decision {
            return (StatusCode::BAD_REQUEST, format!("no such code: {}", asked["decision"])).into_response();
        }
        // The address was not known yet when the routes were made.
        let here = FakeT3 { url: asked["authorization"]["resource"].as_str().unwrap().into(), ..self.clone() };
        let asked = asked["authorization"].as_object().unwrap();
        let asked = asked.iter().map(|(name, value)| (name, value.as_str().unwrap()));
        let link = Url::parse_with_params(&here.url.replace("/mcp", "/oauth/mcp/authorize"), asked).unwrap();
        Json(json!({ "redirectTo": here.approve(link.as_str()) })).into_response()
    }

    fn token(&self, form: &HashMap<String, String>) -> Response {
        let mut state = self.lock();
        let Some(approved) = state.approved.take() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let mut form: HashMap<_, _> = form.iter().map(|(name, value)| (name.as_str(), value.clone())).collect();
        let proof = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&form["code_verifier"]));
        form.insert("code_verifier", proof);
        if form != approved {
            return StatusCode::BAD_REQUEST.into_response();
        }
        state.given += 1;
        let token = format!("t3-secret-token-{}", state.given);
        state.tokens.push(token.clone());
        let scope = state.scope.clone();
        Json(json!({ "access_token": token, "token_type": "Bearer", "expires_in": 30 * DAY, "scope": scope }))
            .into_response()
    }

    async fn gate(self, request: Request, next: Next) -> Response {
        let token = request.headers().get("authorization").and_then(|value| value.to_str().ok());
        let token = token.and_then(|value| value.strip_prefix("Bearer ")).unwrap_or_default();
        if !self.lock().tokens.iter().any(|known| known == token) {
            let why = [("www-authenticate", "Bearer error=\"invalid_token\"")];
            return (StatusCode::UNAUTHORIZED, why).into_response();
        }
        let (head, body) = request.into_parts();
        let body = to_bytes(body, usize::MAX).await.unwrap();
        let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
        let answer = next.run(Request::from_parts(head, Body::from(body))).await;
        let is_call = asked["method"] == "tools/call";
        if is_call && self.lock().lose.1 > 0 && asked["params"]["name"] == self.lock().lose.0.as_str() {
            // Let it finish first.
            to_bytes(answer.into_body(), usize::MAX).await.unwrap();
            self.lock().lose.1 -= 1;
            return StatusCode::BAD_GATEWAY.into_response();
        }
        answer
    }

    /// As T3's `t3_project_list`, in two pages.
    fn projects(&self, cursor: &Value) -> Value {
        let project = |id: &str, title: &str, folder: &str| json!({ "id": id, "title": title, "workspaceRoot": self.home.join(folder) });
        if self.bridge.is_none() {
            let all = self.lock().projects.clone();
            // The title could pass for another project.
            let all: Vec<_> = all.iter().map(|(id, folder)| project(id, "kaylee", folder)).collect();
            return json!({ "projects": all, "nextCursor": null });
        }
        if cursor.is_null() {
            let first = [
                project("p-elsewhere", "kaylee", "elsewhere/kaylee"),
                project("p-secret", "secret", "code/secret"),
                project("p-named", "No project", "code/none"),
            ];
            return json!({ "projects": first, "nextCursor": 3 });
        }
        let second = [
            project("p-kaylee", "Something else", "code/kaylee"),
            project("p-aboard", "aboard", "code/aboard"),
            project("p-scratch", "No project", ".t3/scratch"),
        ];
        json!({ "projects": second, "nextCursor": null })
    }

    fn answer(&self, tool: &str, asked: &Value) -> Result<Value, String> {
        if asked["environmentId"].is_string() {
            return self.pass_on(tool, asked);
        }
        if let Some((_, code, why)) = self.lock().no.filter(|(refused, ..)| *refused == tool) {
            return Err(json!({ "code": code, "message": why }).to_string());
        }
        if tool == "t3_project_list" {
            return Ok(self.projects(&asked["cursor"]));
        }
        let mut state = self.lock();
        let id = asked["threadId"].as_str().unwrap_or_default().to_owned();
        let at = state.threads.iter().position(|thread| thread["threadId"] == id.as_str());
        let repeated = asked["clientRequestId"].as_str().and_then(|id| state.done.get(id).cloned());
        if let Some(answer) = repeated
            && state.fail.1 == 0
        {
            return Ok(answer);
        }
        let answer = match tool {
            "t3_environment_links" => {
                json!({ "environmentId": "engine", "links": state.links, "notListed": "Link it." })
            }
            "orchestrator_capabilities" => capabilities(asked["search"].as_str()),
            "t3_thread_list" => {
                let threads = state.threads.iter().filter(|thread| thread["projectId"] == asked["projectId"]);
                json!({ "threads": threads.collect::<Vec<_>>(), "nextCursor": null })
            }
            "t3_thread_search" => {
                assert!(asked["projectId"].is_string(), "this would search every project");
                let threads = state.threads.iter().filter(|thread| thread["projectId"] == asked["projectId"]);
                let mut matches: Vec<_> = threads
                    .map(|thread| {
                        let mut found = json!({
                            "threadId": thread["threadId"], "projectId": thread["projectId"],
                            "title": thread["title"], "source": "title",
                        });
                        if let Some(said) = thread["said"].as_str() {
                            found["source"] = "user".into();
                            found["snippet"] = said.into();
                            found["messageCreatedAt"] = thread["updatedAt"].clone();
                        }
                        found
                    })
                    .collect();
                matches.sort_by_key(|found| found["source"] != "title");
                json!({ "matches": matches })
            }
            "t3_thread_launch" => {
                let scratch = if self.bridge.is_some() { "p-scratch" } else { "b-scratch" };
                let new = format!("thread-{}", state.threads.len() + 1);
                let project = if asked["scratch"] == true { &json!(scratch) } else { &asked["projectId"] };
                // T3 takes the project's default, unless it is asked for a mode.
                let mode = asked["runtimeMode"].as_str().unwrap_or("full-access");
                let mut thread = state.threads[0].clone();
                thread["threadId"] = new.as_str().into();
                thread["projectId"] = project.clone();
                thread["creationSource"] = "mcp".into();
                thread["runtimeMode"] = mode.into();
                thread["modelSelection"] = asked["modelSelection"].clone();
                state.threads.push(thread);
                state.items.insert(new.clone(), Vec::new());
                json!({ "threadId": new, "modelSelection": asked["modelSelection"], "status": "preparing" })
            }
            _ if at.is_none() => {
                let why = format!("Thread {id} was not found.");
                return Err(json!({ "code": "thread_not_found", "message": why }).to_string());
            }
            "t3_thread_read" if asked["itemId"].is_string() => {
                json!({ "thread": {}, "items": [{ "text": "y".repeat(15_000), "nextTextOffset": 35_000 }] })
            }
            "t3_thread_read" => {
                let (thread, items) = (&state.threads[at.unwrap()], &state.items[&id]);
                // A null item stands for the end of the newest page.
                let cut = items.iter().rposition(Value::is_null);
                let (items, earlier) = match (cut, asked["beforePosition"].is_null()) {
                    (Some(cut), true) => (&items[cut + 1..], json!(cut)),
                    (Some(cut), false) => (&items[..cut], Value::Null),
                    (None, _) => (&items[..], Value::Null),
                };
                let runs = &thread["recentRuns"];
                json!({ "thread": thread, "items": items, "recentRuns": runs, "earlierPosition": earlier })
            }
            "t3_thread_configure" => {
                let thread = &state.threads[at.unwrap()];
                json!({ "modelSelection": thread["modelSelection"], "runtimeMode": thread["runtimeMode"] })
            }
            "t3_pending_request" if asked["action"] == "list" => {
                let thread = &state.threads[at.unwrap()];
                let [old, live] = ["oldQuestions", "pendingQuestionRequestIds"].map(|name| thread[name].as_array());
                json!({ "requestIds": old.into_iter().chain(live).flatten().collect::<Vec<_>>() })
            }
            "t3_pending_request" if asked["action"] == "read" => json!({ "questions": state.questions }),
            "t3_thread_send" => json!({ "delivery": "started" }),
            "t3_thread_interrupt" => json!({ "status": state.threads[at.unwrap()]["stops"] }),
            "t3_pending_request" | "t3_thread_organize" => json!({ "sequence": 1 }),
            _ => panic!("Kaylee has no business calling {tool}"),
        };
        if let Some(request) = asked["clientRequestId"].as_str() {
            state.done.insert(request.into(), answer.clone());
        }
        if state.fail.1 > 0 && state.fail.0 == tool {
            state.fail.1 -= 1;
            return Err("The operation could not be completed.".into());
        }
        Ok(answer)
    }
}

impl ServerHandler for FakeT3 {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    /// Those that T3 always has.
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let names = [
            "t3_thread_launch",
            "t3_thread_send",
            "t3_thread_interrupt",
            "t3_thread_organize",
            "t3_pending_request",
            "t3_thread_list",
            "t3_thread_read",
            "t3_thread_configure",
            "t3_thread_search",
            "t3_project_list",
            "orchestrator_capabilities",
        ];
        Ok(ListToolsResult::with_all_items(names.map(|name| Tool::new(name, "", serde_json::Map::new())).into()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = json!(request.arguments);
        self.lock().calls.push((request.name.to_string(), arguments.clone()));
        if request.name == "t3_environment_links" && self.lock().links.is_none() {
            return Err(ErrorData::invalid_params("Tool 't3_environment_links' not found", None));
        }
        Ok(match self.answer(&request.name, &arguments) {
            Ok(answer) => CallToolResult::structured(answer),
            Err(why) => CallToolResult::error(vec![ContentBlock::text(why)]),
        }
        .into())
    }
}

fn message(by: &str, kind: &str, text: &str) -> Value {
    json!({ "itemId": "item-1", "type": kind, "createdBy": by, "runId": "run-1", "text": text, "nextTextOffset": null })
}

fn capabilities(search: Option<&str>) -> Value {
    let effort = |id: &str| json!([{ "id": "fast", "values": [true] }, { "id": id, "values": ["low", "high"], "default": "low" }]);
    let hidden = match search {
        Some("claude-old-1") => json!([{ "id": "claude-old-1" }]),
        Some(_) => json!([]),
        None => json!([
            { "id": "claude-opus-5-5", "label": "Opus", "options": effort("effort") },
            { "id": "claude-haiku-5-5", "options": [{ "id": "thinking", "values": [false, true], "default": true }] },
        ]),
    };
    let provider = |id: &str, works: bool, models: Value| json!({ "providerInstanceId": id, "displayName": null, "models": models, "canRunChildTask": works });
    let mut claude = provider("claudeAgent", true, hidden);
    claude["omittedModels"] = 1.into();
    let mut gemini = provider("antigravity", true, json!([{ "id": "gemini-x", "options": effort("thought_level") }]));
    gemini["runtimeModes"] = json!(["approval-required", "auto", "full-access"]);
    let codex = provider("codex", true, json!([{ "id": "gpt-x", "options": effort("reasoningEffort") }]));
    let mut careful = provider("careful", true, json!([{ "id": "slow", "options": effort("variant") }]));
    careful["runtimeModes"] = json!(["approval-required"]);
    json!({ "providers": [claude, gemini, codex, careful, provider("cursor", false, json!([{ "id": "c" }]))] })
}

/// Git in `folder`, without the settings of whoever runs the tests. Its output.
pub fn git(folder: &Path, args: &[&str]) -> String {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap()
}

/// Makes an approved folder of the test a real Git project, with one commit on main.
pub fn real_project(folder: &Path) {
    fs::remove_dir_all(folder.join(".git")).unwrap();
    git(folder, &["init", "-q", "-b", "main"]);
    fs::write(folder.join("README"), "Hello\n").unwrap();
    git(folder, &["add", "README"]);
    git(folder, &["commit", "-q", "-m", "First"]);
}

/// The thread ids in a list or in matches.
fn ids(result: &Value, field: &str) -> Vec<String> {
    let mut all: Vec<String> =
        result[field].as_array().unwrap().iter().map(|one| one["thread_id"].as_str().unwrap().into()).collect();
    all.sort();
    all
}
