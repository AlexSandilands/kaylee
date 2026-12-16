//! Talks to T3 Code's MCP server on this machine, which passes calls on to the machines it is linked to.
//!
//! That server can change projects, settings and much else, and Kaylee's sign-in allows all of it. So
//! only the tools named here can be called, and the arguments are built in the other modules of `t3`. Every
//! call goes through a `Site`, so that none can end up on another machine than was meant.

use std::{
    error::Error,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::{DateTime, Utc};
use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, CallToolResult},
    service::{ClientInitializeError, RoleClient, RunningService, ServiceError},
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::{AuthRequiredError, StreamableHttpClientTransportConfig},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::login::{self, SignIn};
use crate::{Refusal, Result, projects::Machine, refuse};

/// These add up to less than the whole request may take: see `MAX_TIME` in `http.rs`.
const CONNECT: Duration = Duration::from_secs(5);
const READ: Duration = Duration::from_secs(15);
const ACT: Duration = Duration::from_secs(40);
const BEFORE_RETRY: Duration = Duration::from_secs(2);
/// T3 itself waits three seconds for the machines.
const LINKS: Duration = Duration::from_secs(8);

pub const CHANGED: &str = "T3 gave an answer Kaylee does not understand; was it updated?";
const UNREACHABLE: &str = "cannot reach T3 on the host; check there that the T3 server is running";
const SILENT: &str = "T3 did not answer; try again later";
const NO_LINKS: &str = "\
T3 on the host does not give its links to other machines. They may be switched off there, and only the owner can \
change that";
const ENDED: &str = "T3 no longer accepts Kaylee's sign-in. The owner has to run `kaylee t3-login` on the host";

/// Every T3 tool that Kaylee can call. `docs/t3.md` says why there are no others.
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
    /// Only to see which machines T3 is linked to. There is none to link one, and there must not be.
    Links,
}

impl Tool {
    /// Those that T3 always has. It hides `Links` while links are switched off.
    const NEEDED: [Tool; 11] = [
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
            Tool::Links => "t3_environment_links",
        }
    }
}

enum Failure {
    /// Kaylee did not get to ask, so nothing happened.
    NotAsked(Refusal),
    /// T3 said no. For a tool that changes something, that alone does not mean that nothing was done: T3 also
    /// fails like this after the change, while it gathers the answer.
    Refused(No),
    /// No answer, so it may have happened or not.
    Lost,
}

/// A failure, in words for the caller.
enum Told {
    NotAsked(Refusal),
    Refused(Refusal),
    Lost,
    /// The other machine cannot be used now. It may still have done what it was asked just before.
    Gone(Refusal),
}

/// How T3 says no.
struct No {
    text: String,
    /// T3's own code for the reason and its message, or empty if it gave none.
    code: String,
    message: String,
}

