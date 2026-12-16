//! The little that Kaylee asks Git about an approved project on the host: whether `origin/main` is there to start new
//! worktrees from, and, for `kaylee cleanup` only, the worktrees on Kaylee's branches and whether anything is in them.
//!
//! Only `remove` changes anything, and nothing here is reachable from a tool. Git is always pointed at the project's
//! own `.git`, so a damaged project never makes it look for another one in a folder above.

use std::{
    path::{Path, PathBuf},
    process::Output,
};

use tokio::process::Command;

use crate::{Result, refuse};

/// The branches that Kaylee's worktrees get. Nothing else is ever removed.
pub const BRANCHES: &str = "kaylee/";
pub const MAIN: &str = "main";
pub const ORIGIN_MAIN: &str = "origin/main";

/// A worktree of the project on one of Kaylee's branches.
#[derive(Clone, Debug, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    /// Without `refs/heads/`.
    pub branch: String,
}

/// Whether the project knows `origin/main`, so that new worktrees can start from there. False if Git cannot tell.
pub async fn has_origin_main(folder: &Path) -> bool {
    let ask = ["show-ref", "--verify", "--quiet", &format!("refs/remotes/{ORIGIN_MAIN}")];
    git_in(folder, &ask).await.is_ok_and(|output| output.status.success())
}

/// The project's worktrees on Kaylee's branches. Locked ones, and ones whose folder is gone, are left out.
pub async fn worktrees(folder: &Path) -> Result<Vec<Worktree>> {
    let listed = text(git_in(folder, &["worktree", "list", "--porcelain", "-z"]).await, "list the worktrees")?;
    let mut found = Vec::new();
    // One NUL ends each line, and an empty line each worktree.
    for block in listed.split("\0\0") {
        let mut path = None;
        let mut branch = None;
        let mut usable = true;
        for line in block.split('\0') {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "worktree" => path = Some(PathBuf::from(value)),
                "branch" => branch = value.strip_prefix("refs/heads/").map(String::from),
                "locked" | "prunable" | "bare" => usable = false,
                _ => {}
            }
        }
        if let (Some(path), Some(branch), true) = (path, branch, usable)
            && branch.starts_with(BRANCHES)
            && path != folder
        {
            found.push(Worktree { path, branch });
        }
    }
    Ok(found)
}

/// How many commits the branch has that neither `main` nor `origin/main` has.
pub async fn commits_past_main(folder: &Path, branch: &str) -> Result<u64> {
    let mut ask = vec!["rev-list".to_owned(), "--count".into(), format!("refs/heads/{branch}"), "--not".into()];
    let bases = [format!("refs/heads/{MAIN}"), format!("refs/remotes/{ORIGIN_MAIN}")];
    let mut any = false;
    for base in bases {
        if git_in(folder, &["show-ref", "--verify", "--quiet", &base]).await.is_ok_and(|done| done.status.success()) {
            ask.push(base);
            any = true;
        }
    }
    if !any {
        return refuse(format!("{} has neither {MAIN} nor {ORIGIN_MAIN}", folder.display()));
    }
    let ask: Vec<_> = ask.iter().map(String::as_str).collect();
    let count = text(git_in(folder, &ask).await, "count the commits")?;
    count.trim().parse().or_else(|_| refuse("Git counted the commits in a way Kaylee does not understand"))
}

/// Whether the worktree has nothing that is not committed: no changes and no new files, apart from ignored ones.
pub async fn is_clean(worktree: &Path) -> Result<bool> {
    let ask = ["status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"];
    let output = Command::new("git").arg("-C").arg(worktree).args(ask).env("LC_ALL", "C").output().await;
    Ok(text(output, "read the worktree's status")?.is_empty())
}

/// Removes the worktree and its branch. Git itself refuses a worktree with changes in it.
pub async fn remove(folder: &Path, worktree: &Worktree) -> Result<()> {
    let path = worktree.path.to_string_lossy();
    text(git_in(folder, &["worktree", "remove", &path]).await, "remove the worktree")?;
    text(git_in(folder, &["branch", "-D", &worktree.branch]).await, "delete the branch")?;
    Ok(())
}

/// Git on the project's own `.git`, never one that it would find in a folder above.
async fn git_in(folder: &Path, args: &[&str]) -> std::io::Result<Output> {
    let mut git_dir = std::ffi::OsString::from("--git-dir=");
    git_dir.push(folder.join(".git"));
    let mut work_tree = std::ffi::OsString::from("--work-tree=");
    work_tree.push(folder);
    Command::new("git").arg(git_dir).arg(work_tree).args(args).env("LC_ALL", "C").output().await
}

fn text(output: std::io::Result<Output>, what: &str) -> Result<String> {
    match output {
        Ok(output) if output.status.success() => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
        Ok(output) => {
            let said = String::from_utf8_lossy(&output.stderr);
            refuse(format!("Git could not {what}: {}", said.trim().chars().take(500).collect::<String>()))
        }
        Err(why) => refuse(format!("Git could not {what}: {why}")),
    }
}
