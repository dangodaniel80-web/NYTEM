//! The interactive screen: `nytem` with no arguments, or `nytem chat`.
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
use nytem_core::actions::Mutation;
use nytem_core::agent::{
    default_change_steps, AgentConfig, AgentEvent, GOAL_LIMIT_BYTES, MAX_AGENT_STEPS,
    MAX_CHANGE_STEPS,
};
use nytem_core::client_from_settings;
use nytem_core::proof::{
    find_check, measure, run_proven, ProvenOutcome, State, Verdict, PROOF_TIMEOUT,
};
use nytem_core::secrets::strip_controls;

type Rgb = (u8, u8, u8);

/// The colour themes: the name, the colour for text, and the light and deep end of the owl's
/// gradient. The first is the logo colour and the default.
const THEMES: &[(&str, Rgb, Rgb, Rgb)] = &[
    ("lavender", (157, 126, 240), (195, 171, 255), (109, 75, 216)),
    ("coral", (232, 72, 72), (255, 150, 140), (178, 44, 52)),
    ("cyan", (64, 196, 220), (150, 228, 242), (24, 132, 160)),
    ("blue", (84, 132, 236), (156, 188, 255), (48, 84, 190)),
    ("violet", (160, 112, 236), (206, 172, 255), (112, 62, 190)),
    ("green", (80, 200, 130), (152, 232, 184), (36, 140, 84)),
    ("amber", (240, 184, 64), (255, 220, 140), (190, 128, 20)),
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

fn theme() -> (&'static str, Rgb, Rgb, Rgb) {
    THEMES[THEME.load(Ordering::Relaxed) % THEMES.len()]
}

fn accent() -> Color {
    let (_, (r, g, b), ..) = theme();
    rgb(r, g, b)
}

/// A colour on the way from `from` to `to`. `t` is 0 (the first) to 100 (the second).
fn mix(from: Rgb, to: Rgb, t: usize) -> Rgb {
    let m = |a: u8, b: u8| ((a as usize * (100 - t) + b as usize * t) / 100) as u8;
    (m(from.0, to.0), m(from.1, to.1), m(from.2, to.2))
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

/// Lets Ctrl+C stop the agent, instead of killing the program.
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
                // Said once, however often it is pressed.
                if !stop.swap(true, Ordering::Relaxed) {
                    println!("\n  stopping... (use /undo to put its changes back)");
                }
            } else {
                std::process::exit(130);
            }
        });
        ctl
    }
}

const FIX_GOAL: &str = "Go through the project like a careful engineer. Run its tests and checks, find every real problem (failing tests, bugs, broken code, missing packages), fix each one with the smallest change, then run the tests again to prove the fixes work. Report what you found, what you changed, what you proved, and anything you could not verify.";
const CHECK_GOAL: &str = "Go through the project like a careful reviewer, changing nothing. Run its tests and checks, find every real problem (failing tests, bugs, broken code, missing packages), and report each one with where it is and how you would fix it.";

fn rule() {
    println!(
        "  {}",
        "─".repeat(columns().saturating_sub(3).min(58)).dark_grey()
    );
}

/// Hoot, the owl of the logo, one letter per pixel: `B` body, `D` wing, spot or foot, `E` eye,
/// `P` pupil, `L` belly. `tools/make_icon.py` draws the icon from the same picture.
const HOOT: [&str; 16] = [
    ".BB..........BB.",
    ".BBBB......BBBB.",
    ".BBBBBBBBBBBBBB.",
    ".BEEEEBBBBEEEEB.",
    ".BEPPEBBBBEPPEB.",
    ".BEPPEBDDBEPPEB.",
    ".BEEEEBDDBEEEEB.",
    ".BBBBBBBBBBBBBB.",
    "DDBBLLLLLLLLBBDD",
    "DDBBLDLLLLDLBBDD",
    "DDBBLLLLLLLLBBDD",
    "DDBBLLLDDLLLBBDD",
    ".DBBLLLLLLLLBBD.",
    "..BBBBBBBBBBBB..",
    "....DD....DD....",
    "...DDD....DDD...",
];