/// T3's link from the host to another machine.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    #[serde(rename = "environmentId")]
    pub id: String,
    /// What the other machine calls itself.
    pub label: String,
    status: String,
    access: String,
    expires_at: String,
    /// Set if the last call could not use the link, although the machine answers. It can hold addresses.
    last_error: Option<String>,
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

    /// Where to send calls: to another machine, or to the host itself.
    pub fn on(&self, machine: Option<Machine>) -> Site<'_> {
        Site { client: self, machine }
    }

    pub async fn links(&self) -> Result<Vec<Link>> {
        let answer = self.ask(Tool::Links, json!({}), LINKS).await.map_err(|failure| match failure {
            Failure::NotAsked(why) => why,
            Failure::Refused(_) => Refusal(NO_LINKS.into()),
            Failure::Lost => Refusal(SILENT.into()),
        })?;
        Vec::<Link>::deserialize(&answer["links"]).map_err(|_| Refusal(CHANGED.into()))
    }

    /// For `kaylee check`.
    pub async fn check(&self) -> Result<String> {
        let t3 = self.connect().await?;
        let tools = tokio::time::timeout(READ, t3.list_all_tools()).await;
        close(t3).await;
        let Ok(Ok(tools)) = tools else { return refuse("T3 did not answer") };
        let missing = |tool: &Tool| !tools.iter().any(|known| known.name == tool.name());
        match Tool::NEEDED.iter().find(|tool| missing(tool)) {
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
            Ok(Err(ServiceError::McpError(error))) => Err(Failure::Refused(No::new(&error.message))),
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

/// Where T3 does what it is asked.
pub struct Site<'a> {
    client: &'a Client,
    /// None for the host. Only `Projects::machine` makes one, so it is approved.
    pub machine: Option<Machine>,
}

impl Site<'_> {
    pub fn name(&self) -> Option<String> {
        self.machine.as_ref().map(|machine| machine.name.clone())
    }

    /// The id of a thread for the caller. With the machine in it, later calls find the way by themselves.
    pub fn thread_id(&self, id: &str) -> String {
        match &self.machine {
            Some(machine) => format!("{}/{id}", machine.name),
            None => id.into(),
        }
    }

    /// Whether a thread can be started in Auto here. On another machine the link's access decides, and a link
    /// that cannot be checked counts as no.
    pub async fn allows_auto(&self) -> bool {
        let Some(machine) = &self.machine else { return true };
        let Ok(links) = self.client.links().await else { return false };
        links.iter().any(|link| link.id == machine.id && ["auto", "full-access"].contains(&link.access.as_str()))
    }

    pub async fn read(&self, tool: Tool, arguments: Value) -> Result<Value> {
        match self.ask(tool, arguments, READ).await {
            Ok(answer) => Ok(answer),
            Err(failure) => Err(match self.explain(failure).await {
                Told::NotAsked(why) | Told::Refused(why) | Told::Gone(why) => why,
                Told::Lost => Refusal(SILENT.into()),
            }),
        }
    }

    /// Like `read`, but None if there is no such thread.
    pub async fn find(&self, arguments: Value) -> Result<Option<Value>> {
        match self.ask(Tool::Read, arguments, READ).await {
            Ok(answer) => Ok(Some(answer)),
            // From another machine, a refusal can also mean that it could not be asked.
            Err(Failure::Refused(no)) if self.machine.is_none() || no.is_no_thread() => Ok(None),
            Err(failure) => Err(match self.explain(failure).await {
                Told::NotAsked(why) | Told::Refused(why) | Told::Gone(why) => why,
                Told::Lost => Refusal(SILENT.into()),
            }),
        }
    }

    /// For tools that change something. `check` tells the caller where to look when the outcome is not known.
    pub async fn act(&self, tool: Tool, arguments: Value, check: &str) -> Result<Value> {
        match self.ask(tool, arguments, ACT).await {
            Ok(answer) => Ok(answer),
            Err(failure) => unsure(self.explain(failure).await, check),
        }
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
        let failure = match self.ask(tool, arguments, ACT).await {
            Ok(answer) => return Ok(answer),
            // Not asked again, but it was the first time.
            Err(Failure::NotAsked(_)) => return unsure(Told::Lost, check),
            Err(failure) => failure,
        };
        unsure(self.explain(failure).await, check)
    }

    /// The only way to T3's tools for threads and projects.
    async fn ask(&self, tool: Tool, mut arguments: Value, time: Duration) -> Result<Value, Failure> {
        if let Some(machine) = &self.machine {
            arguments["environmentId"] = machine.id.as_str().into();
        }
        self.client.ask(tool, arguments, time).await
    }

    /// For another machine, what T3 says about the link decides. Its own words can hold addresses, and tell an
    /// agent to link the machine again, which is the owner's to do.
    async fn explain(&self, failure: Failure) -> Told {
        let Some(machine) = &self.machine else {
            return match failure {
                Failure::NotAsked(why) => Told::NotAsked(why),
                Failure::Refused(no) => Told::Refused(no.on_the_host()),
                Failure::Lost => Told::Lost,
            };
        };
        if let Failure::NotAsked(why) = failure {
            return Told::NotAsked(why);
        }
        let link = match self.client.links().await {
            Ok(links) => links.into_iter().find(|link| link.id == machine.id),
            Err(why) => return Told::Gone(why),
        };
        let name = &machine.name;
        if let Err(why) = check_link(link.as_ref(), name) {
            return Told::Gone(why);
        }
        match failure {
            _ if link.is_some_and(|link| link.last_error.is_some()) => Told::Gone(Refusal(format!(
                "{name} answers, but T3 on the host cannot use its link to it. The owner can check in the T3 app that \
                 both still have the link, and that T3 is up to date on both"
            ))),
            Failure::Refused(no) => Told::Refused(no.on_a_machine(name)),
            _ => Told::Lost,
        }
    }
}

