//! The interactive screen: `triple-m` with no arguments, or `triple-m chat`.
//!
//! You type a goal in plain words. The autonomous agent works on it step by step, and you watch
//! each step as it happens. Colour and single-key approvals need a terminal; without one, changes
//! are refused.

use std::cell::Cell;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::{bail, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::style::{Color, Stylize};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, size};
use triple_m_core::actions::Mutation;
use triple_m_core::agent::{AgentConfig, AgentEvent, MAX_AGENT_STEPS, MAX_CHANGE_STEPS};
use triple_m_core::client_from_settings;
use triple_m_core::proof::{run_proven, ProvenOutcome, Verdict};

/// The colour themes, as red/green/blue. The first (coral) is the logo colour and the default.
const THEMES: &[(&str, (u8, u8, u8))] = &[
    ("coral", (232, 72, 72)),
    ("cyan", (64, 196, 220)),
    ("blue", (84, 132, 236)),
    ("violet", (160, 112, 236)),
    ("green", (80, 200, 130)),
    ("amber", (240, 184, 64)),
];
static THEME: AtomicUsize = AtomicUsize::new(0);

fn truecolor() -> bool {
    let has = |k: &str, v: &[&str]| {
        std::env::var(k).is_ok_and(|x| v.iter().any(|v| x.to_lowercase().contains(v)))
    };
    has("COLORTERM", &["truecolor", "24bit"])
        || std::env::var_os("WT_SESSION").is_some()
        || has("TERM_PROGRAM", &["vscode", "iterm", "wezterm", "hyper"])
}

/// A colour from red/green/blue: exact on terminals that support it, else the nearest of 256.
fn rgb(r: u8, g: u8, b: u8) -> Color {
    if truecolor() {
        Color::Rgb { r, g, b }
    } else {
        let q = |v: u8| (v as u16 * 5 + 127) / 255;
        Color::AnsiValue((16 + 36 * q(r) + 6 * q(g) + q(b)) as u8)
    }
}

fn theme_rgb() -> (u8, u8, u8) {
    THEMES[THEME.load(Ordering::Relaxed) % THEMES.len()].1
}

fn accent() -> Color {
    let (r, g, b) = theme_rgb();
    rgb(r, g, b)
}

/// Mixes a colour towards white. `t` is 0 (unchanged) to 100 (white).
fn tint((r, g, b): (u8, u8, u8), t: u16) -> (u8, u8, u8) {
    let m = |v: u8| (v as u16 + (255 - v as u16) * t / 100) as u8;
    (m(r), m(g), m(b))
}

/// How much the agent may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Looks only.
    Read,
    /// May change things, and asks before each change.
    Ask,
    /// May change things without asking.
    Auto,
}

impl Mode {
    fn label(self) -> String {
        match self {
            Mode::Read => "read-only".green().bold().to_string(),
            Mode::Ask => "asks before changes".yellow().bold().to_string(),
            Mode::Auto => "AUTONOMOUS".red().bold().to_string(),
        }
    }
}

/// Lets Ctrl+C stop the agent after its current step, instead of killing the program.
struct Control {
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
}

impl Control {
    fn install() -> Self {
        let ctl = Control {
            stop: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
        };
        let (stop, running) = (ctl.stop.clone(), ctl.running.clone());
        let _ = ctrlc::set_handler(move || {
            if running.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
                println!(
                    "\n  stopping after the current step... (use /fallback to undo its changes)"
                );
            } else {
                std::process::exit(130);
            }
        });
        ctl
    }
}

const CHARGE_GOAL: &str = "Go through the project like a careful engineer. Run its tests and checks, find every real problem (failing tests, bugs, broken code, missing packages), fix each one with the smallest change, then run the tests again to prove the fixes work. Report what you found, what you changed, what you proved, and anything you could not verify.";
const LOOK_GOAL: &str = "Go through the project like a careful reviewer, changing nothing. Run its tests and checks, find every real problem (failing tests, bugs, broken code, missing packages), and report each one with where it is and how you would fix it.";

