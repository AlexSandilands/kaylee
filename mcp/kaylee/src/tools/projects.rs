//! The tools for approved projects and machines. A caller can ask for a project, never approve one.

use rmcp::{handler::server::wrapper::Parameters, tool, tool_router};

use super::{Answer, Kaylee, ProjectName, Work, answer};
use crate::Refusal;

#[tool_router(router = project_tools, vis = "pub(super)")]
impl Kaylee {
    /// List the approved projects on the host, and the requested ones that wait for the owner. If the owner
    /// approved other machines too: their names, whether they answer, and the projects there.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn kaylee_projects_list(&self) -> Answer {
        answer("kaylee_projects_list", async {
            let Work { projects, t3, .. } = self.work()?;
            let approved: Vec<_> = projects.approved()?.into_iter().map(|project| project.name).collect();
            let mut list = serde_json::json!({ "approved": approved, "requested": projects.requested() });
            match t3.machines().await {
                Ok(machines) if machines.is_empty() => {}
                Ok(machines) => list["other_machines"] = serde_json::json!(machines),
                Err(Refusal(why)) => list["other_machines_problem"] = why.into(),
            }
            Ok(list)
        })
        .await
    }

    /// Ask the owner to approve one more project, by the exact name of its folder. This only saves
    /// the request. The owner approves it on the host, or not.
    #[tool(annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false))]
    async fn kaylee_projects_request(&self, Parameters(project): Parameters<ProjectName>) -> Answer {
        answer("kaylee_projects_request", async {
            let work = self.work()?;
            let name = project.project_name.trim();
            work.projects.request(name, &work.home)?;
            Ok(format!("Requested. To approve it, the owner runs on the host: sudo /usr/bin/kaylee approve {name}"))
        })
        .await
    }
}
