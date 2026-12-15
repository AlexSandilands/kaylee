//! The Aboard tools: tasks on the board, in approved projects.

use rmcp::{
    handler::server::wrapper::Parameters,
    schemars::{self, JsonSchema},
    tool, tool_router,
};
use serde::Deserialize;

use super::{Answer, Kaylee, ProjectName, answer};
use crate::{refuse, t3::MAX_PROMPT};

const MAX_STEP: usize = 1000;

#[derive(Deserialize, JsonSchema)]
pub struct NewTask {
    /// Name of an approved project
    project_name: String,
    /// Short imperative title
    title: String,
    /// What and why, in Markdown
    description: String,
    /// The plan: 3 to 8 concrete steps that can be checked
    steps: Vec<String>,
    /// Also let Autopilot start an agent on it. Only if the owner asked to run it
    #[serde(default)]
    run: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct TaskNumber {
    /// Task number, such as #42
    task: String,
}

// Running a task starts an agent, which counts as destructive, since an agent with a shell can do anything.
#[tool_router(router = aboard_tools, vis = "pub(super)")]
impl Kaylee {
    /// Create a planned task on the Aboard board, and with run=true let Autopilot start it. Never
    /// flags it for auto-merge.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = true
    ))]
    async fn kaylee_aboard_create_task(&self, Parameters(new): Parameters<NewTask>) -> Answer {
        answer("kaylee_aboard_create_task", async {
            let work = self.work()?;
            let longer = |text: &str, most: usize| text.chars().count() > most;
            if longer(&new.title, 200)
                || longer(&new.description, MAX_PROMPT)
                || new.steps.len() > 20
                || new.steps.iter().any(|step| longer(step, MAX_STEP))
            {
                return refuse(
                    "limits: title 200 characters, description 20,000 characters, 20 steps of 1,000 characters",
                );
            }
            let project = work.projects.find(&new.project_name)?;
            let allow = || {
                work.new_tasks.check()?;
                if new.run {
                    work.starts.take()?;
                }
                work.new_tasks.take()
            };
            work.aboard.create(&project, &new.title, &new.description, &new.steps, new.run, allow).await
        })
        .await
    }

    /// Let Autopilot start an agent on a task that is already in Planned. Only when the owner asked
    /// to run that task.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = true
    ))]
    async fn kaylee_aboard_run_task(&self, Parameters(task): Parameters<TaskNumber>) -> Answer {
        answer("kaylee_aboard_run_task", async {
            let work = self.work()?;
            work.aboard.run(&task.task, || work.starts.take()).await
        })
        .await
    }

    /// List a project's Aboard tasks by status.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn kaylee_aboard_list_tasks(&self, Parameters(project): Parameters<ProjectName>) -> Answer {
        answer("kaylee_aboard_list_tasks", async { self.work()?.aboard.list(&project.project_name).await }).await
    }

    /// Check an Aboard task: status, plan progress, links such as its pull request, and recent
    /// activity, including how an Autopilot run went.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn kaylee_aboard_get_task(&self, Parameters(task): Parameters<TaskNumber>) -> Answer {
        answer("kaylee_aboard_get_task", async { self.work()?.aboard.get(&task.task).await }).await
    }
}
