//! `kaylee cleanup`, with a real Git project and the fake T3: what it keeps, what it removes, and that it removes
//! nothing when T3 cannot say which worktrees its threads use.

use super::*;

/// A worktree of the project on a new branch from main, at `wt/NAME` in the test's folder.
fn worktree(home: &Path, branch: &str, name: &str) -> PathBuf {
    let path = home.join("wt").join(name);
    git(&home.join("code/kaylee"), &["worktree", "add", "-q", "-b", branch, path.to_str().unwrap(), "main"]);
    path
}

fn has_branch(home: &Path, branch: &str) -> bool {
    !git(&home.join("code/kaylee"), &["branch", "--list", branch]).trim().is_empty()
}

#[tokio::test]
async fn cleanup_removes_only_what_no_thread_uses_and_holds_nothing_new() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, home) = (&kaylee.t3, kaylee.temp.path().canonicalize().unwrap());
    real_project(&home.join("code/kaylee"));
    let server = T3 {
        client: Client::new(&t3.url, &t3.home),
        model: String::new(),
        projects: kaylee.projects.clone(),
        scratch: PathBuf::new(),
    };

    // A thread works in one, and a settled one in another. Both stay, though they hold nothing new.
    let live = worktree(&home, "kaylee/live", "live");
    let settled = worktree(&home, "kaylee/settled", "settled");
    t3.add("thread-live", "p-kaylee", json!({ "worktreePath": live, "status": "running" }));
    t3.add("thread-settled", "p-kaylee", json!({ "worktreePath": format!("{}/", settled.display()), "settled": true }));
    // No thread, but work in them.
    let committed = worktree(&home, "kaylee/committed", "committed");
    fs::write(committed.join("new.txt"), "x").unwrap();
    git(&committed, &["add", "new.txt"]);
    git(&committed, &["commit", "-q", "-m", "Work"]);
    let changed = worktree(&home, "kaylee/changed", "changed");
    fs::write(changed.join("README"), "Changed\n").unwrap();
    let untracked = worktree(&home, "kaylee/untracked", "untracked");
    fs::write(untracked.join("notes.md"), "x").unwrap();
    // Not Kaylee's, or locked: never even looked at.
    let other = worktree(&home, "t3/other", "other");
    let locked = worktree(&home, "kaylee/locked", "locked");
    git(&home.join("code/kaylee"), &["worktree", "lock", locked.to_str().unwrap()]);
    // These can go: no thread, and nothing new.
    let gone = worktree(&home, "kaylee/gone", "gone");
    let late = worktree(&home, "kaylee/late", "late");

    let sweep = server.sweep().await.unwrap();
    let paths: Vec<_> = sweep.leftovers.iter().map(|leftover| leftover.worktree.path.clone()).collect();
    assert_eq!(paths, [gone.clone(), late.clone()]);
    assert_eq!(sweep.leftovers[0].worktree.branch, "kaylee/gone");
    let kept = sweep.kept.join("\n");
    for (path, why) in [
        (&live, "a thread in T3 works there"),
        (&settled, "a thread in T3 works there"),
        (&committed, "1 commit that main does not have"),
        (&changed, "changes that are not committed"),
        (&untracked, "changes that are not committed"),
    ] {
        assert!(kept.contains(&format!("kaylee  {}  ({why})", path.display())), "{why}: {kept}");
    }
    assert!(!kept.contains("other") && !kept.contains("locked"), "{kept}");
    // The other approved project is no Git project here: it is named, and stops nothing.
    assert!(kept.contains("aboard: Git could not list the worktrees"), "{kept}");

    // What changed since the list stays.
    fs::write(late.join("README"), "Changed\n").unwrap();
    let done = server.remove(sweep.leftovers).await.unwrap();
    assert!(done[0].1.is_ok(), "{:?}", done[0].1);
    assert!(done[1].1.as_ref().unwrap_err().to_string().contains("changed since it was listed"));
    assert!(!gone.exists() && !has_branch(&home, "kaylee/gone"));
    for (path, branch) in [
        (&late, "kaylee/late"),
        (&live, "kaylee/live"),
        (&settled, "kaylee/settled"),
        (&committed, "kaylee/committed"),
        (&changed, "kaylee/changed"),
        (&untracked, "kaylee/untracked"),
        (&other, "t3/other"),
        (&locked, "kaylee/locked"),
    ] {
        assert!(path.exists() && has_branch(&home, branch), "{branch}");
    }
    // T3 itself never had to change anything.
    assert!(t3.changes().is_empty());
}

#[tokio::test]
async fn cleanup_removes_nothing_when_t3_cannot_tell() {
    let kaylee = Kaylee::start(&[]).await;
    let (t3, home) = (&kaylee.t3, kaylee.temp.path().canonicalize().unwrap());
    real_project(&home.join("code/kaylee"));
    let server = T3 {
        client: Client::new(&t3.url, &t3.home),
        model: String::new(),
        projects: kaylee.projects.clone(),
        scratch: PathBuf::new(),
    };
    let gone = worktree(&home, "kaylee/gone", "gone");
    // An approved project that T3 has no project for, as when its folder moved: its worktrees stay.
    let lost = home.join("code/lost");
    fs::create_dir_all(lost.join(".git")).unwrap();
    real_project(&lost);
    assert_eq!(approve(&kaylee.projects, "lost", Some(&lost), "yes"), "");
    git(&lost, &["worktree", "add", "-q", "-b", "kaylee/lost", home.join("wt/lost").to_str().unwrap(), "main"]);
    let sweep = server.sweep().await.unwrap();
    assert_eq!(sweep.leftovers.len(), 1);
    assert!(
        sweep.kept.iter().any(|line| line.starts_with("lost: T3 has no project with its folder")),
        "{:?}",
        sweep.kept
    );

    for tool in ["t3_thread_list", "t3_thread_read"] {
        t3.lock().no = Some((tool, "orchestration_error", "Down."));
        assert!(server.sweep().await.is_err(), "{tool}");
        assert!(server.remove(sweep.leftovers.clone()).await.is_err(), "{tool}");
    }
    t3.lock().no = None;
    // Signed out.
    t3.lock().tokens.clear();
    assert!(server.remove(sweep.leftovers.clone()).await.is_err());
    assert!(gone.exists() && has_branch(&home, "kaylee/gone"));
}
