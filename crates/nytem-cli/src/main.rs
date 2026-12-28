//! Command-line program for nytem.

mod chat;
mod last;
mod pick;
mod prove;
mod setup;
mod window;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::Utc;
use clap::{Parser, Subcommand};
use nytem_core::agent::{
    default_change_steps, AgentConfig, AgentEvent, DEFAULT_GOAL, GOAL_LIMIT_BYTES, MAX_AGENT_STEPS,
    MAX_CHANGE_STEPS,
};
use nytem_core::checks::{self, CheckStatus, CHECKS_FILE, DEFAULT_CHECK_TIMEOUT};
use nytem_core::deps::{self, HttpRegistry, RECENT_DAYS};
use nytem_core::proof::{run_proven, ProvenOutcome};
use nytem_core::rules::{self, RULES_FILE};
use nytem_core::snapshot::{self, DEFAULT_LIMIT_BYTES};
use std::sync::Arc;
use std::time::Duration;

use nytem_core::services::{service, DAILY_TOKENS, USAGE_FILE};
use nytem_core::{
    builtin_registry, check_dependencies, client_from_settings, run_plan_blocking, Backlog,
    Capability, ChangeExplain, DiffReview, Limits, Outcome, Registry, RulesReview, Step,
};

#[derive(Debug, Parser)]
#[command(
    name = "nytem",
    version,
    about = "An AI agent that solves everyday developer problems."
)]
struct Cli {
    /// Offline mode: no cloud model is used and no package registry is asked, so nytem itself
    /// sends nothing out. Only the offline checks work (rules, snapshots, restore, checks).
    /// Same as setting NYTEM_LOCAL_ONLY=1.
    #[arg(long, global = true)]
    local_only: bool,

    /// With no command, the interactive screen opens.
    #[command(subcommand)]
    command: Option<Command>,
}