/// Whether the machine that is approved as `name` can be reached over this link. It says what is wrong if not.
fn check_link(link: Option<&Link>, name: &str) -> Result<()> {
    match link.map(|link| link.status.as_str()) {
        Some("reachable") => Ok(()),
        None => refuse(format!(
            "T3 on the host is not linked to the machine that was approved as {name}. Only the owner can link it, in \
             the T3 app"
        )),
        Some("expired") => refuse(format!(
            "the link from T3 on the host to {name} has expired. Only the owner can link it again, in the T3 app"
        )),
        Some("unreachable") => refuse(format!(
            "{name} does not answer. It may be off or asleep, or T3 does not run there. Try again later"
        )),
        Some(_) => refuse(CHANGED),
    }
}

impl Link {
    /// For `kaylee check`.
    pub fn describe(link: Option<&Link>, name: &str) -> Result<String> {
        check_link(link, name)?;
        let link = link.expect("it was just checked");
        let Ok(ends) = DateTime::parse_from_rfc3339(&link.expires_at) else { return refuse(CHANGED) };
        let days = ends.signed_duration_since(Utc::now()).num_days();
        Ok(format!("answers, linked with {} access, {days} days left", link.access))
    }
}

impl No {
    fn new(text: &str) -> Self {
        let said: Value = serde_json::from_str(text).unwrap_or_default();
        let get = |name: &str| said[name].as_str().unwrap_or_default().to_owned();
        No { text: text.into(), code: get("code"), message: get("message") }
    }

    /// T3 also takes the id of a task for the thread that works on it.
    fn is_no_thread(&self) -> bool {
        ["thread_not_found", "task_not_found"].contains(&self.code.as_str())
    }

    fn on_the_host(&self) -> Refusal {
        Refusal(format!("T3 refused: {}", start_of(&self.text)))
    }

    fn on_a_machine(&self, name: &str) -> Refusal {
        Refusal(match self.code.as_str() {
            // About what was asked, so the caller can do something with it.
            "invalid_request"
            | "provider_unavailable"
            | "model_unavailable"
            | "thread_not_sendable"
            | "thread_not_interruptible" => format!("T3 on {name} refused: {}", start_of(&self.message)),
            "capability_denied" | "runtime_mode_escalation_denied" | "interaction_mode_escalation_denied" => format!(
                "the link from T3 on the host to {name} does not allow that. Only the owner can link it with more \
                 access, in the T3 app"
            ),
            _ => format!("T3 on {name} could not do that, or the connection to it broke off"),
        })
    }
}

fn start_of(text: &str) -> String {
    text.chars().take(500).collect()
}

async fn close(t3: RunningService<RoleClient, ()>) {
    let _ = tokio::time::timeout(Duration::from_secs(1), t3.cancel()).await;
}

fn read(answer: CallToolResult) -> Result<Value, Failure> {
    let text: Vec<_> = answer.content.iter().filter_map(|block| Some(block.as_text()?.text.as_str())).collect();
    let text = text.join("\n");
    if answer.is_error == Some(true) {
        return Err(Failure::Refused(No::new(&text)));
    }
    Ok(answer.structured_content.or_else(|| serde_json::from_str(&text).ok()).unwrap_or_default())
}

fn unsure<T>(told: Told, check: &str) -> Result<T> {
    match told {
        Told::NotAsked(why) => Err(why),
        Told::Refused(Refusal(why)) => refuse(format!("{why}\nUnless that means that nothing was done, {check}")),
        Told::Lost => refuse(format!("T3 did not answer, so it may have been done: {check}")),
        Told::Gone(Refusal(why)) => refuse(format!("{why}.\nIt may have been done all the same: {check}")),
    }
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
