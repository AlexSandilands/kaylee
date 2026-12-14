//! Talks to T3 Code's MCP server on this machine.
//!
//! That server can change projects, settings and much else, and Kaylee's sign-in allows all of it. So
//! only the tools named here can be called, and the arguments are built in this module's parent.

use std::{
    error::Error,
    path::{Path, PathBuf},
    time::Duration,
};

use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, CallToolResult},
    service::{ClientInitializeError, RoleClient, RunningService, ServiceError},
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::{AuthRequiredError, StreamableHttpClientTransportConfig},
    },
};
use serde_json::Value;

use super::login::{self, SignIn};
use crate::{Refusal, Result, refuse};

/// These add up to less than the whole request may take: see `MAX_TIME` in `http.rs`.
const CONNECT: Duration = Duration::from_secs(5);
const READ: Duration = Duration::from_secs(15);
const ACT: Duration = Duration::from_secs(40);
const BEFORE_RETRY: Duration = Duration::from_secs(2);

pub const CHANGED: &str = "T3 gave an answer Kaylee does not understand; was it updated?";
const UNREACHABLE: &str = "cannot reach T3 on the host; check there that the T3 server is running";
const ENDED: &str = "T3 no longer accepts Kaylee's sign-in. The owner has to run `kaylee t3-login` on the host";

/// Every T3 tool that Kaylee can call. `docs/kaylee-mcp.md` says what each one is for.
#[derive(Clone, Copy)]
pub enum Tool {
    Launch,
    Send,
    Interrupt,
    /// Only to settle, and to undo that.
    Organize,
    PendingRequest,
    List,
    Read,
    /// Only to read what a thread runs with. Given a model, it would change that.
    Configure,
    Search,
    Projects,
    Capabilities,
}

impl Tool {
    const ALL: [Tool; 11] = [
        Tool::Launch,
        Tool::Send,
        Tool::Interrupt,
        Tool::Organize,
        Tool::PendingRequest,
        Tool::List,
        Tool::Read,
        Tool::Configure,
        Tool::Search,
        Tool::Projects,
        Tool::Capabilities,
    ];

    fn name(self) -> &'static str {
        match self {
            Tool::Launch => "t3_thread_launch",
            Tool::Send => "t3_thread_send",
            Tool::Interrupt => "t3_thread_interrupt",
            Tool::Organize => "t3_thread_organize",
            Tool::PendingRequest => "t3_pending_request",
            Tool::List => "t3_thread_list",
            Tool::Read => "t3_thread_read",
            Tool::Configure => "t3_thread_configure",
            Tool::Search => "t3_thread_search",
            Tool::Projects => "t3_project_list",
            Tool::Capabilities => "orchestrator_capabilities",
        }
    }
}

pub enum Failure {
    /// Kaylee did not get to ask, so nothing happened.
    NotAsked(Refusal),
    /// T3 said no. For a tool that changes something, that alone does not mean that nothing was done: T3 also
    /// fails like this after the change, while it gathers the answer.
    Refused(Refusal),
    /// No answer, so it may have happened or not.
    Lost,
}

#[derive(Clone)]
pub struct Client {
    url: String,
    file: PathBuf,
    http: reqwest::Client,
}

impl Client {
    pub fn new(url: &str, home: &Path) -> Self {
        // No proxy from the environment, as the token is for this machine only.
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .build()
            .expect("the HTTP client starts");
        Client { url: url.into(), file: login::file(home), http }
    }

    pub fn sign_in(&self) -> Result<SignIn> {
        SignIn::read(&self.file)
    }

    pub async fn read(&self, tool: Tool, arguments: Value) -> Result<Value> {
        self.ask(tool, arguments, READ).await.map_err(|failure| match failure {
            Failure::NotAsked(why) | Failure::Refused(why) => why,
            Failure::Lost => Refusal("T3 did not answer; try again later".into()),
        })
    }

    /// For a caller that has to know why there is no answer.
    pub async fn try_read(&self, tool: Tool, arguments: Value) -> Result<Value, Failure> {
        self.ask(tool, arguments, READ).await
    }

    /// For tools that change something. `check` tells the caller where to look when the outcome is not known.
    pub async fn act(&self, tool: Tool, arguments: Value, check: &str) -> Result<Value> {
        self.ask(tool, arguments, ACT).await.or_else(|failure| unsure(failure, check))
    }

