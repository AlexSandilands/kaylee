//! Kaylee's MCP server. The script `mcp/kaylee/kaylee` runs it, approves projects and switches tools off.
//! The package installs the script as /usr/bin/kaylee and this server as /usr/lib/kaylee/kaylee-server.
//! `docs/kaylee-mcp.md` in the repo explains the design and the setup.

mod aboard;
mod auth;
mod config;
mod http;
mod mail;
mod projects;
mod switches;
mod t3;
#[cfg(test)]
mod tests;
mod tools;

use std::{fmt, os::unix::fs::MetadataExt, path::Path, process::ExitCode};

use crate::{
    aboard::Aboard,
    auth::Auth,
    config::{Config, MailConfig},
    mail::Mail,
    projects::Projects,
    switches::Switches,
    t3::{Login, T3, show_links, sign_in_file},
};

/// The only error type: a sentence for the caller. It never holds mail, prompts or secrets.
#[derive(Debug, PartialEq)]
pub struct Refusal(pub String);

pub type Result<T, E = Refusal> = std::result::Result<T, E>;

pub fn refuse<T>(why: impl Into<String>) -> Result<T> {
    Err(Refusal(why.into()))
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

const USAGE: &str = "\
usage: kaylee serve     serve Claude over HTTP on 127.0.0.1
       kaylee mail      serve only the mail tools, over stdio
       kaylee check     try everything the server needs, changing nothing
       kaylee projects  show approved and requested projects, and the machines T3 is linked to
       kaylee t3-login  sign in to T3 for another month
       kaylee version   the installed version
       sudo /usr/bin/kaylee approve NAME [FOLDER]
                        let remote callers start agents in a project
       sudo /usr/bin/kaylee approve-machine NAME T3-ID [scratch]
                        let them start agents on a machine that T3 is linked to
       sudo /usr/bin/kaylee tool off|on TOOL
                        switch a tool off for every client, or on again

       kaylee setup rc [INSTANCE] | mcp | mail
                        set up Remote Control, this server, or its mail tools
       kaylee status    what is set up, whether it runs, and in which version
       kaylee restart [rc [INSTANCE] | mcp]
       kaylee remove [rc [INSTANCE] | mcp]
       kaylee unlock-mail
                        unlock the mail keyring, after each reboot
       kaylee claude-mail [QUESTION]
                        Claude Code with the mail tools and nothing else";

/// The release this was built from, or "dev". `packaging/PKGBUILD` sets it.
pub const VERSION: &str = match option_env!("KAYLEE_VERSION") {
    Some(version) => version,
    None => "dev",
};

/// systemd does not restart the server after this one: see `kaylee-mcp.service`.
const BAD_SETTINGS: u8 = 78;

fn main() -> ExitCode {
    // /proc/self belongs to the effective user.
    if std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0) {
        eprintln!("kaylee: the server never runs as root");
        return ExitCode::FAILURE;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words[..] {
        ["version"] => {
            println!("{VERSION}");
            Ok(())
        }
        ["projects"] => show_projects(),
        ["serve"] => with_settings(|config| run(http::serve(config))),
        ["mail"] => with_settings_for_mail(|config| run(tools::serve_mail(Mail::new(config)))),
        ["check"] => with_settings(|config| run(check(config))),
        ["t3-login"] => sign_in_to_t3(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, why)) => {
            eprintln!("kaylee: {why}");
            ExitCode::from(code)
        }
    }
}

type Done = Result<(), (u8, Refusal)>;

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn with_settings(then: impl FnOnce(Config) -> Done) -> Done {
    then(Config::load(setting).map_err(|why| (BAD_SETTINGS, why))?)
}

fn with_settings_for_mail(then: impl FnOnce(MailConfig) -> Done) -> Done {
    then(MailConfig::load(setting).map_err(|why| (BAD_SETTINGS, why))?)
}

fn run(work: impl Future<Output = Result<()>>) -> Done {
    let runtime = tokio::runtime::Runtime::new().expect("the async runtime starts");
    runtime.block_on(work).map_err(|why| (1, why))
}

fn show_projects() -> Done {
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
        let more = format!("sudo /usr/bin/kaylee approve-machine {} {} scratch", machine.name, machine.id);
        let scratch = if machine.scratch { "and threads outside any" } else { &more };
        println!("approved   machine {}  {}, all projects  ({scratch})", machine.name, machine.id);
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

/// Needs none of the other settings, so it also works before they are all there.
fn sign_in_to_t3() -> Done {
    let url = config::t3_url(setting).map_err(|why| (BAD_SETTINGS, why))?;
    let Some(home) = setting("HOME").filter(|home| !home.is_empty()) else {
        return Err((BAD_SETTINGS, Refusal("HOME is not set".into())));
    };
    run(async {
        let login = Login::begin(&url).await?;
        println!(
            "Open this address in a browser on this machine. From another one, first run there:\n\
             ssh -L {port}:127.0.0.1:{port} <this machine>\n\n{link}\n\n\
             1. If T3 asks for a code, `t3 auth pairing create` on this machine gives one.\n\
             2. Choose Full access, and approve.\n\
             3. The browser then shows a page that cannot be reached. Copy its whole address, paste it here and \
             press Enter. It is good for one minute.",
            port = url.trim_start_matches("http://127.0.0.1:").trim_end_matches("/mcp"),
            link = login.link,
        );
        let mut address = String::new();
        if std::io::stdin().read_line(&mut address).is_err() {
            return refuse("nothing could be read");
        }
        let sign_in = login.finish(&address, &sign_in_file(Path::new(&home))).await?;
        println!(
            "Signed in to T3 for {} days. The server uses it from now on, without a restart.",
            sign_in.days_left()
        );
        Ok(())
    })
}

/// Read-only: lists threads, tool names and mailboxes, and prints only counts.
async fn check(config: Config) -> Result<()> {
    let projects = Projects::system();
    let aboard = Aboard::new(&config.aboard_url, projects.clone());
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
        match t3.check_machines().await {
            Ok(machines) => machines.into_iter().for_each(|(name, state)| report(&format!("machine {name}"), state)),
            Err(why) => report("approved machines", Err(why)),
        }
    }
    report("Aboard", aboard.check().await);
    match config.mail {
        Some(mail) => {
            let names = Mail::new(mail).list_mailboxes().await;
            report("mail", names.map(|list| format!("{} mailboxes", list.mailboxes.len())));
        }
        None => report("mail", Ok("not set up".into())),
    }
    if failed { refuse("some checks failed") } else { Ok(()) }
}
