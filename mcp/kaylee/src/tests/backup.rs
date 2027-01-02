//! The backup tool over HTTP, on a folder of the test's own. What it makes of the files there is tested in `backup.rs`.

use std::time::SystemTime;

use super::*;

const TOOL: &str = "kaylee_backup_status";

/// A repository whose one backup arrived this many hours ago.
fn repository(hours_ago: u64) -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::create_dir(folder.path().join("snapshots")).unwrap();
    let file = fs::File::create(folder.path().join("snapshots").join("a".repeat(64))).unwrap();
    // A minute more, so that the hours stay the same while the test runs.
    file.set_modified(SystemTime::now() - Duration::from_secs(hours_ago * 3600 + 60)).unwrap();
    folder
}

async fn with_backup(folder: &Path) -> Kaylee {
    Kaylee::start(&[("KAYLEE_BACKUP_FOLDER", folder.to_str().unwrap())]).await
}

async fn instructions(kaylee: &Kaylee) -> String {
    let client = json!({ "name": "test", "version": "1" });
    let params = json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": client });
    kaylee.ask("initialize", params).await["instructions"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn the_backup_tool_is_offered_once_set_and_only_reads() {
    let without = Kaylee::start(&[]).await;
    assert!(!without.tools().await.iter().any(|tool| tool == TOOL));
    assert!(!instructions(&without).await.contains("Backup:"));

    let folder = repository(2);
    let kaylee = with_backup(folder.path()).await;
    let tools = kaylee.ask("tools/list", json!({})).await["tools"].as_array().unwrap().clone();
    let tool = tools.iter().find(|tool| tool["name"] == TOOL).unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
    assert_ne!(tool["annotations"]["destructiveHint"], true, "{tool}");
    assert!(tool["inputSchema"]["properties"].as_object().is_none_or(|fields| fields.is_empty()), "{tool}");
    assert!(instructions(&kaylee).await.contains("not that it can be restored"));

    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": TOOL } });
    assert_eq!(kaylee.post(None, &body).await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_caller_cannot_choose_the_folder() {
    let (old, new) = (repository(50), repository(2));
    let kaylee = with_backup(old.path()).await;
    let path = new.path().to_str().unwrap();
    for arguments in [json!({}), json!({ "path": path, "folder": path, "KAYLEE_BACKUP_FOLDER": path })] {
        let answer = kaylee.call(TOOL, arguments).await.unwrap();
        assert_eq!((&answer["late"], &answer["hours_ago"]), (&json!(true), &json!(50)), "{answer}");
        assert_eq!(answer["problems"].as_array().unwrap().len(), 1, "{answer}");
    }
}

/// A scheduled task has to hear that, so it is an answer and not an error, and the server starts all the same.
#[tokio::test]
async fn a_folder_that_is_not_there_is_reported_as_late() {
    let temp = tempfile::tempdir().unwrap();
    let kaylee = with_backup(&temp.path().join("gone")).await;
    let answer = kaylee.call(TOOL, json!({})).await.unwrap();
    assert_eq!((&answer["ok"], &answer["late"]), (&json!(false), &json!(true)), "{answer}");
    // Null, not left out.
    assert_eq!(answer.get("newest_backup_at"), Some(&Value::Null), "{answer}");
    assert_eq!(answer.get("hours_ago"), Some(&Value::Null), "{answer}");
}

#[tokio::test]
async fn the_backup_tool_can_be_switched_off() {
    let folder = repository(2);
    let kaylee = with_backup(folder.path()).await;
    assert_eq!(kaylee.call(TOOL, json!({})).await.unwrap()["late"], false);
    assert!(switch_tool(&kaylee.projects, "off", TOOL).contains("now off"));
    assert!(!kaylee.tools().await.iter().any(|tool| tool == TOOL));
    assert!(kaylee.call(TOOL, json!({})).await.unwrap_err().contains("switched this tool off"));
}

#[test]
fn the_backup_folder_must_be_a_full_path() {
    let settings = [
        ("HOME", "/nowhere"),
        ("KAYLEE_PUBLIC_URL", URL),
        ("KAYLEE_AUTHKIT_URL", ISSUER),
        ("KAYLEE_OWNER_ID", OWNER),
        ("KAYLEE_BACKUP_FOLDER", "backups/nas"),
    ];
    let env = HashMap::from(settings);
    let refused = Config::load(|name| env.get(name).map(|value| value.to_string())).err().unwrap();
    assert_eq!(refused, Refusal("KAYLEE_BACKUP_FOLDER must be a full path".into()));
}