    /// Like `act`, for tools that do a request only once however often it comes, and then give the same
    /// answer again. So this asks twice before it gives up.
    pub async fn act_once(&self, tool: Tool, mut arguments: Value, check: &str) -> Result<Value> {
        arguments["clientRequestId"] = format!("kaylee-{:032x}", rand::random::<u128>()).into();
        match self.ask(tool, arguments.clone(), ACT).await {
            Ok(answer) => return Ok(answer),
            Err(Failure::NotAsked(why)) => return Err(why),
            Err(Failure::Refused(_)) => {}
            Err(Failure::Lost) => tokio::time::sleep(BEFORE_RETRY).await,
        }
        self.ask(tool, arguments, ACT).await.or_else(|failure| match failure {
            // Not asked again, but it was the first time.
            Failure::NotAsked(_) => unsure(Failure::Lost, check),
            failure => unsure(failure, check),
        })
    }

    /// For `kaylee check`.
    pub async fn check(&self) -> Result<String> {
        let t3 = self.connect().await?;
        let tools = tokio::time::timeout(READ, t3.list_all_tools()).await;
        close(t3).await;
        let Ok(Ok(tools)) = tools else { return refuse("T3 did not answer") };
        let missing = |tool: &Tool| !tools.iter().any(|known| known.name == tool.name());
        match Tool::ALL.iter().find(|tool| missing(tool)) {
            None => Ok("has the tools Kaylee uses".into()),
            Some(tool) => refuse(format!("T3 has no {}; was it updated?", tool.name())),
        }
    }

    /// One call, on a new connection, as T3 is local and may restart.
    async fn ask(&self, tool: Tool, arguments: Value, time: Duration) -> Result<Value, Failure> {
        let t3 = self.connect().await.map_err(Failure::NotAsked)?;
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        let request = CallToolRequestParams::new(tool.name()).with_arguments(arguments);
        let answer = tokio::time::timeout(time, t3.call_tool(request)).await;
        close(t3).await;
        match answer {
            Ok(Ok(answer)) => read(answer),
            Ok(Err(ServiceError::McpError(error))) => refused(&error.message),
            _ => Err(Failure::Lost),
        }
    }

    async fn connect(&self) -> Result<RunningService<RoleClient, ()>> {
        let sign_in = self.sign_in()?;
        let config = StreamableHttpClientTransportConfig::with_uri(self.url.clone()).auth_header(sign_in.token());
        let transport = StreamableHttpClientTransport::with_client(self.http.clone(), config);
        match tokio::time::timeout(CONNECT, ().serve(transport)).await {
            Ok(Ok(t3)) => Ok(t3),
            Ok(Err(error)) if is_signed_out(&error) => refuse(ENDED),
            _ => refuse(UNREACHABLE),
        }
    }
}

async fn close(t3: RunningService<RoleClient, ()>) {
    let _ = tokio::time::timeout(Duration::from_secs(1), t3.cancel()).await;
}

fn read(answer: CallToolResult) -> Result<Value, Failure> {
    let text: Vec<_> = answer.content.iter().filter_map(|block| Some(block.as_text()?.text.as_str())).collect();
    let text = text.join("\n");
    if answer.is_error == Some(true) {
        return refused(&text);
    }
    Ok(answer.structured_content.or_else(|| serde_json::from_str(&text).ok()).unwrap_or_default())
}

fn unsure<T>(failure: Failure, check: &str) -> Result<T> {
    match failure {
        Failure::NotAsked(why) => Err(why),
        Failure::Refused(Refusal(why)) => refuse(format!("{why}\nUnless that means that nothing was done, {check}")),
        Failure::Lost => refuse(format!("T3 did not answer, so it may have been done: {check}")),
    }
}

fn refused<T>(why: &str) -> Result<T, Failure> {
    let why: String = why.chars().take(500).collect();
    Err(Failure::Refused(Refusal(format!("T3 refused: {why}"))))
}

/// Whether T3 answered that the token is not, or no longer, good.
fn is_signed_out(error: &ClientInitializeError) -> bool {
    let ClientInitializeError::TransportError { error, .. } = error else { return false };
    let mut cause: Option<&(dyn Error + 'static)> = Some(error.error.as_ref());
    while let Some(error) = cause {
        if error.is::<AuthRequiredError>() {
            return true;
        }
        cause = error.source();
    }
    false
}
