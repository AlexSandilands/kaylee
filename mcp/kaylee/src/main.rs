//! Kaylee's MCP server. The script `mcp/kaylee/kaylee` runs it, approves projects and switches tools off.
//! The package installs the script as /usr/bin/kaylee and this server as /usr/lib/kaylee/kaylee-server.
//! `docs/mcp.md` in the repo explains the design and the setup, and `docs/architecture.md` the code.

mod aboard;
mod auth;
mod cli;
mod config;
mod error;
mod finance;
mod http;
mod limit;
mod mail;
mod projects;
mod switches;
mod t3;
#[cfg(test)]
mod tests;
mod tools;

use std::{os::unix::fs::MetadataExt, process::ExitCode};

pub use crate::error::{Refusal, Result, refuse};
use crate::{
    cli::{check, clean_up, run, show_projects, sign_in_to_t3, with_settings, with_settings_for_mail},
    mail::Mail,
};

const USAGE: &str = "\
usage: kaylee serve     serve Claude over HTTP on 127.0.0.1
       kaylee mail      serve only the mail tools, over stdio
       kaylee check     try everything the server needs, changing nothing
       kaylee projects  show approved and requested projects, and the machines T3 is linked to
       kaylee t3-login  sign in to T3 for another month
       kaylee cleanup   remove Kaylee's worktrees that no thread uses and that hold nothing new, after a yes
       kaylee version   the installed version
       sudo /usr/bin/kaylee approve NAME [FOLDER]
                        let remote callers start agents in a project
       sudo /usr/bin/kaylee approve-machine NAME T3-ID [scratch]
                        let them start agents on a machine that T3 is linked to
       sudo /usr/bin/kaylee tool off|on TOOL
                        switch a tool off for every client, or on again

       kaylee setup rc [INSTANCE] | mcp | mail | finance
                        set up Remote Control, this server, its mail tools, or Kaylee Finance
       kaylee status    what is set up, whether it runs, and in which version
       kaylee restart [rc [INSTANCE] | mcp]
       kaylee remove [rc [INSTANCE] | mcp]
       kaylee unlock-mail
                        unlock the mail keyring, after each reboot
       kaylee claude-mail [QUESTION]
                        Claude Code with the mail tools and nothing else
       kaylee finance check | sync | ibkr | backfill | backup | restore FILE
                        the root commands for Kaylee Finance, to run with sudo";

/// The release this was built from, or "dev". `packaging/PKGBUILD` sets it.
pub const VERSION: &str = match option_env!("KAYLEE_VERSION") {
    Some(version) => version,
    None => "dev",
};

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
        ["cleanup"] => clean_up(),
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