fn rule() {
    println!(
        "  {}",
        "─".repeat(columns().saturating_sub(3).min(58)).dark_grey()
    );
}

/// The heavy "M" of the logo, one character per pixel.
const M_PIXELS: [&str; 8] = [
    "XXX...XXX",
    "XXXX.XXXX",
    "XXXXXXXXX",
    "XX.XXX.XX",
    "XX..X..XX",
    "XX.....XX",
    "XX.....XX",
    "XX.....XX",
];

/// The colour of one logo pixel: the bold M in front, two fainter copies behind it, each a
/// step up and to the left. `None` is empty space.
fn logo_pixel(x: usize, y: usize) -> Option<(u8, u8, u8)> {
    let on = |dx: usize, dy: usize| {
        x >= dx
            && y >= dy
            && M_PIXELS
                .get(y - dy)
                .and_then(|r| r.as_bytes().get(x - dx))
                .is_some_and(|c| *c == b'X')
    };
    let base = theme_rgb();
    // With no colour the fainter copies would only blur the shape, so draw the front M alone.
    let plain = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    if on(2, 2) {
        Some(base)
    } else if plain {
        None
    } else if on(1, 1) {
        Some(tint(base, 45))
    } else if on(0, 0) {
        Some(tint(base, 78))
    } else {
        None
    }
}

/// The logo as terminal rows. Each character cell holds two pixels, one above the other.
fn logo_rows() -> Vec<String> {
    let (w, h) = (11, 10);
    (0..h / 2)
        .map(|row| {
            (0..w)
                .map(|x| {
                    let top = logo_pixel(x, row * 2);
                    let bottom = logo_pixel(x, row * 2 + 1);
                    let c = |(r, g, b)| rgb(r, g, b);
                    match (top, bottom) {
                        (Some(t), Some(b)) => "▀".with(c(t)).on(c(b)).to_string(),
                        (Some(t), None) => "▀".with(c(t)).to_string(),
                        (None, Some(b)) => "▄".with(c(b)).to_string(),
                        (None, None) => " ".to_string(),
                    }
                })
                .collect()
        })
        .collect()
}

/// How many letters fit on a line. The panel in an editor is often narrow. No limit when the
/// output goes to a file or another program.
fn columns() -> usize {
    match size() {
        Ok((width, _)) if io::stdout().is_terminal() => usize::from(width).max(24),
        _ => usize::MAX,
    }
}

/// Splits a line between words so that each part fits in `width`. Code, tables and other lines
/// that start with a space or `|` are left as they are, and so is a word that is too long.
fn fold(line: &str, width: usize) -> Vec<String> {
    if line.chars().count() <= width || line.starts_with([' ', '\t', '|']) {
        return vec![line.to_string()];
    }
    let mut parts = vec![String::new()];
    for word in line.split_whitespace() {
        let last = parts.last_mut().expect("there is always one part");
        if last.is_empty() {
            last.push_str(word);
        } else if last.chars().count() + 1 + word.chars().count() <= width {
            last.push(' ');
            last.push_str(word);
        } else {
            parts.push(word.to_string());
        }
    }
    parts
}

/// Prints text two spaces in, broken between words.
fn say(text: &str, style: impl Fn(String) -> String) {
    for line in text.lines() {
        for part in fold(line, columns().saturating_sub(3)) {
            println!("  {}", style(part));
        }
    }
}

fn grey(text: String) -> String {
    text.dark_grey().to_string()
}

fn red(text: String) -> String {
    text.red().to_string()
}

fn plain(text: String) -> String {
    text
}