/// The first line of each comment is what `nytem --help` lists, so it is short. The rest is
/// shown by `nytem COMMAND --help`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Open the chat screen (the same as plain `nytem`)
    ///
    /// Type a goal and watch the agent work on it. Type /help there for its commands.
    Chat {
        /// The project the agent works on.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Give the agent one job, such as: nytem do "fix the failing test"
    ///
    /// A model decides step by step which tool to use, then writes a report. By default it is
    /// autonomous: it can edit, delete, run commands and install without asking. A snapshot is
    /// taken before the first change. Use --ask to be asked before each change, or --read-only to
    /// let it look only. What it reads is sent to the model, with credentials removed first.
    #[command(name = "do", visible_alias = "agent")]
    Agent {
        /// The job, in your own words.
        #[arg(conflicts_with = "goal")]
        job: Vec<String>,
        /// The project to work in.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// The job, for older scripts.
        #[arg(long, hide = true)]
        goal: Option<String>,
        /// Ask before each change instead of acting on its own.
        #[arg(long, visible_alias = "allow-changes", conflicts_with = "read_only")]
        ask: bool,
        /// Let the agent look only: no edits, deletes, commands or installs.
        #[arg(long)]
        read_only: bool,
        /// Kept so older commands still work. Autonomous is already the default.
        #[arg(long, hide = true)]
        autonomous: bool,
        /// The most steps the agent may take.
        #[arg(long)]
        max_steps: Option<usize>,
    },

    /// Show what the agent's last job changed, line by line
    Changes {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Put the files of the agent's last job back
    ///
    /// Files that you changed since are left alone and named.
    Undo {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },

    /// Bring the agent's version back after an undo
    Redo {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },

    /// Run your project's tests, without the AI
    ///
    /// The same check that a receipt uses: checks.toml when there is one, else the usual tests for
    /// Rust, npm, Go and Python. Exits 1 if it does not pass.
    Test {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Prove the work of any AI tool: Claude Code, Codex, Cursor, Antigravity or you
    ///
    /// Nytem runs your project's tests before and after the work and writes a receipt. It needs no
    /// key and sends nothing out. For example: nytem prove run -- claude
    Prove {
        #[command(subcommand)]
        step: prove::Step,
    },

    /// Connect the free AI model (once)
    ///
    /// Asks for your free Groq key, checks it, and saves it in your own user folder. Nothing is
    /// shown while you type the key.
    Setup,

    /// List the AI models, or switch: nytem model local
    Model {
        /// groq, qwen, deepseek, nvidia or local. Leave it out to see the list.
        name: Option<String>,
    },

    /// Say what works and what is missing
    ///
    /// Checks the key, the model, and the tools your own projects may need.
    Doctor,

    /// Open Nytem in your browser, with buttons instead of commands
    ///
    /// The same agent. It runs on this computer only, and asks before each change.
    Window {
        /// The project the agent works on. Leave it out to choose a folder in the window.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Print the link instead of opening the browser.
        #[arg(long)]
        no_open: bool,
    },

    /// Review your uncommitted change with the AI
    ///
    /// The change is sent to the AI model you use, with credentials removed first.
    Review {
        /// Git repository to review.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Explain your uncommitted change to a reviewer, with the AI
    ///
    /// A short summary and what to check first. The change is sent to the model, with credentials
    /// removed first. New files not yet added to git are listed by name only and never read.
    Explain {
        /// Git repository to explain.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Check your uncommitted change against your written rules, with the AI
    ///
    /// The rules in AGENTS.md, CLAUDE.md and rules.toml and the change are sent to the model, with
    /// credentials removed first. With no written rules, nothing is sent.
    RulesReview {
        /// Git repository to review.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Find lines that break a rule in rules.toml
    ///
    /// Exits 1 if any line breaks a rule.
    Rules {
        /// Project folder that holds rules.toml.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Scan a live website you are allowed to test for security loopholes
    ///
    /// Sends plain GET requests to pages the site already serves and reports headers, cookies,
    /// exposed files and other things a visitor can see that an attacker could use. It never sends
    /// attacks, logs in or tries to break in. Only scan a site you own or are allowed to test.
    /// Exits 1 if anything high or medium risk is found.
    Scan {
        /// The site's address, such as https://example.com.
        url: String,
        /// Skip the "only scan a site you are allowed to test" question.
        #[arg(long)]
        yes: bool,
        /// Write a full report to a file. With no path, writes nytem-scan-report.md.
        #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = "nytem-scan-report.md")]
        report: Option<PathBuf>,
        /// Fold in an OWASP ZAP JSON report, so both scans appear in one report.
        #[arg(long, value_name = "FILE")]
        zap: Option<PathBuf>,
    },

    /// Look for missing or very new packages in a dependency file
    ///
    /// Checks each name against its public registry. Exits 1 on a missing, invalid or unverifiable
    /// name. A name first published within 30 days is a warning only.
    #[command(name = "check-deps")]
    CheckDeps {
        /// Cargo.toml, package.json or requirements.txt.
        file: PathBuf,
    },

    /// Run the commands listed in checks.toml, one by one
    ///
    /// Exits 1 if any check does not pass.
    Checks {
        /// Project folder that holds checks.toml.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Save a copy of the project now
    Snapshot {
        /// Folder to snapshot.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// List the saved copies
    Snapshots {
        /// Folder whose snapshots to list.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },

    /// Go back to a saved copy (shows it first; --yes does it)
    ///
    /// This also overwrites changes you made yourself since then. To put back only what the agent
    /// did, use `nytem undo`.
    Restore {
        /// Snapshot id, from `nytem snapshots`.
        id: String,
        /// Folder to restore into.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Actually overwrite files. Without this flag nothing is changed.
        #[arg(long)]
        yes: bool,
    },

    /// Let your editor's AI use nytem (your editor starts this)
    ///
    /// An MCP server on standard input and output. Its tools cannot edit or delete project files.
    /// They run no project commands, except your tests when you add --prove. Do not type into it.
    Mcp {
        /// The one project folder the tools work on.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Also offer prove_start and prove_finish, which run the project's own tests.
        #[arg(long)]
        prove: bool,
    },

    /// List the built-in checks (for contributors)
    #[command(hide = true)]
    List,

    /// Run read-only checks side by side (for contributors)
    ///
    /// Each argument is capability=input, such as `dependency-check=Cargo.toml rules-check=.`. A
    /// step that finds problems still completes: read its report. Exits 1 only if a step could not
    /// run.
    #[command(hide = true)]
    Run {
        /// Steps to run, each as capability=input.
        #[arg(required = true)]
        steps: Vec<String>,
    },
}

/// The name a setting has now. It was called `TRIPLE_M_...` before the program was renamed, and
/// settings that people saved then still work.
fn setting_name(name: &str) -> String {
    match name.strip_prefix("TRIPLE_M_") {
        Some(rest) => format!("NYTEM_{rest}"),
        None => name.to_string(),
    }
}

/// Takes over environment variables that still have the old name. The new name wins.
fn take_over_old_names() {
    for (name, value) in std::env::vars_os() {
        let Some(name) = name.to_str() else { continue };
        let now = setting_name(name);
        if now != name && std::env::var_os(&now).is_none() {
            std::env::set_var(now, value);
        }
    }
}

fn main() -> Result<()> {
    take_over_old_names();
    // Settings and keys may come from a .env file in the folder the command runs in.
    // Only the .env in the folder you run from. `dotenvy::dotenv()` would also search parent
    // folders, so a file you never saw could change your settings.
    // A model you chose in your own settings that is paid, a trial or on this computer comes first
    // of all: a project must not be able to move your code from your computer to a cloud.
    let own = setup::config_path().and_then(|path| dotenvy::from_path_iter(path).ok());
    let chosen = own.and_then(|settings| {
        settings
            .flatten()
            .find(|(name, value)| setting_name(name) == PROVIDER && service(value).is_some())
    });
    if let Some((_, value)) = chosen.filter(|_| std::env::var_os(PROVIDER).is_none()) {
        std::env::set_var(PROVIDER, value);
    }
    // Where the tokens of a paid model are counted.
    if let Some(path) = setup::config_path() {
        std::env::set_var(USAGE_FILE, path.with_file_name("tokens-today.json"));
    }
    load_project_env(Path::new(".env"));
    // Then the key saved by `nytem setup`. Real environment variables and the project .env
    // come first: a variable that is already set stays as it is.
    let saved = setup::config_path().and_then(|path| dotenvy::from_path_iter(path).ok());
    for (name, value) in saved.into_iter().flatten().flatten() {
        let name = setting_name(&name);
        if std::env::var_os(&name).is_none() {
            std::env::set_var(name, value);
        }
    }
    init_tracing();
    let cli = Cli::parse();
    if cli.local_only {
        std::env::set_var("NYTEM_LOCAL_ONLY", "1");
    }
    let command = cli.command.unwrap_or(Command::Chat {
        root: PathBuf::from("."),
    });
    match command {
        Command::Chat { root } => chat::run(root),
        Command::Window { root, no_open } => window::run(root, !no_open),
        Command::Mcp { root, prove } => run_mcp(root, prove),
        Command::Prove { step } => prove::run(step),
        Command::Setup => setup::run_setup(),
        Command::Model { name } => setup::choose_model(name.as_deref(), "nytem ").map(|_| ()),
        Command::Changes { root } => last::show(&root),
        Command::Undo { root, yes } => last::command(&root, true, yes),
        Command::Redo { root, yes } => last::command(&root, false, yes),
        Command::Test { root } => {
            if !chat::test(&root, None) {
                bail!("The tests did not pass.");
            }
            Ok(())
        }
        Command::Doctor => setup::run_doctor(),
        Command::List => list(),
        Command::Snapshot { root } => take_snapshot(&root),
        Command::Snapshots { root } => show_snapshots(&root),
        Command::Restore { id, root, yes } => restore(&root, &id, yes),
        Command::CheckDeps { file } => check_deps(&file),
        Command::Checks { root } => run_checks(&root),
        Command::Rules { root } => run_rules(&root),
        Command::Scan {
            url,
            yes,
            report,
            zap,
        } => run_scan(&url, yes, report.as_deref(), zap.as_deref()),
        Command::Run { steps } => run_steps(&steps),
        Command::Review { root } => run_review(&root),
        Command::Agent {
            job,
            root,
            goal,
            ask,
            read_only,
            autonomous: _,
            max_steps,
        } => {
            let job = match goal {
                Some(goal) => goal,
                None if job.is_empty() => DEFAULT_GOAL.to_string(),
                None => job.join(" "),
            };
            run_agent_command(&root, &job, ask, !ask && !read_only, max_steps)
        }
        Command::Explain { root } => run_explain(&root),
        Command::RulesReview { root } => run_rules_review(&root),
    }
}

const PROVIDER: &str = "NYTEM_PROVIDER";

/// Said instead of cutting a job short without a word.
pub(crate) const TOO_LONG: &str = "That job is too long: write it in up to 2,000 letters. You can put the details in a file in the project and name that file.";

/// Whether a project's `.env` may give this variable this value. It may not turn on a paid, trial
/// or local model: that would spend your money, or send code somewhere you did not choose.
fn project_may_set(name: &str, value: &str) -> bool {
    is_own_setting(name)
        && !(name == PROVIDER && service(value).is_some())
        && ![
            "NYTEM_LOCAL_MODEL",
            "NYTEM_LOCAL_PORT",
            nytem_core::sandbox::SETTING,
            DAILY_TOKENS,
            USAGE_FILE,
        ]
        .contains(&name)
}

/// Whether a project's `.env` may set this variable. Only nytem's own settings: the file
/// belongs to the project, which you may have only just downloaded. Taking everything from it
/// would let it set `HTTPS_PROXY` and `SSL_CERT_FILE` and so read your key on its way out, and
/// would hand the project's own secrets to every command the agent runs.
fn is_own_setting(name: &str) -> bool {
    ["NYTEM_", "GROQ_", "GEMINI_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || name == "RUST_LOG"
}

/// Reads nytem's settings from a project's `.env`. A variable that is already set wins.
fn load_project_env(path: &Path) {
    let Ok(entries) = dotenvy::from_path_iter(path) else {
        return;
    };
    // Lines that cannot be read are skipped: the file may hold things meant for other programs.
    for (name, value) in entries.flatten() {
        let name = setting_name(&name);
        if is_own_setting(&name) && !project_may_set(&name, &value) {
            eprintln!("The .env file in this folder tried to set {name}. That is only allowed in your own settings file, so it was ignored.");
        } else if is_own_setting(&name) && std::env::var_os(&name).is_none() {
            std::env::set_var(&name, value);
        }
    }
}

/// Logs go to stderr, so stdout holds only the command's output. Set RUST_LOG to change the level.
fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

fn list() -> Result<()> {
    let registry = builtin_registry();
    let backlog = Backlog::embedded()?;
    tracing::debug!(
        capabilities = registry.len(),
        problems = backlog.problems.len(),
        "loaded registry and backlog"
    );

    println!("Registered capabilities: {}", registry.len());
    if registry.is_empty() {
        println!("  none yet");
    }
    for id in registry.ids() {
        println!("  {id}");
    }

    println!();
    println!(
        "Problem backlog ({} problems, by rank):",
        backlog.problems.len()
    );
    let mut ranked: Vec<_> = backlog.problems.iter().collect();
    ranked.sort_by_key(|problem| problem.rank);
    for problem in ranked {
        println!(
            "  {:>2}  {:<30} {:<10} {}",
            problem.rank,
            problem.id,
            problem.scope.as_str(),
            problem.status.as_str()
        );
    }
    Ok(())
}

fn take_snapshot(root: &Path) -> Result<()> {
    let id = snapshot::new_id();
    let manifest = snapshot::create(root, &id, DEFAULT_LIMIT_BYTES)?;
    let bytes: u64 = manifest.files.iter().map(|f| f.bytes).sum();
    println!(
        "Snapshot {id} saved: {} files, {bytes} bytes.",
        manifest.files.len()
    );
    println!("Stored in {}", snapshot::store(root).join(&id).display());
    println!("Note: .env and .git were not copied.");
    Ok(())
}

fn show_snapshots(root: &Path) -> Result<()> {
    let ids = snapshot::list(root)?;
    if ids.is_empty() {
        println!("No snapshots yet.");
    }
    for id in ids {
        println!("{id}");
    }
    Ok(())
}

fn restore(root: &Path, id: &str, yes: bool) -> Result<()> {
    let plan = snapshot::restore(root, id, yes)?;
    if !yes {
        println!("Dry run for snapshot {id}. Nothing was changed.");
    } else if plan.to_write.is_empty() && plan.to_remove.is_empty() {
        println!("Snapshot {id} already matches the tree. Nothing was changed.");
    } else {
        println!(
            "Restored snapshot {id}: {} file(s) put back, {} removed.",
            plan.to_write.len(),
            plan.to_remove.len()
        );
    }
    println!("  files to overwrite: {}", plan.to_write.len());
    for path in &plan.to_write {
        println!("    {path}");
    }
    println!(
        "  files the agent created, to remove: {}",
        plan.to_remove.len()
    );
    for path in &plan.to_remove {
        println!("    {path}");
    }
    println!("  files already matching: {}", plan.unchanged);
    println!(
        "  files not in the snapshot (left alone): {}",
        plan.kept.len()
    );
    for path in &plan.kept {
        println!("    {path}");
    }
    if !yes && !(plan.to_write.is_empty() && plan.to_remove.is_empty()) {
        println!();
        println!("To make these changes, run again with --yes.");
    }
    Ok(())
}

fn check_deps(file: &Path) -> Result<()> {
    let name = file.display().to_string();
    let text = std::fs::read_to_string(file).with_context(|| format!("could not read {name}"))?;
    let dependencies = deps::parse_manifest(&name, &text)?;
    println!(
        "Checking {} dependencies from {name} (one registry request per second)...",
        dependencies.len()
    );

    let results = check_dependencies(
        &dependencies,
        &HttpRegistry::from_env()?,
        Utc::now(),
        RECENT_DAYS,
    );
    let mut failures = 0usize;
    for result in &results {
        let registry = result.dependency.ecosystem.label();
        let dep = &result.dependency.name;
        match &result.outcome {
            Outcome::Ok => println!("  ok        {dep:<32} {registry}"),
            Outcome::Recent { first_published } => println!(
                "  RECENT    {dep:<32} {registry}, first published {}",
                first_published.format("%Y-%m-%d")
            ),
            Outcome::Missing => {
                failures += 1;
                println!("  MISSING   {dep:<32} no such package on {registry}");
            }
            Outcome::Invalid => {
                failures += 1;
                println!("  INVALID   {dep:<32} not a valid package name; not sent");
            }
            Outcome::Error(message) => {
                failures += 1;
                println!("  ERROR     {dep:<32} could not check on {registry}: {message}");
            }
        }
    }

    let recent = results
        .iter()
        .filter(|r| matches!(r.outcome, Outcome::Recent { .. }))
        .count();
    println!();
    println!(
        "Summary: {} checked, {failures} failed, {recent} recent (warning only).",
        results.len()
    );
    if failures > 0 {
        bail!(
            "{failures} dependenc{} failed the check",
            if failures == 1 { "y" } else { "ies" }
        );
    }
    Ok(())
}

fn run_checks(root: &Path) -> Result<()> {
    let path = root.join(CHECKS_FILE);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no {CHECKS_FILE} in {}", root.display()))?;
    let specs = checks::parse_checks(&text)?;
    if specs.is_empty() {
        bail!("{CHECKS_FILE} lists no checks");
    }
    println!("Running {} check(s) from {}.", specs.len(), path.display());
    println!("These are commands from your project. They can change files in it.");
    println!(
        "Each command runs without a shell, and stops after {} minutes.",
        DEFAULT_CHECK_TIMEOUT.as_secs() / 60
    );
    println!();

    let mut failed = 0usize;
    for spec in &specs {
        println!("== {} : {}", spec.name, spec.command.join(" "));
        let result = checks::run_check(spec, root, DEFAULT_CHECK_TIMEOUT);
        match &result.status {
            CheckStatus::Passed => println!("   PASSED"),
            CheckStatus::Failed(code) => {
                failed += 1;
                let code = code.map_or("signal".to_string(), |c| format!("exit code {c}"));
                println!("   FAILED ({code})");
            }
            CheckStatus::TimedOut => {
                failed += 1;
                println!("   TIMED OUT");
            }
            CheckStatus::NotRunnable(message) => {
                failed += 1;
                println!("   NOT RUN: {message}");
            }
        }
        if !result.status.is_pass() {
            for line in &result.tail {
                println!("   | {line}");
            }
        }
        println!();
    }

    println!(
        "Summary: {} passed, {failed} did not pass.",
        specs.len() - failed
    );
    if failed > 0 {
        bail!("{failed} check(s) did not pass");
    }
    Ok(())
}

fn run_rules(root: &Path) -> Result<()> {
    let path = root.join(RULES_FILE);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no {RULES_FILE} in {}", root.display()))?;
    let rules = rules::parse_rules(&text)?;
    if rules.is_empty() {
        bail!("{RULES_FILE} lists no rules");
    }
    println!(
        "Checking the project against {} rule(s) from {}.",
        rules.len(),
        path.display()
    );
    let violations = rules::check_tree(root, &rules)?;
    for violation in &violations {
        println!();
        println!(
            "{}:{}  [{}]",
            violation.path, violation.line, violation.rule_id
        );
        println!("    {}", violation.text);
        println!("    rule: {}", violation.description);
    }
    println!();
    println!("Summary: {} violation(s).", violations.len());
    for name in ["AGENTS.md", "CLAUDE.md"] {
        if root.join(name).is_file() {
            println!("Note: {name} is not checked. Only rules in {RULES_FILE} are enforced.");
        }
    }
    if !violations.is_empty() {
        bail!("{} rule violation(s) found", violations.len());
    }
    Ok(())
}

fn run_scan(url: &str, yes: bool, report: Option<&Path>, zap: Option<&Path>) -> Result<()> {
    use nytem_core::scan::{self, Risk};
    use std::io::{IsTerminal, Write};

    if !yes {
        println!("Only scan a website you own, or one you are allowed to test.");
        if std::io::stdin().is_terminal() {
            print!("Are you allowed to test {url}? [y] yes   [n] no  ");
            let _ = std::io::stdout().flush();
            let ok = crate::chat::ask_key() == 'y';
            println!();
            if !ok {
                bail!("Stopped. Only scan a site you are allowed to test.");
            }
        } else {
            bail!("There is no keyboard to ask on. Add --yes only for a site you are allowed to test.");
        }
    }

    // Lets the fetcher reach a site on this computer straight, not through a proxy.
    std::env::set_var("NYTEM_SCAN_URL", url);
    let fetch = scan::HttpFetch::new().map_err(|e| anyhow::anyhow!(e))?;
    println!("Scanning {url} (safe GET requests only)...");
    let mut findings = scan::scan_site(&fetch, url).map_err(|e| anyhow::anyhow!(e))?;

    // Fold in an OWASP ZAP report, if given, so both scans appear in one report.
    if let Some(path) = zap {
        let json = std::fs::read_to_string(path)
            .with_context(|| format!("could not read the ZAP report {}", path.display()))?;
        let from_zap = scan::parse_zap(&json).map_err(|e| anyhow::anyhow!(e))?;
        println!("Added {} finding(s) from the ZAP report.", from_zap.len());
        findings.extend(from_zap);
        findings.sort_by(|a, b| a.risk.cmp(&b.risk).then(a.what.cmp(&b.what)));
    }

    let high_or_medium = findings
        .iter()
        .filter(|f| matches!(f.risk, Risk::High | Risk::Medium))
        .count();

    if findings.is_empty() {
        println!();
        println!("No loopholes found by this scan. It checks headers, cookies, TLS and a few");
        println!("exposed paths only, so it cannot prove the whole site is safe.");
    } else {
        for finding in &findings {
            println!();
            println!("[{}] {}", finding.risk.word(), finding.what);
            println!("    where: {}", finding.at);
            println!("    why:   {}", finding.why);
            println!("    fix:   {}", finding.fix);
        }
        println!();
        println!("Summary: {} finding(s).", findings.len());
        println!("This scan only looks; fix each one in the site's own code or server settings.");
    }

    // The full report is written whatever the result, so it is kept even when the scan exits 1.
    // A path ending in .html gets a styled HTML page (open it and Print to PDF); else Markdown.
    if let Some(path) = report {
        let when = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let is_html = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
        let text = if is_html {
            scan::report_html(url, &when, &findings)
        } else {
            scan::report(url, &when, &findings)
        };
        std::fs::write(path, text)
            .with_context(|| format!("could not write the report to {}", path.display()))?;
        println!();
        println!("Report written to {}", path.display());
        if is_html {
            println!("Open it in a browser, then Print and choose Save as PDF.");
        }
    }

    if high_or_medium > 0 {
        bail!("{high_or_medium} high or medium finding(s).");
    }
    Ok(())
}

fn run_steps(arguments: &[String]) -> Result<()> {
    let mut steps = Vec::new();
    for argument in arguments {
        let (capability, input) = argument
            .split_once('=')
            .with_context(|| format!("step '{argument}' must look like capability=input"))?;
        steps.push(Step {
            capability: capability.to_string(),
            input: input.to_string(),
            reason: "requested on the command line".to_string(),
        });
    }
    let reports = run_plan_blocking(Arc::new(builtin_registry()), steps, Limits::default())?;
    let mut failed = 0usize;
    for report in &reports {
        println!("== {} ({})", report.capability, report.input);
        match &report.outcome {
            Ok(text) => println!("{}", nytem_core::secrets::strip_controls(text)),
            Err(message) => {
                failed += 1;
                println!("FAILED: {message}");
            }
        }
        println!();
    }
    println!(
        "Summary: {} step(s), {failed} could not run.",
        reports.len()
    );
    if failed > 0 {
        bail!("{failed} step(s) failed");
    }
    Ok(())
}

fn run_review(root: &Path) -> Result<()> {
    let client = client_from_settings(|key| std::env::var(key).ok())?;
    let provider = client.provider().to_string();
    let limit_kb = client.max_input_bytes() / 1000;
    println!(
        "This sends the uncommitted change in {} to {provider} for review.",
        root.display()
    );
    println!("Credentials are removed first, and the diff is capped at {limit_kb} KB.");
    run_model_step(
        Box::new(DiffReview::new(Arc::from(client))),
        root,
        "review command",
    )
}

/// Serves MCP on standard input and output until the caller closes the input. Only protocol
/// messages go to standard output; everything else goes to standard error.
fn run_mcp(root: PathBuf, prove: bool) -> Result<()> {
    use std::io::{BufRead, Write};
    if !root.is_dir() {
        bail!("the folder {} does not exist.", root.display());
    }
    // Not `canonicalize`: on Windows that gives a path in which npm and other .cmd files cannot run.
    let root = std::path::absolute(root)?;
    let mut server = nytem_core::mcp::Server::new(
        root.clone(),
        Box::new(|| client_from_settings(|key| std::env::var(key).ok())),
    );
    if prove {
        let jobs = last::jobs().context("There is no folder of your own to keep receipts in.")?;
        server = server.with_proof(jobs);
    }
    eprintln!("nytem MCP server ready for {}", root.display());
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle_line(&line) {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// Reads one line from the keyboard, or None when there is no keyboard input to read.
fn read_answer() -> Option<String> {
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_lowercase()),
    }
}

fn run_agent_command(
    root: &Path,
    goal: &str,
    allow_changes: bool,
    autonomous: bool,
    max_steps: Option<usize>,
) -> Result<()> {
    use std::io::IsTerminal;
    if !root.is_dir() {
        bail!(
            "the folder {} does not exist. Give --root the real path of your project, not the example path.",
            root.display()
        );
    }
    let changes = allow_changes || autonomous;
    if goal.len() > GOAL_LIMIT_BYTES {
        bail!("{TOO_LONG}");
    }
    let client = client_from_settings(|key| std::env::var(key).ok())?;
    let provider = client.provider().to_string();
    let default_steps = if changes {
        default_change_steps(client.as_ref())
    } else {
        MAX_AGENT_STEPS
    };
    let steps_limit = max_steps.unwrap_or(default_steps);
    println!("Agent, using {provider}.");
    if let Some(service) = service(&provider) {
        println!("{}", service.notice);
    }
    println!("Goal: {goal}");
    let upper = if changes {
        MAX_CHANGE_STEPS
    } else {
        MAX_AGENT_STEPS
    };
    println!(
        "It decides for itself what to do, up to {} steps, then writes a report.",
        steps_limit.min(upper)
    );
    if changes {
        println!(
            "This run CAN CHANGE things in {}: edit and delete files, run programs, install packages.",
            root.display()
        );
        println!(
            "Before the first change, the project is copied to .nytem/snapshots so you can go back. Not copied: .env, .git and target/. A program it runs can do more than a snapshot can undo (for example over the network)."
        );
        println!("{}", nytem_core::sandbox::status());
        println!(
            "The files it reads and the results of its commands are sent to {provider}, with credentials removed first. Files named .env or holding keys are never read."
        );
    } else {
        println!(
            "It can only read. It cannot edit, delete, run or install anything. What it reads is sent to {provider}: the uncommitted change in {} and your written rules, with credentials removed first. If it checks a dependency file, package names may be looked up on crates.io, npm or PyPI.",
            root.display()
        );
    }
    if provider == "groq" {
        println!("Groq's free tier has a rate limit, so a run can take a few minutes.");
    }

    if autonomous {
        println!();
        println!("AUTONOMOUS: it will make changes without asking. Use --ask to be asked, or --read-only to stop it changing anything.");
    } else if allow_changes && !std::io::stdin().is_terminal() {
        println!();
        println!("There is no keyboard to ask you on, so every change will be refused. Run it in a terminal, or leave out --ask.");
    }
    println!();

    let mut show = |event: &AgentEvent| {
        match event {
            AgentEvent::Decided {
                number,
                tool,
                input,
                reason,
            } => {
                let target = if input.is_empty() {
                    String::new()
                } else {
                    format!(" {input}")
                };
                println!("Step {number}: {tool}{target}");
                if !reason.is_empty() {
                    println!("  why: {reason}");
                }
            }
            AgentEvent::Observed {
                bytes,
                failed,
                reason,
                ..
            } => {
                if *failed {
                    println!(
                        "  result: the tool refused or failed: {reason} ({bytes} bytes sent back)"
                    );
                } else {
                    println!("  result: {bytes} bytes");
                }
            }
            AgentEvent::Invalid { number, problem } => {
                println!("Step {number}: the model's reply could not be used ({problem})");
            }
            AgentEvent::Waiting { seconds } => {
                println!("  waiting {seconds}s for the free tier's limit to reset...");
            }
            AgentEvent::Snapshotted { id } => {
                println!("  snapshot {id} saved before the first change");
            }
            AgentEvent::ProviderChanged { from, to } => {
                println!("  model changed from {from} to {to}. From here your code goes to {to}.");
            }
            AgentEvent::Planning { model } => {
                println!("  {model} is making the plan");
            }
            AgentEvent::TryingAgain => {
                println!("It broke something. One more try, now that it knows what.");
            }
            AgentEvent::Finalising => {
                println!("Out of steps. Asking for the final report.");
            }
            AgentEvent::Thinking { number } => {
                println!("  step {number}: waiting for the model...");
            }
        }
        let _ = std::io::Write::flush(&mut std::io::stdout());
    };

    let mut ask_each_time = !autonomous;
    let mut approve = |mutation: &nytem_core::actions::Mutation| -> bool {
        println!("  The agent wants to: {}", mutation.describe());
        if !ask_each_time {
            println!("  (autonomous: allowed)");
            return true;
        }
        if !std::io::stdin().is_terminal() {
            println!("  refused: there is no keyboard to ask you on.");
            return false;
        }
        loop {
            print!("  Allow this? [y]es / [n]o / [a]ll from now on: ");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            match read_answer().as_deref() {
                Some("y") | Some("yes") => return true,
                Some("a") | Some("all") => {
                    ask_each_time = false;
                    return true;
                }
                Some("n") | Some("no") | Some("") | None => {
                    println!("  refused.");
                    return false;
                }
                _ => println!("  Please type y, n or a."),
            }
        }
    };

    let config = AgentConfig {
        max_steps: steps_limit,
        ..AgentConfig::default()
    };
    let ProvenOutcome { outcome, receipt } = run_proven(
        root,
        goal,
        client.as_ref(),
        &config,
        &mut show,
        if changes { Some(&mut approve) } else { None },
    );
    if let Some(receipt) = &receipt {
        last::save(root, receipt);
    }

    println!();
    println!("What the agent says:");
    println!(
        "{}",
        nytem_core::secrets::strip_controls(outcome.report.trim())
    );
    println!();
    println!(
        "{} step(s), {} model call(s), {} credential(s) removed.",
        outcome.steps.len(),
        outcome.model_calls,
        outcome.credentials_removed
    );
    if changes {
        println!("{} change(s) made.", outcome.changes);
    }
    if let Some(receipt) = &receipt {
        println!();
        print!("{}", receipt.render());
        println!();
    }
    let put_back = receipt.as_ref().is_some_and(|r| r.put_back);
    if receipt.is_some() && !put_back {
        println!("To see it: nytem changes. To put it back: nytem undo. Nothing outside the project can be undone.");
    }
    if !outcome.finished {
        if let Some(note) = &outcome.note {
            println!("The agent did not finish on its own: {note}");
        }
        bail!("the agent stopped before it finished");
    }
    Ok(())
}

fn run_explain(root: &Path) -> Result<()> {
    let client = client_from_settings(|key| std::env::var(key).ok())?;
    let provider = client.provider().to_string();
    let limit_kb = client.max_input_bytes() / 1000;
    println!(
        "This sends the uncommitted change in {} to {provider} to be explained.",
        root.display()
    );
    println!(
        "Credentials are removed first. Whole files are sent in order up to {limit_kb} KB, and the report says which files were not sent."
    );
    run_model_step(
        Box::new(ChangeExplain::new(Arc::from(client))),
        root,
        "explain command",
    )
}

fn run_rules_review(root: &Path) -> Result<()> {
    let client = client_from_settings(|key| std::env::var(key).ok())?;
    let provider = client.provider().to_string();
    let limit_kb = client.max_input_bytes() / 1000;
    println!(
        "This sends the written rules (AGENTS.md, CLAUDE.md and the rule descriptions in rules.toml) and the uncommitted change in {} to {provider} for review.",
        root.display()
    );
    println!(
        "Credentials are removed first, and the total is capped at {limit_kb} KB. With no written rules, nothing is sent."
    );
    run_model_step(
        Box::new(RulesReview::new(Arc::from(client))),
        root,
        "rules-review command",
    )
}

/// Runs one model-backed capability on `root` and prints its report.
fn run_model_step(capability: Box<dyn Capability>, root: &Path, reason: &str) -> Result<()> {
    let id = capability.id().to_string();
    let mut registry = Registry::new();
    registry.register(capability)?;
    let steps = vec![Step {
        capability: id.clone(),
        input: root.display().to_string(),
        reason: reason.to_string(),
    }];
    // A model reply can take minutes, so this step gets more time than the default.
    let limits = Limits {
        step_timeout: Duration::from_secs(600),
        ..Limits::default()
    };
    let reports = run_plan_blocking(Arc::new(registry), steps, limits)?;
    match &reports[0].outcome {
        Ok(text) => {
            println!();
            println!("{}", nytem_core::secrets::strip_controls(text));
            Ok(())
        }
        Err(message) => bail!("{id} failed: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_own_setting, project_may_set};
    use crate::{setting_name, PROVIDER};

    #[test]
    fn a_project_cannot_turn_on_a_model_that_costs_money_or_moves_your_code() {
        for value in ["qwen", "DeepSeek", "NVIDIA", " local ", "ollama"] {
            assert!(!project_may_set("NYTEM_PROVIDER", value), "{value}");
        }
        assert!(project_may_set("NYTEM_PROVIDER", "groq"));
        for name in [
            "QWEN_API_KEY",
            "QWEN_MODEL",
            "QWEN_FAST_MODEL",
            "DEEPSEEK_API_KEY",
            "DEEPSEEK_MODEL",
            "NVIDIA_API_KEY",
            "NVIDIA_FAST_MODEL",
            "NYTEM_LOCAL_PORT",
        ] {
            assert!(!project_may_set(name, "x"), "{name}");
        }
    }

    #[test]
    fn settings_saved_under_the_old_name_still_work() {
        assert_eq!(setting_name("TRIPLE_M_PROVIDER"), PROVIDER);
        assert_eq!(setting_name("GROQ_API_KEY"), "GROQ_API_KEY");
        // The old name is no way around the rule for a project's own file.
        assert!(!project_may_set(&setting_name("TRIPLE_M_PROVIDER"), "qwen"));
    }

    #[test]
    fn a_project_env_file_sets_only_nytem_settings() {
        for yes in ["NYTEM_PROVIDER", "GROQ_API_KEY", "GEMINI_MODEL"] {
            assert!(is_own_setting(yes));
        }
        for no in [
            "HTTPS_PROXY",
            "SSL_CERT_FILE",
            "PATH",
            "DATABASE_URL",
            "LD_PRELOAD",
        ] {
            assert!(!is_own_setting(no));
        }
    }
}
