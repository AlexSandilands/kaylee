//! The backup tool: when the newest backup arrived in the folder that `KAYLEE_BACKUP_FOLDER` names. It only reads
//! the times of files there. It takes no parameters, so no caller can point it at another folder.

use std::time::SystemTime;

use rmcp::{tool, tool_router};

use super::{Answer, Kaylee, answer};

#[tool_router(router = backup_tools, vis = "pub(super)")]
impl Kaylee {
    /// When the newest restic backup of another machine arrived on the host, and how many hours ago. late is true if
    /// that is more than 36 hours ago, if there is no backup, or if the age cannot be found out; problems then
    /// says why. It shows only that a backup arrived: not that it can be restored, nor that the checks the other machine
    /// runs after it went well.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_backup_status(&self) -> Answer {
        answer("kaylee_backup_status", async { Ok(self.backup()?.status(SystemTime::now())) }).await
    }
}