fn banner(root: &Path, mode: Mode, steps: usize) {
    let logo = logo_rows();
    let side = [
        String::new(),
        "triple-m".with(accent()).bold().to_string(),
        "your autonomous AI agent".dark_grey().to_string(),
        format!("v{}", env!("CARGO_PKG_VERSION"))
            .dark_grey()
            .to_string(),
        String::new(),
    ];
    println!();
    for (art, text) in logo.iter().zip(side.iter()) {
        println!("  {art}   {text}");
    }
    println!();
    let line = |label: &str, value: String| {
        for (i, part) in fold(&value, columns().saturating_sub(15))
            .iter()
            .enumerate()
        {
            let (mark, label) = if i == 0 { ("›", label) } else { (" ", "") };
            println!(
                "  {} {}  {part}",
                mark.with(accent()),
                format!("{label:<8}").dark_grey()
            );
        }
    };
    let full = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let full: PathBuf = full.components().collect();
    line("project", full.display().to_string());
    line("mode", mode.label());
    line("steps", format!("up to {steps} per goal"));
    line(
        "privacy",
        "credentials are removed before anything goes to the model (/model)".to_string(),
    );
    println!();
    say(
        "Say hi, ask a question, or give it a job like: fix the failing test",
        plain,
    );
    println!("  Type {} for commands.", "/help".bold());
    println!();
}

const COMMANDS: &[(&str, &str)] = &[
    ("/read", "only look, change nothing"),
    ("/ask", "look and change, asking you before each change"),
    ("/auto", "look and change without asking"),
    ("/steps N", "the most steps per goal"),
    ("/snapshots", "list the saved snapshots"),
    ("/restore ID", "show what a snapshot would put back"),
    ("/restore ID yes", "put it back"),
    ("/charge", "go through the whole project: find, fix, prove"),
    ("/look", "the same, but only look and report"),
    ("/fallback", "undo what the agent changed (asks first)"),
    ("/status", "mode, model and what can be undone"),
    ("/stop", "Ctrl+C stops the agent after its current step"),
    ("/color NAME", "coral, cyan, blue, violet, green or amber"),
    (
        "/model",
        "which AI model is answering, and where your code goes",
    ),
    ("/help", "show these lines again"),
    ("/quit", "leave"),
];

fn help() {
    println!();
    println!("  {}", "Commands".bold());
    for (name, what) in COMMANDS {
        for (i, part) in fold(what, columns().saturating_sub(20)).iter().enumerate() {
            let name = if i == 0 { name } else { "" };
            println!("  {} {part}", format!("{name:<15}").bold());
        }
    }
    println!();
}

/// Waits for one key: y, n or a. Anything else is ignored. Needs a terminal.
fn ask_key() -> char {
    if !io::stdin().is_terminal() || enable_raw_mode().is_err() {
        return 'n';
    }
    let answer = loop {
        match event::read() {
            Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => match key.code {
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break 'n',
                KeyCode::Char(c) => {
                    let c = c.to_ascii_lowercase();
                    if "yna".contains(c) {
                        break c;
                    }
                }
                KeyCode::Enter | KeyCode::Esc => break 'n',
                _ => {}
            },
            Ok(_) => {}
            Err(_) => break 'n',
        }
    };
    let _ = disable_raw_mode();
    answer
}

/// A one-line timer that counts the seconds while the model is thinking. It is only drawn on a
/// real terminal; elsewhere a single line is printed.
struct Ticker {
    done: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<()>,
}

static TICKER: std::sync::Mutex<Option<Ticker>> = std::sync::Mutex::new(None);

fn stop_ticker() {
    let taken = TICKER.lock().ok().and_then(|mut t| t.take());
    if let Some(t) = taken {
        t.done.store(true, Ordering::Relaxed);
        let _ = t.handle.join();
        // Wipe the timer line so the next line starts clean.
        print!("\r\x1b[2K");
        let _ = io::stdout().flush();
    }
}