/// The colour of one pixel of the owl. `None` is empty space.
fn logo_pixel(x: usize, y: usize) -> Option<Rgb> {
    let pixel = HOOT[y].as_bytes()[x];
    // Without colours the owl is a shape, and its eyes are holes.
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return b"BDP".contains(&pixel).then_some((255, 255, 255));
    }
    let (_, base, light, deep) = theme();
    let body = if truecolor() {
        mix(light, deep, (y * 85 + x * 15) / 15)
    } else {
        // With 256 colours a gradient turns into stripes.
        base
    };
    match pixel {
        b'B' => Some(body),
        b'D' => Some(mix(body, (20, 0, 60), 35)),
        b'E' => Some((255, 255, 255)),
        b'P' => Some((33, 20, 63)),
        b'L' => Some(mix(light, (255, 255, 255), 75)),
        _ => None,
    }
}

/// The logo as terminal rows. Each character cell holds two pixels, one above the other.
fn logo_rows() -> Vec<String> {
    let c = |(r, g, b)| rgb(r, g, b);
    (0..HOOT.len() / 2)
        .map(|row| {
            (0..HOOT[0].len())
                .map(
                    |x| match (logo_pixel(x, row * 2), logo_pixel(x, row * 2 + 1)) {
                        (Some(t), Some(b)) if t == b => "█".with(c(t)).to_string(),
                        (Some(t), Some(b)) => "▀".with(c(t)).on(c(b)).to_string(),
                        (Some(t), None) => "▀".with(c(t)).to_string(),
                        (None, Some(b)) => "▄".with(c(b)).to_string(),
                        (None, None) => " ".to_string(),
                    },
                )
                .collect()
        })
        .collect()
}

/// The name, in the colours of the owl.
fn logo_name() -> String {
    let (_, base, light, _) = theme();
    let name = "Nytem";
    if !truecolor() {
        return name.with(accent()).bold().to_string();
    }
    name.chars()
        .enumerate()
        .map(|(i, letter)| {
            let (r, g, b) = mix(light, base, i * 25);
            letter.with(rgb(r, g, b)).bold().to_string()
        })
        .collect()
}

/// How many letters fit on a line. The panel in an editor is often narrow. No limit when the
/// output goes to a file or another program.
pub fn columns() -> usize {
    match size() {
        Ok((width, _)) if io::stdout().is_terminal() => usize::from(width).max(24),
        _ => usize::MAX,
    }
}

