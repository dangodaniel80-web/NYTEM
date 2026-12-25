//! `nytem prove`: a receipt for work that another tool, or you, did.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use clap::Subcommand;
use nytem_core::checks::find_program;
use nytem_core::proof::{Measured, Receipt, Start, State, Verdict};
use nytem_core::snapshot::DEFAULT_LIMIT_BYTES;

use crate::last;

#[derive(Debug, Subcommand)]
pub enum Step {
    /// Before the work: run the tests and save a copy of the files
    Start {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Forget the work that was started before and begin from the files as they are now.
        #[arg(long)]
        again: bool,
    },

    /// After the work: run the same tests again and write the receipt
    ///
    /// If something broke, it asks whether to put the files back. Exits 1 unless the tests pass and
    /// were not weakened.
    Finish {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Do not ask: if something broke, put the files back.
        #[arg(long)]
        put_back: bool,
    },

    /// Both at once, around one command: nytem prove run -- claude
    ///
    /// Tests, starts the command, waits until you leave it, tests again and writes the receipt.
    /// The command is yours: it runs with your own permissions, not in the sandbox.
    Run {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Do not ask: if something broke, put the files back.
        #[arg(long)]
        put_back: bool,
        /// The command, after --
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
}

pub fn run(step: Step) -> Result<()> {
    let (Step::Start { root, .. } | Step::Finish { root, .. } | Step::Run { root, .. }) = &step;
    if !root.is_dir() {
        bail!("the folder {} does not exist.", root.display());
    }
    let jobs = last::jobs().context("There is no folder of your own to keep receipts in.")?;
    match step {
        Step::Start { root, again } => {
            println!("Testing your project before the work...");
            let start = jobs
                .start(&root, again, DEFAULT_LIMIT_BYTES, None)
                .map_err(|why| anyhow!("{why}\nTo finish it: nytem prove finish. To begin anew from the files as they are now: nytem prove start --again"))?;
            say_start(&start);
            println!("Now let your AI tool work. When it is done: nytem prove finish");
            Ok(())
        }
        Step::Finish { root, put_back } => {
            println!("Testing your project after the work...");
            let (start, receipt) = jobs.finish(&root, None).map_err(|why| anyhow!(why))?;
            report(&root, &start, receipt, put_back)
        }
        Step::Run {
            root,
            put_back,
            command,
        } => around(&root, &command, put_back),
    }
}

fn say_start(start: &Start) {
    match &start.check {
        Some(check) => println!("  {}: {}", check.label(), start.before.word()),
        None => println!("  I can find no tests here, so the work can not be called proven. You can name your own commands in checks.toml."),
    }
}

/// The start is kept in memory here, so nothing the command does can replace it.
fn around(root: &Path, command: &[String], put_back: bool) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let theirs = Arc::new(AtomicBool::new(false));
    let (pressed, busy) = (stop.clone(), theirs.clone());
    // While the command runs, Ctrl+C is for the command.
    ctrlc::set_handler(move || {
        if !busy.load(Ordering::Relaxed) && pressed.swap(true, Ordering::Relaxed) {
            std::process::exit(130);
        }
    })?;
    println!("Testing your project before the work...");
    let start =
        Start::new(root, DEFAULT_LIMIT_BYTES, Some(&stop)).map_err(|why| anyhow!("{why}"))?;
    say_start(&start);
    println!("Starting: {}\n", command.join(" "));
    theirs.store(true, Ordering::Relaxed);
    let ended = std::process::Command::new(find_program(root, &command[0]))
        .args(&command[1..])
        .current_dir(root)
        .status();
    theirs.store(false, Ordering::Relaxed);
    let ended = ended.with_context(|| format!("{} could not be started", command[0]))?;
    println!();
    if !ended.success() {
        println!("The command ended with an error. Its changes are measured all the same.");
    }
    println!("Testing your project after the work...");
    let receipt = start
        .finish(root, Some(&stop))
        .map_err(|why| anyhow!("{why}"))?;
    if let Some(receipt) = &receipt {
        last::save(root, receipt);
    }
    report(root, &start, receipt, put_back)
}

/// Shows the receipt and, when something broke, puts the files back if you want that.
fn report(root: &Path, start: &Start, receipt: Option<Receipt>, put_back: bool) -> Result<()> {
    let Some(mut receipt) = receipt else {
        println!("No file has changed since the start, so there is no receipt.");
        return Ok(());
    };
    println!();
    print!("{}", receipt.render());
    println!();
    let broke = receipt.verdict == Verdict::Broke;
    if broke && (put_back || (std::io::stdin().is_terminal() && wants_it_back())) {
        let said = receipt.summary.len();
        start
            .put_back(root, &mut receipt, DEFAULT_LIMIT_BYTES)
            .map_err(|why| anyhow!(why))?;
        last::save(root, &receipt);
        println!("{}", receipt.summary[said..].trim());
        if receipt.undone {
            println!("To bring the work back: nytem redo");
        }
    } else {
        // The output itself is long and would push the receipt off the screen.
        let failed = |m: &Measured| m.state == State::Failed;
        if receipt.after.as_ref().is_some_and(failed) {
            println!("To see which tests fail: nytem test");
        }
        println!("To see every line: nytem changes. To put the files back: nytem undo.");
    }
    match receipt.verdict {
        Verdict::ProvenFixed | Verdict::StillWorking => Ok(()),
        _ => bail!("The work is not proven."),
    }
}

fn wants_it_back() -> bool {
    use std::io::Write;
    println!("Put every file that changed since the start back? That includes your own edits.");
    print!("  [y] yes   [n] no  ");
    let _ = std::io::stdout().flush();
    let answer = crate::chat::ask_key() == 'y';
    println!();
    answer
}