fn start_ticker() {
    stop_ticker();
    if !io::stdout().is_terminal() {
        println!("  {}", "◌ thinking...".dark_grey());
        return;
    }
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let handle = std::thread::spawn(move || {
        let started = std::time::Instant::now();
        while !flag.load(Ordering::Relaxed) {
            let secs = started.elapsed().as_secs();
            let slow = if secs >= 30 {
                "  (this can take a while; Ctrl+C stops it)"
            } else {
                ""
            };
            // Cut to one line: a second one could not be wiped again.
            let text: String = format!("◌ thinking... {secs}s{slow}")
                .chars()
                .take(columns().saturating_sub(3))
                .collect();
            print!("\r\x1b[2K  {}", text.dark_grey());
            let _ = io::stdout().flush();
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
    if let Ok(mut t) = TICKER.lock() {
        *t = Some(Ticker { done, handle });
    }
}

fn show_event(event: &AgentEvent) {
    if matches!(event, AgentEvent::Thinking { .. }) {
        start_ticker();
        return;
    }
    stop_ticker();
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
            println!(
                "  {} {}{}",
                format!("◆ step {number}").with(accent()).bold(),
                tool.clone().bold(),
                target
            );
            if !reason.is_empty() {
                for part in fold(reason, columns().saturating_sub(5)) {
                    println!("  {} {}", "│".dark_grey(), part.dark_grey().italic());
                }
            }
        }
        AgentEvent::Observed {
            bytes,
            failed,
            reason,
            ..
        } => {
            if *failed {
                let why = if reason.is_empty() {
                    "refused or failed"
                } else {
                    reason.as_str()
                };
                println!("  {} {} {}", "└".dark_grey(), "✗".red().bold(), why.red());
            } else {
                println!(
                    "  {} {} {}",
                    "└".dark_grey(),
                    "✓".green().bold(),
                    format!("{bytes} bytes").dark_grey()
                );
            }
        }
        AgentEvent::Invalid { number, problem } => {
            println!(
                "  {} step {number}: reply could not be used ({problem})",
                "!".yellow().bold()
            );
        }
        AgentEvent::Waiting { seconds } => {
            println!(
                "    {}",
                format!("waiting {seconds}s for the model's limit to reset...").dark_grey()
            );
        }
        AgentEvent::ProviderChanged { from, to } => {
            println!(
                "    {} model changed from {from} to {to}. From here your code goes to {to}.",
                "↑".yellow().bold()
            );
        }
        AgentEvent::Snapshotted { id } => {
            println!(
                "    {} snapshot {} saved before the first change",
                "●".blue().bold(),
                id.clone().bold()
            );
        }
        AgentEvent::Thinking { .. } => {}
        AgentEvent::Finalising => {
            println!(
                "  {}",
                "out of steps, asking for the final report".dark_grey()
            );
        }
    }
    let _ = io::stdout().flush();
}

fn run_goal(
    root: &Path,
    goal: &str,
    mode: &mut Mode,
    steps: usize,
    client: &dyn triple_m_core::ModelClient,
    history: &mut Vec<(String, String)>,
    ctl: &Control,
) -> Option<String> {
    println!();
    let went_auto = Cell::new(false);
    let current = *mode;
    let mut approve = |mutation: &Mutation| -> bool {
        println!();
        println!(
            "  {} {}",
            "⚠ wants to".yellow().bold(),
            mutation.describe().yellow()
        );
        if current == Mode::Auto || went_auto.get() {
            println!("    {}", "autonomous: allowed".dark_grey());
            return true;
        }
        if !io::stdin().is_terminal() {
            println!("    {}", "refused: no keyboard to ask on".red());
            return false;
        }
        print!(
            "    Allow? {} yes   {} no   {} yes to all from now on  ",
            "[y]".green().bold(),
            "[n]".red().bold(),
            "[a]".yellow().bold()
        );
        let _ = io::stdout().flush();
        let key = ask_key();
        match key {
            'y' => {
                println!("{}", "yes".green());
                true
            }
            'a' => {
                println!("{}", "yes, to all".yellow());
                went_auto.set(true);
                true
            }
            _ => {
                println!("{}", "no".red());
                false
            }
        }
    };
    let conversation = history
        .iter()
        .map(|(said, replied)| format!("Person: {said}\nTriple M: {replied}"))
        .collect::<Vec<_>>()
        .join("\n");
    let config = AgentConfig {
        max_steps: steps,
        friendly: true,
        conversation,
        cancel: Some(ctl.stop.clone()),
        ..AgentConfig::default()
    };
    ctl.stop.store(false, Ordering::Relaxed);
    ctl.running.store(true, Ordering::Relaxed);
    let ProvenOutcome { outcome, receipt } = run_proven(
        root,
        goal,
        client,
        &config,
        &mut show_event,
        if current == Mode::Read {
            None
        } else {
            Some(&mut approve)
        },
    );
    stop_ticker();
    ctl.running.store(false, Ordering::Relaxed);
    if went_auto.get() {
        *mode = Mode::Auto;
    }
    if outcome.finished || !outcome.steps.is_empty() {
        // The measured verdict goes first: the agent's own words are not evidence.
        let said = match &receipt {
            Some(r) => format!("[{}] {}", r.summary, outcome.report),
            None => outcome.report.clone(),
        };
        remember(history, goal, &said);
    }

    // A plain answer, with no tool used, is shown as a chat message.
    if outcome.steps.is_empty() && outcome.finished {
        println!();
        for line in triple_m_core::secrets::strip_controls(outcome.report.trim()).lines() {
            for part in fold(line, columns().saturating_sub(5)) {
                println!("  {} {part}", "▌".with(accent()).bold());
            }
        }
        println!();
        return outcome.snapshot;
    }

    // A failure before the first tool step has no report to show; print the reason once.
    if outcome.steps.is_empty() && !outcome.finished {
        println!();
        let reason = outcome.note.as_deref().unwrap_or(outcome.report.trim());
        println!(
            "  {} {}",
            "!".red().bold(),
            triple_m_core::secrets::strip_controls(reason).red()
        );
        println!();
        return outcome.snapshot;
    }

    println!();
    rule();
    println!("  {}", "What the agent says".bold().with(accent()));
    println!();
    say(
        &triple_m_core::secrets::strip_controls(outcome.report.trim()),
        plain,
    );
    println!();
    println!(
        "  {}",
        format!(
            "{} steps · {} model calls · {} changes · {} credentials removed",
            outcome.steps.len(),
            outcome.model_calls,
            outcome.changes,
            outcome.credentials_removed
        )
        .dark_grey()
    );
    if let Some(receipt) = &receipt {
        println!();
        for line in receipt.render().lines() {
            if line.trim_start().starts_with("verdict") {
                let shown = line.to_string().bold();
                println!(
                    "  {}",
                    match receipt.verdict {
                        Verdict::ProvenFixed | Verdict::StillWorking => shown.green(),
                        Verdict::Broke => shown.red(),
                        Verdict::StillFailing | Verdict::NotProven => shown.yellow(),
                    }
                );
            } else {
                println!("  {line}");
            }
        }
        println!();
    }
    let put_back = receipt.as_ref().is_some_and(|r| r.put_back);
    if let Some(id) = outcome.snapshot.as_ref().filter(|_| !put_back) {
        println!(
            "  {} go back with {}",
            "●".blue(),
            format!("/restore {id} yes").bold()
        );
    }
    if !outcome.finished {
        if let Some(note) = &outcome.note {
            println!(
                "  {} stopped early: {}",
                "!".yellow().bold(),
                triple_m_core::secrets::strip_controls(note)
            );
        }
    }
    rule();
    println!();
    outcome.snapshot
}

/// Keeps the last few exchanges, each cut short, so the next message has context.
fn remember(history: &mut Vec<(String, String)>, said: &str, replied: &str) {
    let short = |text: &str, limit: usize| -> String {
        let mut end = limit.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].replace('\n', " ")
    };
    history.push((short(said, 200), short(replied, 300)));
    if history.len() > 3 {
        history.remove(0);
    }
}

