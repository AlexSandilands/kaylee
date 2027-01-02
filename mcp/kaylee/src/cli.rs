//! The commands of the server other than `serve` and `mail`: `check`, `projects`, `t3-login` and `cleanup`, and what
//! every command needs to load its settings and run.

use std::{
    io::{IsTerminal, Write},
    path::Path,
    time::SystemTime,
};

use crate::{
    Refusal, Result,
    auth::Auth,
    backup::Backup,
    config::{self, Config, MailConfig},
    finance::Finance,
    mail::Mail,
    projects::Projects,
    refuse,
    switches::Switches,
    t3::{PATIENCE, T3, find_command, show_links, show_machine, shown, sign_in, sign_in_file},
};

/// systemd does not restart the server after this one: see `kaylee-mcp.service`.
const BAD_SETTINGS: u8 = 78;

/// How a command ended: the exit code and the reason, if it failed.
pub type Done = Result<(), (u8, Refusal)>;

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

pub fn with_settings(then: impl FnOnce(Config) -> Done) -> Done {
    then(Config::load(setting).map_err(|why| (BAD_SETTINGS, why))?)
}

pub fn with_settings_for_mail(then: impl FnOnce(MailConfig) -> Done) -> Done {
    then(MailConfig::load(setting).map_err(|why| (BAD_SETTINGS, why))?)
}

pub fn run(work: impl Future<Output = Result<()>>) -> Done {
    let runtime = tokio::runtime::Runtime::new().expect("the async runtime starts");
    runtime.block_on(work).map_err(|why| (1, why))
}

/// `kaylee projects`.
pub fn show_projects() -> Done {
    let projects = Projects::system();
    for project in projects.approved().map_err(|why| (1, why))? {
        println!("approved   {}  {}", project.name, project.folder.display());
    }
    for name in projects.requested() {
        println!("requested  {name}  (sudo /usr/bin/kaylee approve {name})");
    }
    show_machines(&projects).map_err(|why| (1, why))
}

fn show_machines(projects: &Projects) -> Result<()> {
    let machines = projects.machines()?;
    for machine in &machines {
        println!("{}", show_machine(machine));
    }
    // Without T3 the rest is still worth showing.
    let links = async {
        let home = setting("HOME").filter(|home| !home.is_empty());
        let home = home.ok_or_else(|| Refusal("HOME is not set".into()))?;
        show_links(&config::t3_url(setting)?, Path::new(&home), &machines).await
    };
    let runtime = tokio::runtime::Runtime::new().expect("the async runtime starts");
    match runtime.block_on(links) {
        Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
        Err(why) => eprintln!("The machines that T3 is linked to cannot be shown: {why}"),
    }
    Ok(())
}

/// `kaylee t3-login`. Needs none of the other settings, so it also works before they are all there.
/// It asks for no yes: whoever can run it can also run the `t3` command that it uses.
pub fn sign_in_to_t3() -> Done {
    let url = config::t3_url(setting).map_err(|why| (BAD_SETTINGS, why))?;
    let Some(home) = setting("HOME").filter(|home| !home.is_empty()) else {
        return Err((BAD_SETTINGS, Refusal("HOME is not set".into())));
    };
    let home = Path::new(&home);
    let file = sign_in_file(home);
    let t3 = find_command(home, &setting("PATH").unwrap_or_default());
    run(async {
        let signed_in = sign_in(&url, &file, t3.as_deref(), PATIENCE, |why, link| {
            println!("Signing in without a browser did not work: {why}.\n\n{}", in_a_browser(&url, link));
            let mut address = String::new();
            match std::io::stdin().read_line(&mut address) {
                Ok(_) => Ok(address),
                Err(_) => refuse("nothing could be read"),
            }
        })
        .await?;
        println!(
            "Signed in to T3 for {} days. The server uses it from now on, without a restart.",
            signed_in.days_left()
        );
        Ok(())
    })
}

/// What to do with the link. The port has to stay the same in the address, as T3 refuses a sign-in for another one.
fn in_a_browser(url: &str, link: &str) -> String {
    let port = url.trim_start_matches("http://127.0.0.1:").trim_end_matches("/mcp");
    let other = port.parse::<u16>().ok().and_then(|port| port.checked_add(1)).unwrap_or(3774);
    format!(
        "Open this address in a browser on this machine:\n\n{link}\n\n\
         From another machine, first run there:\n\
         ssh -L {port}:127.0.0.1:{port} <this machine>\n\
         If port {port} is taken there, as by a T3 of its own, run these instead, and open the address in the \
         Chromium that the second one starts:\n\
         ssh -L {other}:127.0.0.1:{port} <this machine>\n\
         chromium --user-data-dir=\"$(mktemp -d)\" \
         --host-resolver-rules='MAP 127.0.0.1:{port} 127.0.0.1:{other}'\n\n\
         1. If T3 asks for a code, `t3 auth pairing create` on this machine gives one.\n\
         2. Choose Full access, and approve.\n\
         3. The browser then shows a page that cannot be reached. Copy its whole address, paste it here and \
         press Enter. It is good for one minute."
    )
}

