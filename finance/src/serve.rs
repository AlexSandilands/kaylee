//! `kaylee-finance serve`: the read service, which answers fixed questions over a Unix socket. Kaylee's MCP server
//! asks them for the `kaylee_finance_*` tools.
//!
//! It holds no key and makes no connection out. It opens the database read only for each question. Only programs of
//! the owner's user may ask: the kernel says who is on the other end (`SO_PEERCRED`), and anyone else is hung up on
//! without a word. One question per connection, one line of JSON each way, a few at a time, each with a time limit.
//! The journal gets the kind of question, how it ended and how long it took, never what was asked or answered.

use std::{
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
};

use crate::{
    error::{Failure, Result},
    log::Log,
    query::{self, Ctx, KINDS, MAX_QUESTION},
    settings::Settings,
};

/// Questions answered at once. More wait for the kernel's backlog; past it, callers are refused by the kernel.
const AT_ONCE: usize = 4;
/// How long a caller has to send its question, and the service to answer it.
const TIME_TO_ASK: Duration = Duration::from_secs(5);
const TIME_TO_ANSWER: Duration = Duration::from_secs(30);

pub struct Serve {
    pub database: PathBuf,
    pub backups: PathBuf,
    /// Read again for each question, so a change to finance.toml needs no restart.
    pub settings: PathBuf,
    /// Who must own the settings file: root, except in tests.
    pub settings_owner: u32,
    pub log: Log,
}

/// Makes the socket, for every user to connect to: who may ask is checked on each connection instead.
pub fn bind(path: &Path) -> Result<UnixListener> {
    socket(path, 0o666)
}

/// A socket at `path`, replacing one left by an earlier run, with these permissions.
pub fn socket(path: &Path, mode: u32) -> Result<UnixListener> {
    let shown = path.display();
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            std::fs::remove_file(path).map_err(|_| Failure::setup(format!("{shown} cannot be replaced")))?
        }
        Ok(_) => return Err(Failure::setup(format!("{shown} is in the way, and is not a socket"))),
        Err(_) => {}
    }
    let listener = UnixListener::bind(path).map_err(|_| Failure::setup(format!("cannot listen on {shown}")))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|_| Failure::setup(format!("cannot set who may open {shown}")))?;
    Ok(listener)
}

impl Serve {
    pub async fn run(self: Arc<Self>, listener: UnixListener) -> Result<()> {
        let permits = Arc::new(Semaphore::new(AT_ONCE));
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                // Out of file handles, say. Wait a moment rather than spin.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let permit = permits.clone().acquire_owned().await.expect("the semaphore is never closed");
            let serve = self.clone();
            tokio::spawn(async move {
                serve.one(stream).await;
                drop(permit);
            });
        }
    }

    async fn one(&self, mut stream: UnixStream) {
        let started = Instant::now();
        let settings = match Settings::load(&self.settings, self.settings_owner) {
            Ok(settings) => settings,
            Err(failure) => {
                // Hung up on, as anyone else is: the caller may not be the owner.
                self.log.line(format!("hung up: {failure}"));
                return;
            }
        };
        let caller = stream.peer_cred().ok().map(|cred| cred.uid());
        if settings.serve.owner_uid.is_none() || caller != settings.serve.owner_uid {
            self.log.line(format!("hung up on user {}: only the owner may ask", caller.map_or(-1, i64::from)));
            return;
        }
        let question = match tokio::time::timeout(TIME_TO_ASK, read_question(&mut stream)).await {
            Ok(Ok(question)) => question,
            Ok(Err(why)) => {
                let _ = reply(&mut stream, json!({ "error": why })).await;
                self.log.line(format!("question refused: {why}"));
                return;
            }
            Err(_) => {
                self.log.line("question timed out");
                return;
            }
        };
        let kind = question
            .get("query")
            .and_then(Value::as_str)
            .filter(|kind| KINDS.contains(kind))
            .unwrap_or("unknown")
            .to_owned();
        let database = self.database.clone();
        let backups = self.backups.clone();
        let work = tokio::task::spawn_blocking(move || -> Value {
            let conn = match query::open_read_only(&database) {
                Ok(conn) => conn,
                Err(query::Refused(why)) => return json!({ "error": why }),
            };
            let ctx = Ctx { conn: &conn, settings: &settings, now: jiff::Timestamp::now(), backups: &backups };
            match query::answer(&ctx, &question) {
                Ok(data) => json!({ "ok": data }),
                Err(query::Refused(why)) => json!({ "error": why }),
            }
        });
        let answer = match tokio::time::timeout(TIME_TO_ANSWER, work).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => json!({ "error": "the read service failed on this question" }),
            Err(_) => json!({ "error": "the question took too long" }),
        };
        let outcome = if answer.get("ok").is_some() { "ok" } else { "refused" };
        let sent = reply(&mut stream, answer).await.is_ok();
        self.log.line(format!(
            "{kind} {outcome}{} {}ms",
            if sent { "" } else { ", caller gone" },
            started.elapsed().as_millis()
        ));
    }
}

/// One line of JSON, at most `MAX_QUESTION` bytes.
async fn read_question(stream: &mut UnixStream) -> std::result::Result<Value, &'static str> {
    let mut line = Vec::new();
    let mut reader = BufReader::new(stream.take(MAX_QUESTION as u64 + 1));
    reader.read_until(b'\n', &mut line).await.map_err(|_| "the question could not be read")?;
    if line.len() > MAX_QUESTION {
        return Err("the question is too long");
    }
    serde_json::from_slice(&line).map_err(|_| "the question is not JSON")
}

async fn reply(stream: &mut UnixStream, answer: Value) -> std::io::Result<()> {
    let mut text = serde_json::to_vec(&answer).expect("answers are plain data");
    text.push(b'\n');
    stream.write_all(&text).await?;
    stream.shutdown().await
}