fn read_line(prompt: &str) -> Option<String> {
    print!("{prompt}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_string()),
    }
}

/// Runs the interactive session until you quit.
pub fn run(root: PathBuf) -> Result<()> {
    if !root.is_dir() {
        bail!(
            "the folder {} does not exist. Give --root the real path of your project.",
            root.display()
        );
    }
    // Makes colours work in older Windows consoles.
    let _ = crossterm::execute!(io::stdout(), crossterm::style::ResetColor);
    if let Ok(name) = std::env::var("TRIPLE_M_COLOR") {
        if let Some(i) = resolve_theme(&name) {
            THEME.store(i, Ordering::Relaxed);
        }
    }
    let client = client_from_settings(|key| std::env::var(key).ok())?;
    let provider = client.provider().to_string();
    let mut mode = match std::env::var("TRIPLE_M_MODE")
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Ok("ask") => Mode::Ask,
        Ok("read") => Mode::Read,
        _ => Mode::Auto,
    };
    let mut steps = 12usize;
    let mut history: Vec<(String, String)> = Vec::new();
    let ctl = Control::install();
    let mut last_snapshot: Option<String> = None;
    banner(&root, mode, steps);
    if provider == "groq" || provider == "gemini" {
        say(
            "Free AI tiers have rate limits, so a goal can sometimes take a few minutes.",
            grey,
        );
        println!();
    }
    if let Some(service) = triple_m_core::services::service(&provider) {
        say(service.notice, red);
        println!();
    }
    if mode == Mode::Auto {
        say(
            "It will edit, delete, run programs and install without asking. A snapshot is taken before the first change. Type /ask to be asked first, or /read to stop it changing anything.",
            red,
        );
        println!();
    }
    say(
        "What it reads and the output of its commands go to your configured AI model (type /model to see which), credentials removed first. .env files and keys are never read.",
        grey,
    );
    println!();

    loop {
        let prompt = format!(
            "{} {} {} ",
            "triple-m".with(accent()).bold(),
            format!("· {}", short(mode)).dark_grey(),
            "›".with(accent()).bold()
        );
        let Some(line) = read_line(&prompt) else {
            println!();
            break;
        };
        if line.is_empty() {
            continue;
        }
        // A command such as /charge turns into a goal for the agent, and may force read-only.
        let mut job: Option<(String, bool)> = None;
        if let Some(action) = parse_slash(&line) {
            match action {
                SlashAction::Charge { scope } => {
                    if mode == Mode::Read {
                        println!(
                            "  {}",
                            "read-only: it will report, not fix. /ask or /auto lets it fix."
                                .dark_grey()
                        );
                    }
                    let goal = if scope.is_empty() {
                        CHARGE_GOAL.to_string()
                    } else {
                        format!("{CHARGE_GOAL} Only look at: {scope}.")
                    };
                    job = Some((goal, false));
                }
                SlashAction::Look { scope } => {
                    let goal = if scope.is_empty() {
                        LOOK_GOAL.to_string()
                    } else {
                        format!("{LOOK_GOAL} Only look at: {scope}.")
                    };
                    job = Some((goal, true));
                }
                SlashAction::Fallback => match last_snapshot.clone() {
                    None => println!(
                        "  Nothing to undo from this session yet. /snapshots lists older ones."
                    ),
                    Some(id) => {
                        if let Err(e) = crate::restore(&root, &id, false) {
                            println!("  {e}");
                        } else {
                            print!(
                                "  Put these files back? {} yes   {} no  ",
                                "[y]".green().bold(),
                                "[n]".red().bold()
                            );
                            let _ = io::stdout().flush();
                            if ask_key() == 'y' {
                                println!("{}", "yes".green());
                                match crate::restore(&root, &id, true) {
                                    Ok(()) => last_snapshot = None,
                                    Err(e) => println!("  {e}"),
                                }
                            } else {
                                println!("{}", "no, nothing changed".dark_grey());
                            }
                        }
                    }
                },
                SlashAction::Status => {
                    println!("  mode      {}", mode.label());
                    println!("  model     {} ({})", client.provider(), client.model_name());
                    println!("  steps     up to {steps} per goal");
                    println!("  project   {}", root.display());
                    match &last_snapshot {
                        Some(id) => println!("  undo with /fallback (snapshot {id})"),
                        None => println!("  no changes made this session"),
                    }
                }
                SlashAction::Stop => println!(
                    "  Nothing is running. While the agent works, press Ctrl+C to stop it after its current step."
                ),
                SlashAction::Quit => break,
                SlashAction::Help => help(),
                SlashAction::Model => {
                    println!(
                        "  Provider now answering: {} ({})",
                        client.provider(),
                        client.model_name()
                    );
                    match triple_m_core::services::service(client.provider()) {
                        Some(service) => say(service.notice, plain),
                        None => say(
                            "Your messages, the files it reads and the results of its commands are sent to this free cloud provider, with credentials removed first. If it is rate-limited or struggles, a second free model takes over and you are told.",
                            plain,
                        ),
                    }
                }
                SlashAction::SetMode(new_mode) => {
                    mode = new_mode;
                    println!("  mode: {}", mode.label());
                }
                SlashAction::Color(name) => match name {
                    Some(name) => match resolve_theme(&name) {
                        Some(i) => {
                            THEME.store(i, Ordering::Relaxed);
                            let shown = THEMES[i].0;
                            println!("  {}", format!("colour: {shown}").with(accent()).bold());
                        }
                        None => println!("  Choose one of: {}.", theme_names()),
                    },
                    None => println!("  Choose one of: {}. Example: /color violet", theme_names()),
                },
                SlashAction::Steps(parsed) => match parsed {
                    Some(n) if (1..=MAX_CHANGE_STEPS).contains(&n) => {
                        steps = n;
                        println!("  up to {steps} steps per goal");
                    }
                    _ => println!("  Give a number from 1 to {MAX_CHANGE_STEPS}."),
                },
                SlashAction::Snapshots => {
                    if let Err(e) = crate::show_snapshots(&root) {
                        println!("  {e}");
                    }
                }
                SlashAction::Restore { id, apply } => match id {
                    Some(id) => {
                        if let Err(e) = crate::restore(&root, &id, apply) {
                            println!("  {e}");
                        }
                    }
                    None => println!("  Give a snapshot id. See /snapshots."),
                },
                SlashAction::Unknown(other) => {
                    println!("  Unknown command /{other}. Type /help.");
                }
            }
            if job.is_none() {
                continue;
            }
        }
        let (line, read_only) = job.unwrap_or((line, false));
        let limit = if mode == Mode::Read {
            steps.min(MAX_AGENT_STEPS)
        } else {
            steps
        };
        let mut look_mode = Mode::Read;
        let snapshot = run_goal(
            &root,
            &line,
            if read_only { &mut look_mode } else { &mut mode },
            limit,
            client.as_ref(),
            &mut history,
            &ctl,
        );
        if snapshot.is_some() {
            last_snapshot = snapshot;
        }
    }
    println!("  Goodbye.");
    Ok(())
}