/// Splits a line between words so that each part fits in `width`. Code, tables and other lines
/// that start with a space or `|` are left as they are, and so is a word that is too long.
pub fn fold(line: &str, width: usize) -> Vec<String> {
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
pub fn say(text: &str, style: impl Fn(String) -> String) {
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

fn green(text: String) -> String {
    text.green().to_string()
}

pub fn plain(text: String) -> String {
    text
}

fn banner(root: &Path, mode: Mode, steps: usize) {
    let logo = logo_rows();
    let mut side = vec![String::new(); logo.len()];
    side[2] = logo_name();
    side[3] = "proven, or put back".dark_grey().to_string();
    side[4] = format!("v{}", env!("CARGO_PKG_VERSION"))
        .dark_grey()
        .to_string();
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

/// The commands, in groups. Older names still work: see `parse_slash`.
const COMMANDS: &[(&str, &[(&str, &str)])] = &[
    (
        "Give it a job",
        &[
            ("/fix", "find what is broken, fix it and prove it"),
            ("/fix src/", "the same, only in one place"),
            ("/check", "find problems, change nothing"),
            ("/test", "run your project's tests now, without the AI"),
            (
                "/review",
                "review your own changes that are not committed yet",
            ),
            (
                "/scan URL",
                "scan a live website you are allowed to test for loopholes",
            ),
        ],
    ),
    (
        "See and undo",
        &[
            ("/changes", "what the last job changed, line by line"),
            ("/undo", "put those files back"),
            ("/redo", "bring the agent's version back"),
            ("/snapshots", "list the saved copies of the project"),
            ("/restore ID", "go back to one of them"),
        ],
    ),
    (
        "How much it may do",
        &[
            ("/ask", "ask me before each change"),
            ("/auto", "make changes without asking"),
            ("/read", "only look, change nothing"),
            ("/steps N", "the most steps for one job"),
        ],
    ),
    (
        "Other",
        &[
            ("/model", "which AI model is used, and how to switch"),
            ("/new", "start over: forget what we talked about"),
            ("/status", "mode, model and project"),
            (
                "/color NAME",
                "lavender, coral, cyan, blue, violet, green or amber",
            ),
            ("/quit", "leave"),
        ],
    ),
];

fn help() {
    for (title, commands) in COMMANDS {
        println!();
        println!("  {}", title.bold());
        for (name, what) in *commands {
            for (i, part) in fold(what, columns().saturating_sub(17)).iter().enumerate() {
                let name = if i == 0 { name } else { "" };
                println!("  {} {part}", format!("{name:<12}").with(accent()));
            }
        }
    }
    println!();
    println!("  Ctrl+C stops a job.");
    println!();
}

/// The command a mistyped name was probably meant to be.
fn nearest(typed: &str) -> Option<&'static str> {
    let names = COMMANDS.iter().flat_map(|(_, commands)| *commands);
    names
        .map(|(name, _)| {
            name.split(' ')
                .next()
                .unwrap_or(name)
                .trim_start_matches('/')
        })
        .map(|name| (distance(typed, name), name))
        .min()
        .filter(|(far, name)| *far <= 2 && *far < name.len())
        .map(|(_, name)| name)
}

/// How many letters have to be added, removed or changed to turn one word into the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let change = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = change.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// `/test` and `nytem test`: the same check that a receipt uses. Returns whether it passed.
pub fn test(root: &Path, cancel: Option<&AtomicBool>) -> bool {
    let Some(check) = find_check(root) else {
        say("This project has no tests that I can find. You can name your own commands in checks.toml.", plain);
        return false;
    };
    say(&format!("Running: {}", check.label()), grey);
    let result = measure(root, &check, PROOF_TIMEOUT, cancel);
    let text = format!("Result: {}", result.word());
    let passed = result.state == State::Passed;
    say(&text, if passed { green } else { red });
    if matches!(result.state, State::Failed | State::TimedOut) && !result.detail.trim().is_empty() {
        println!();
        say(&strip_controls(&result.detail), plain);
    }
    passed
}

/// Waits for one key: y, n or a. Anything else is ignored. Needs a terminal. Keys pressed before the
/// question are thrown away, so an Enter after the last `y` does not answer this one.
pub fn ask_key() -> char {
    if !io::stdin().is_terminal() || enable_raw_mode().is_err() {
        return 'n';
    }
    while matches!(event::poll(std::time::Duration::ZERO), Ok(true)) {
        match event::read() {
            Ok(Event::Key(key))
                if key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                let _ = disable_raw_mode();
                return 'n';
            }
            Ok(_) => {}
            Err(_) => break,
        }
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
        AgentEvent::Planning { model } => {
            println!("  {}", format!("{model} is making the plan").dim());
        }
        AgentEvent::TryingAgain => {
            println!();
            say(
                "It broke something. One more try, now that it knows what.",
                plain,
            );
        }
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
    client: &dyn nytem_core::ModelClient,
    history: &mut Vec<(String, String)>,
    ctl: &Control,
) {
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
        .map(|(said, replied)| format!("Person: {said}\nNytem: {replied}"))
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
    if let Some(receipt) = &receipt {
        crate::last::save(root, receipt);
    }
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
        for line in strip_controls(outcome.report.trim()).lines() {
            for part in fold(line, columns().saturating_sub(5)) {
                println!("  {} {part}", "▌".with(accent()).bold());
            }
        }
        println!();
        return;
    }

    // A failure before the first tool step has no report to show; print the reason once.
    if outcome.steps.is_empty() && !outcome.finished {
        println!();
        let reason = outcome.note.as_deref().unwrap_or(outcome.report.trim());
        println!("  {} {}", "!".red().bold(), strip_controls(reason).red());
        println!();
        return;
    }

    println!();
    rule();
    println!("  {}", "What the agent says".bold().with(accent()));
    println!();
    say(&strip_controls(outcome.report.trim()), plain);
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
    if receipt.is_some() && !put_back {
        println!(
            "  {} see it with {}, put it back with {}",
            "●".blue(),
            "/changes".bold(),
            "/undo".bold()
        );
    }
    if !outcome.finished {
        if let Some(note) = &outcome.note {
            println!(
                "  {} stopped early: {}",
                "!".yellow().bold(),
                strip_controls(note)
            );
        }
    }
    rule();
    println!();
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

fn with_scope(goal: &str, scope: &str) -> String {
    if scope.is_empty() {
        goal.to_string()
    } else {
        format!("{goal} Only look at: {scope}.")
    }
}

/// Shows why a command did not work. The session goes on.
fn tell(result: Result<()>) {
    if let Err(e) = result {
        say(&e.to_string(), plain);
    }
}

/// Scans a live website for security loopholes and prints what it finds. Defensive only: it sends
/// plain GET requests to pages the site already serves and never attacks or tries to break in.
fn website_scan(url: &str) {
    use nytem_core::scan;
    say(
        "Only scan a website you own, or one you are allowed to test.",
        grey,
    );
    std::env::set_var("NYTEM_SCAN_URL", url);
    let fetch = match scan::HttpFetch::new() {
        Ok(fetch) => fetch,
        Err(e) => return say(&e, red),
    };
    println!("  Scanning {url} (safe GET requests only)...");
    let findings = match scan::scan_site(&fetch, url) {
        Ok(findings) => findings,
        Err(e) => return say(&e, red),
    };
    if findings.is_empty() {
        say(
            "No loopholes found by this scan. It checks headers, cookies, TLS and a few exposed paths only, so it cannot prove the whole site is safe.",
            grey,
        );
        return;
    }
    for finding in &findings {
        println!();
        println!("  [{}] {}", finding.risk.word(), finding.what);
        println!("      where: {}", finding.at);
        println!("      why:   {}", finding.why);
        println!("      fix:   {}", finding.fix);
    }
    println!();
    println!("  {} finding(s).", findings.len());
    say(
        "This scan only looks; fix each one in the site's own code or server settings.",
        grey,
    );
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
    if let Ok(name) = std::env::var("NYTEM_COLOR") {
        if let Some(i) = resolve_theme(&name) {
            THEME.store(i, Ordering::Relaxed);
        }
    }
    let ready = || client_from_settings(|key| std::env::var(key).ok());
    let mut client = match ready() {
        Ok(client) => client,
        // The first time there is no key yet: ask for it here instead of only saying so.
        Err(e) if io::stdin().is_terminal() && !nytem_core::model::local_only() => {
            say(&e.to_string(), plain);
            println!();
            crate::setup::run_setup()?;
            println!();
            ready()?
        }
        Err(e) => return Err(e.into()),
    };
    let provider = client.provider().to_string();
    let mut mode = match std::env::var("NYTEM_MODE")
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Ok("ask") => Mode::Ask,
        Ok("read") => Mode::Read,
        _ => Mode::Auto,
    };
    let mut steps = default_change_steps(client.as_ref());
    let mut history: Vec<(String, String)> = Vec::new();
    let ctl = Control::install();
    banner(&root, mode, steps);
    if provider == "groq" || provider == "gemini" {
        say(
            "Free AI tiers have rate limits, so a goal can sometimes take a few minutes.",
            grey,
        );
        println!();
    }
    if let Some(service) = nytem_core::services::service(&provider) {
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
            "nytem".with(accent()).bold(),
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
                SlashAction::Fix { scope } => {
                    if mode == Mode::Read {
                        say(
                            "You are in look-only mode, so it will report and not fix. /ask or /auto lets it fix.",
                            grey,
                        );
                    }
                    job = Some((with_scope(FIX_GOAL, &scope), false));
                }
                SlashAction::Check { scope } => job = Some((with_scope(CHECK_GOAL, &scope), true)),
                SlashAction::Test => {
                    ctl.stop.store(false, Ordering::Relaxed);
                    ctl.running.store(true, Ordering::Relaxed);
                    test(&root, Some(ctl.stop.as_ref()));
                    ctl.running.store(false, Ordering::Relaxed);
                }
                SlashAction::Review => tell(crate::run_review(&root)),
                SlashAction::Scan { url } => {
                    if url.trim().is_empty() {
                        say(
                            "Give a web address, like /scan https://example.com. Only scan a site you own or are allowed to test.",
                            grey,
                        );
                    } else {
                        website_scan(url.trim());
                    }
                }
                SlashAction::Changes => tell(crate::last::show(&root)),
                SlashAction::Undo { back } => {
                    tell(crate::last::step(&root, back, "/", || {
                        print!(
                            "  Go on? {} yes   {} no  ",
                            "[y]".green().bold(),
                            "[n]".red().bold()
                        );
                        let _ = io::stdout().flush();
                        let yes = ask_key() == 'y';
                        println!();
                        yes
                    }));
                }
                SlashAction::New => {
                    history.clear();
                    println!("  Started over. Your files are as they were.");
                }
                SlashAction::Status => {
                    println!("  mode      {}", mode.label());
                    println!(
                        "  model     {} ({})",
                        client.provider(),
                        client.model_name()
                    );
                    println!("  steps     up to {steps} per goal");
                    println!("  project   {}", root.display());
                    let get = |key: &str| std::env::var(key).ok();
                    if let Some(used) = nytem_core::services::service(client.provider())
                        .and_then(|s| nytem_core::services::usage_today(s, &get))
                    {
                        println!("  tokens    {used}");
                    }
                    let sandbox = if nytem_core::sandbox::active() {
                        "on: commands can write only in this project"
                    } else {
                        "off: commands run with your own permissions"
                    };
                    println!("  sandbox   {sandbox}");
                    match crate::last::load(&root) {
                        Some(r) if !r.undone => println!("  last job  can be put back with /undo"),
                        Some(_) => println!("  last job  was put back (/redo brings it back)"),
                        None => println!("  last job  none yet"),
                    }
                }
                SlashAction::Stop => println!(
                    "  Nothing is running. While the agent works, press Ctrl+C to stop it."
                ),
                SlashAction::Quit => break,
                SlashAction::Help => help(),
                SlashAction::Model(name) => {
                    if name.is_none() {
                        println!("  Now: {} ({})", client.provider(), client.model_name());
                        if nytem_core::services::service(client.provider()).is_none() {
                            say(
                                "Your messages, the files it reads and the results of its commands go to this company, with credentials removed first. If it is busy, a second free model takes over and you are told.",
                                plain,
                            );
                        }
                        println!();
                    }
                    match crate::setup::choose_model(name.as_deref(), "/") {
                        Ok(true) => match client_from_settings(|key| std::env::var(key).ok()) {
                            Ok(new) => {
                                // A number that the person chose stays.
                                if steps == default_change_steps(client.as_ref()) {
                                    steps = default_change_steps(new.as_ref());
                                }
                                client = new;
                            }
                            Err(e) => say(&e.to_string(), red),
                        },
                        Ok(false) => {}
                        Err(e) => say(&e.to_string(), red),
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
                SlashAction::Unknown(other) => match nearest(&other) {
                    Some(name) => println!("  There is no /{other}. Did you mean /{name}?"),
                    None => println!("  There is no /{other}. Type /help for the list."),
                },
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
        if line.len() > GOAL_LIMIT_BYTES {
            say(crate::TOO_LONG, plain);
            continue;
        }
        run_goal(
            &root,
            &line,
            if read_only { &mut look_mode } else { &mut mode },
            limit,
            client.as_ref(),
            &mut history,
            &ctl,
        );
    }
    println!("  Goodbye.");
    Ok(())
}

fn theme_names() -> String {
    THEMES
        .iter()
        .map(|(n, c, ..)| n.with(rgb(c.0, c.1, c.2)).bold().to_string())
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
    THEMES.iter().position(|(n, ..)| *n == wanted)
}

#[derive(Debug, PartialEq, Eq)]
enum SlashAction {
    Fix { scope: String },
    Check { scope: String },
    Test,
    Review,
    Scan { url: String },
    Changes,
    Undo { back: bool },
    New,
    Status,
    Stop,
    Quit,
    Help,
    Model(Option<String>),
    SetMode(Mode),
    Color(Option<String>),
    Steps(Option<usize>),
    Snapshots,
    Restore { id: Option<String>, apply: bool },
    Unknown(String),
}

fn parse_slash(line: &str) -> Option<SlashAction> {
    // These are what people type first, so they are not sent to the AI.
    match line.trim().to_ascii_lowercase().as_str() {
        "help" | "?" => return Some(SlashAction::Help),
        "quit" | "exit" => return Some(SlashAction::Quit),
        _ => {}
    }
    let command = line.strip_prefix('/')?;
    let mut parts = command.split_whitespace();
    let name = parts.next().unwrap_or("");
    let action = match name.to_ascii_lowercase().as_str() {
        "fix" | "charge" | "go" => SlashAction::Fix {
            scope: parts.collect::<Vec<_>>().join(" "),
        },
        "check" | "look" => SlashAction::Check {
            scope: parts.collect::<Vec<_>>().join(" "),
        },
        "test" | "tests" => SlashAction::Test,
        "review" => SlashAction::Review,
        "scan" => SlashAction::Scan {
            url: parts.collect::<Vec<_>>().join(" "),
        },
        "changes" | "diff" => SlashAction::Changes,
        "undo" | "fallback" | "back" => SlashAction::Undo { back: true },
        "redo" => SlashAction::Undo { back: false },
        "new" | "clear" => SlashAction::New,
        "status" => SlashAction::Status,
        "stop" => SlashAction::Stop,
        "quit" | "exit" | "q" => SlashAction::Quit,
        "help" | "?" | "" => SlashAction::Help,
        "model" | "models" => SlashAction::Model(parts.next().map(str::to_string)),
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
            Some(SlashAction::Fix {
                scope: "src/ crates/".to_string()
            })
        );
        assert_eq!(
            parse_slash("/Look"),
            Some(SlashAction::Check {
                scope: String::new()
            })
        );
        assert_eq!(
            parse_slash("/Color Violet"),
            Some(SlashAction::Color(Some("Violet".to_string())))
        );
        assert_eq!(parse_slash("/Steps 15"), Some(SlashAction::Steps(Some(15))));
        // /scan takes a web address and is its own command, not an alias for /check.
        assert_eq!(
            parse_slash("/scan https://example.com"),
            Some(SlashAction::Scan {
                url: "https://example.com".to_string()
            })
        );
        assert_eq!(
            parse_slash("/check"),
            Some(SlashAction::Check {
                scope: String::new()
            })
        );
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
    fn every_listed_command_exists_and_older_names_still_work() {
        for (name, _) in COMMANDS.iter().flat_map(|(_, commands)| *commands) {
            let action = parse_slash(name).unwrap();
            assert!(!matches!(action, SlashAction::Unknown(_)), "{name}");
        }
        for (old, new) in [
            ("/charge", "/fix"),
            ("/look", "/check"),
            ("/fallback", "/undo"),
            ("/", "/help"),
            ("exit", "/quit"),
        ] {
            assert_eq!(parse_slash(old), parse_slash(new), "{old}");
        }
        assert_eq!(parse_slash("help me fix this"), None);
    }

    #[test]
    fn a_mistyped_command_gets_a_suggestion() {
        assert_eq!(nearest("undoo"), Some("undo"));
        assert_eq!(nearest("chnages"), Some("changes"));
        assert_eq!(nearest("modle"), Some("model"));
        assert_eq!(nearest("banana"), None);
    }

    #[test]
    fn theme_lookup_is_case_insensitive_and_trimmed() {
        assert_eq!(resolve_theme("lavender"), Some(0));
        assert_eq!(resolve_theme("  Violet "), Some(4));
        assert_eq!(resolve_theme("AMBER"), Some(6));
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
    fn the_owl_is_whole() {
        assert!(HOOT.iter().all(|row| row.len() == 16));
        let rows = logo_rows();
        assert_eq!(rows.len(), 8);
        assert!(rows.iter().all(|row| !row.trim().is_empty()));
    }
}