/// `kaylee check`. Read-only: lists threads, tool names and mailboxes, and prints only counts.
pub async fn check(config: Config) -> Result<()> {
    let projects = Projects::system();
    let mut failed = false;
    let mut report = |what: &str, result: Result<String>| match result {
        Ok(text) => println!("ok      {what}: {text}"),
        Err(why) => {
            failed = true;
            println!("FAILED  {what}: {why}");
        }
    };

    report("sign-in keys", Auth::new(&config).check().await);
    let approved = projects.approved();
    report(
        "approved projects",
        approved.as_ref().map(|all| all.len().to_string()).map_err(|why| Refusal(why.0.clone())),
    );
    let off = Switches::beside(&projects).names();
    report("switched-off tools", off.map(|names| if names.is_empty() { "none".into() } else { names.join(", ") }));
    let t3 = T3::new(&config, projects.clone());
    let sign_in = t3.check_sign_in();
    let signed_in = sign_in.is_ok();
    report("T3 sign-in", sign_in);
    if signed_in {
        report("T3", t3.check().await);
        for project in approved.unwrap_or_default() {
            let threads = t3.list(None, Some(&project.name)).await;
            report(&format!("T3 threads in {}", project.name), threads.map(|list| list.threads.len().to_string()));
        }
        for line in t3.check_machines().await {
            println!("{line}");
        }
    }
    match config.mail {
        Some(mail) => {
            let names = Mail::new(mail).list_mailboxes().await;
            report("mail", names.map(|list| format!("{} mailboxes", list.mailboxes.len())));
        }
        None => report("mail", Ok("not set up".into())),
    }
    match config.finance {
        Some(socket) => {
            let health = Finance::new(socket).ask(serde_json::json!({ "query": "health" })).await;
            report(
                "Kaylee Finance",
                health.map(|health| match health["problems"].as_array().map(Vec::len).unwrap_or(0) {
                    0 => "answers, and its data is current".into(),
                    n => format!("answers, with {n} problems (kaylee status finance)"),
                }),
            );
        }
        None => report("Kaylee Finance", Ok("not set up".into())),
    }
    // A late backup is the other machine's trouble, not the server's, so it does not fail the check.
    let backup = config.backup.as_deref().map(|folder| Backup::new(folder).status(SystemTime::now()));
    report("backup", Ok(backup.map_or("not set up".into(), |status| status.summary())));
    if failed { refuse("some checks failed") } else { Ok(()) }
}

/// `kaylee cleanup`: removes Kaylee's worktrees that nothing needs any more, in the approved projects on this machine.
/// It lists them first and removes them only after a yes typed in a terminal. There is no way around that question.
/// Like `kaylee t3-login`, it needs only T3's address and HOME, as the server's settings are not in a terminal.
pub fn clean_up() -> Done {
    let url = config::t3_url(setting).map_err(|why| (BAD_SETTINGS, why))?;
    let Some(home) = setting("HOME").filter(|home| !home.is_empty()) else {
        return Err((BAD_SETTINGS, Refusal("HOME is not set".into())));
    };
    run(clean_up_with(T3::on_host(&url, Path::new(&home), Projects::system())))
}

async fn clean_up_with(t3: T3) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return refuse("kaylee cleanup asks before it removes anything, so it only runs in a terminal");
    }
    t3.check_sign_in()?;
    let sweep = t3.sweep().await?;
    for line in &sweep.kept {
        println!("keep    {line}");
    }
    if sweep.leftovers.is_empty() {
        println!("Nothing to remove.");
        return Ok(());
    }
    for leftover in &sweep.leftovers {
        let worktree = &leftover.worktree;
        println!("remove  {}  {}  (branch {})", leftover.project, shown(&worktree.path), worktree.branch);
    }
    print!(
        "\nRemove these {} worktrees and their branches? No thread in T3 uses them, and they hold nothing that main \
         lacks, apart from files Git ignores, such as build output or a local .env, which go too. [y/N] ",
        sweep.leftovers.len()
    );
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if !["y", "yes"].contains(&answer.trim().to_lowercase().as_str()) {
        println!("Nothing was removed.");
        return Ok(());
    }
    let mut failed = false;
    for (leftover, outcome) in t3.remove(sweep.leftovers).await? {
        let path = shown(&leftover.worktree.path);
        match outcome {
            Ok(()) => println!("removed {path}"),
            Err(why) => {
                failed = true;
                println!("kept    {path}: {why}");
            }
        }
    }
    if failed { refuse("some worktrees were kept") } else { Ok(()) }
}
