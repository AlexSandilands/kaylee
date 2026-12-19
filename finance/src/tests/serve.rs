//! The read service's socket: only the owner's user gets an answer, one line of JSON each way, and the journal
//! never holds what was asked or answered.

use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

use super::{World, fixtures};
use crate::{log::Log, serve, sync::RunKind};

fn me() -> u32 {
    std::fs::metadata("/proc/self").unwrap().uid()
}

struct Running {
    socket: PathBuf,
    log: Log,
    _world: World,
}

/// A service over a filled database, with finance.toml saying `owner_uid`.
async fn start(owner_uid: u32) -> Running {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let folder = world.folder.path();
    let settings = folder.join("finance.toml");
    std::fs::write(&settings, format!("[serve]\nowner_uid = {owner_uid}\n{}", fixtures::SETTINGS)).unwrap();
    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o644)).unwrap();
    let socket = folder.join("query.sock");
    let log = Log::kept();
    let service = Arc::new(serve::Serve {
        database: folder.join("finance.db"),
        backups: folder.join("backups"),
        settings,
        settings_owner: me(),
        log: log.clone(),
    });
    let listener = serve::bind(&socket).unwrap();
    tokio::spawn(service.run(listener));
    Running { socket, log, _world: world }
}

/// Sends `bytes` and reads everything that comes back.
async fn send(socket: &Path, bytes: &[u8]) -> String {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    let _ = stream.write_all(bytes).await;
    let _ = stream.shutdown().await;
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer).await;
    answer
}

async fn ask(socket: &Path, question: Value) -> Value {
    serde_json::from_str(&send(socket, format!("{question}\n").as_bytes()).await).unwrap()
}

#[tokio::test]
async fn the_owner_gets_answers() {
    let running = start(me()).await;
    let answer = ask(&running.socket, json!({ "query": "accounts" })).await;
    assert_eq!(answer["ok"]["accounts"].as_array().unwrap().len(), 5);
    let refused = ask(&running.socket, json!({ "query": "transactions", "from": "2026-01-01" })).await;
    assert!(refused["error"].as_str().unwrap().contains("missing field `to`"));
    // Anyone may connect; the check is on each connection.
    let mode = std::fs::metadata(&running.socket).unwrap().mode() & 0o777;
    assert_eq!(mode, 0o666);
}

#[tokio::test]
async fn anyone_else_is_hung_up_on_without_a_word() {
    let running = start(me() + 1).await;
    assert_eq!(send(&running.socket, b"{\"query\": \"accounts\"}\n").await, "");
    assert!(running.log.lines().iter().any(|line| line.contains("only the owner may ask")));
}

#[tokio::test]
async fn questions_too_long_or_not_json_are_refused() {
    let running = start(me()).await;
    // Exactly one byte too many: more, unread when the service hangs up, would reset the connection.
    let long = vec![b'a'; crate::query::MAX_QUESTION + 1];
    let answer: Value = serde_json::from_str(&send(&running.socket, &long).await).unwrap();
    assert_eq!(answer["error"], "the question is too long");
    let answer: Value = serde_json::from_str(&send(&running.socket, b"SELECT * FROM accounts\n").await).unwrap();
    assert_eq!(answer["error"], "the question is not JSON");
}

#[tokio::test]
async fn the_journal_has_kinds_and_outcomes_only() {
    let running = start(me()).await;
    for question in [
        json!({ "query": "accounts" }),
        json!({ "query": "transactions", "from": "2026-12-01", "to": "2026-12-31", "text": "Streamflix" }),
        json!({ "query": "Joint Savings" }),
    ] {
        ask(&running.socket, question).await;
    }
    let lines = running.log.lines();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].starts_with("accounts ok ") && lines[1].starts_with("transactions ok "), "{lines:?}");
    assert!(lines[2].starts_with("unknown refused "), "{lines:?}");
    let all = lines.join("\n");
    for secret in ["Joint", "Streamflix", "2026-12", "Visa", "-843"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

#[tokio::test]
async fn something_else_where_the_socket_goes_is_left_alone() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("query.sock");
    std::fs::write(&path, b"mine").unwrap();
    assert!(serve::bind(&path).unwrap_err().to_string().contains("not a socket"));
    assert_eq!(std::fs::read(&path).unwrap(), b"mine");
}
