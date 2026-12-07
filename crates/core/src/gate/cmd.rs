use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;

/// `drover verdict …`: record a verdict, or `verdict check` a draft first.
#[derive(clap::Args)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub struct Args {
    #[command(subcommand)]
    pub cmd: Option<Sub>,
    #[arg(required = true)]
    fleet: Option<String>,
    #[arg(required = true)]
    issue: Option<u64>,
    #[arg(required = true, value_parser = ["PASS", "FAIL"])]
    verdict: Option<String>,
    #[arg(help = "Full 40-hex head sha that was reviewed")]
    #[arg(long, required = true)]
    sha: Option<String>,
    #[arg(help = "The reviewer's verdict.md")]
    #[arg(long, required = true)]
    file: Option<String>,
}

#[derive(clap::Subcommand)]
pub enum Sub {
    #[command(
        about = "Lint a draft verdict.md: the refusal `drover verdict` would give it and the expected shape, exit 1; logs nothing, needs no sha"
    )]
    Check {
        fleet: String,
        issue: u64,
        #[arg(help = "The reviewer's draft verdict.md")]
        #[arg(long)]
        file: String,
    },
}

impl Args {
    /// The fleet and issue it names.
    pub fn of(self) -> (String, String) {
        match self.cmd {
            Some(Sub::Check { fleet, issue, .. }) => (fleet, issue.to_string()),
            None => (
                self.fleet.unwrap_or_default(),
                self.issue.unwrap_or_default().to_string(),
            ),
        }
    }
}

/// `drover verdict` or `drover verdict check`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    match a {
        Args {
            cmd: Some(Sub::Check { fleet, issue, file }),
            ..
        } => super::lint(ctx, cfg, r, out, (&fleet, issue), &file),
        Args {
            fleet: Some(fleet),
            issue: Some(issue),
            verdict: Some(v),
            sha: Some(sha),
            file: Some(file),
            ..
        } => {
            super::record(ctx, cfg, r, out, (&fleet, issue), v == "PASS", &sha, &file)?;
            let id = format!("{sha}-{v}");
            let _ = crate::drive::kick_once(ctx, r, (&fleet, issue), "verdict", Some(&id));
            Ok(0)
        }
        _ => anyhow::bail!("drover verdict needs <fleet> <issue> <PASS|FAIL> --sha --file"),
    }
}