fn theme_names() -> String {
    THEMES
        .iter()
        .map(|(n, c)| n.with(rgb(c.0, c.1, c.2)).bold().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn short(mode: Mode) -> &'static str {
    match mode {
        Mode::Read => "read",
        Mode::Ask => "ask",
        Mode::Auto => "auto",
    }
}

fn resolve_theme(name: &str) -> Option<usize> {
    let wanted = name.trim().to_ascii_lowercase();
    THEMES.iter().position(|(n, _)| *n == wanted)
}

#[derive(Debug, PartialEq, Eq)]
enum SlashAction {
    Charge { scope: String },
    Look { scope: String },
    Fallback,
    Status,
    Stop,
    Quit,
    Help,
    Model,
    SetMode(Mode),
    Color(Option<String>),
    Steps(Option<usize>),
    Snapshots,
    Restore { id: Option<String>, apply: bool },
    Unknown(String),
}

fn parse_slash(line: &str) -> Option<SlashAction> {
    let command = line.strip_prefix('/')?;
    let mut parts = command.split_whitespace();
    let name = parts.next().unwrap_or("");
    let action = match name.to_ascii_lowercase().as_str() {
        "charge" | "go" => SlashAction::Charge {
            scope: parts.collect::<Vec<_>>().join(" "),
        },
        "look" | "scan" => SlashAction::Look {
            scope: parts.collect::<Vec<_>>().join(" "),
        },
        "fallback" | "back" | "undo" => SlashAction::Fallback,
        "status" => SlashAction::Status,
        "stop" => SlashAction::Stop,
        "quit" | "exit" | "q" => SlashAction::Quit,
        "help" | "?" => SlashAction::Help,
        "model" => SlashAction::Model,
        "read" => SlashAction::SetMode(Mode::Read),
        "ask" => SlashAction::SetMode(Mode::Ask),
        "auto" => SlashAction::SetMode(Mode::Auto),
        "color" | "colour" | "theme" => SlashAction::Color(parts.next().map(str::to_string)),
        "steps" => SlashAction::Steps(parts.next().and_then(|n| n.parse::<usize>().ok())),
        "snapshots" => SlashAction::Snapshots,
        "restore" => SlashAction::Restore {
            id: parts.next().map(str::to_string),
            apply: parts.next().is_some_and(|w| w.eq_ignore_ascii_case("yes")),
        },
        _ => SlashAction::Unknown(name.to_string()),
    };
    Some(action)
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_lines_break_between_words_and_code_is_left_alone() {
        assert_eq!(super::fold("one two three", 8), ["one two", "three"]);
        assert_eq!(
            super::fold("averyverylongword ok", 8),
            ["averyverylongword", "ok"]
        );
        assert_eq!(super::fold("    let x = 1 + 2;", 8), ["    let x = 1 + 2;"]);
        assert_eq!(super::fold("", 8), [""]);
    }

    use super::*;

    #[test]
    fn slash_commands_are_case_insensitive_and_keep_arguments() {
        assert_eq!(parse_slash("hello"), None);
        assert_eq!(parse_slash("/Help"), Some(SlashAction::Help));
        assert_eq!(parse_slash("/QUIT"), Some(SlashAction::Quit));
        assert_eq!(
            parse_slash("/Charge src/ crates/"),
            Some(SlashAction::Charge {
                scope: "src/ crates/".to_string()
            })
        );
        assert_eq!(
            parse_slash("/Look"),
            Some(SlashAction::Look {
                scope: String::new()
            })
        );
        assert_eq!(
            parse_slash("/Color Violet"),
            Some(SlashAction::Color(Some("Violet".to_string())))
        );
        assert_eq!(parse_slash("/Steps 15"), Some(SlashAction::Steps(Some(15))));
        assert_eq!(
            parse_slash("/Restore snap-1 YES"),
            Some(SlashAction::Restore {
                id: Some("snap-1".to_string()),
                apply: true
            })
        );
        assert_eq!(
            parse_slash("/Restore snap-1"),
            Some(SlashAction::Restore {
                id: Some("snap-1".to_string()),
                apply: false
            })
        );
        assert_eq!(
            parse_slash("/nope"),
            Some(SlashAction::Unknown("nope".to_string()))
        );
    }

    #[test]
    fn theme_lookup_is_case_insensitive_and_trimmed() {
        assert_eq!(resolve_theme("coral"), Some(0));
        assert_eq!(resolve_theme("  Violet "), Some(3));
        assert_eq!(resolve_theme("AMBER"), Some(5));
        assert_eq!(resolve_theme("unknown"), None);
    }

    #[test]
    fn remember_keeps_at_most_three_exchanges_and_respects_utf8() {
        let mut history = Vec::new();
        let long = "é".repeat(250);
        for i in 0..5 {
            remember(
                &mut history,
                &format!("{i}:{long}"),
                &format!("r{i}:{long}"),
            );
        }
        assert_eq!(history.len(), 3);
        assert!(history[0].0.starts_with("2:"));
        assert!(history[2].0.starts_with("4:"));
    }

    #[test]
    fn logo_rows_produce_five_non_empty_rows() {
        let rows = logo_rows();
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|r| !r.is_empty()));
    }
}
