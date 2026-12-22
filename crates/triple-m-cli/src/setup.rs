//! First-run setup and the health check: `triple-m setup` and `triple-m doctor`.
//!
//! The key is typed with nothing shown on screen, checked with Groq, and saved in a file in your
//! own user folder (not in a project, so it cannot be committed by accident). It is never printed.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use triple_m_core::model::local_only;
use triple_m_core::services::{service, Service, ServiceClient, SERVICES};

/// Where the saved settings live: `%APPDATA%\triple-m\config.env` on Windows, otherwise
/// `$XDG_CONFIG_HOME/triple-m/config.env` or `~/.config/triple-m/config.env`.
pub fn config_path() -> Option<PathBuf> {
    config_path_from(|k| std::env::var_os(k))
}

fn config_path_from(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(get("APPDATA")?)
    } else if let Some(x) = get("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(x)
    } else {
        PathBuf::from(get("HOME")?).join(".config")
    };
    Some(base.join("triple-m").join("config.env"))
}

/// The file's text with these settings changed, keeping every other line.
fn with_settings(existing: &str, settings: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let name = l.split('=').next().unwrap_or("").trim();
            !settings.iter().any(|(changed, _)| *changed == name)
        })
        .map(str::to_string)
        .collect();
    lines.extend(
        settings
            .iter()
            .map(|(name, value)| format!("{name}={value}")),
    );
    lines.join("\n") + "\n"
}

/// What one key press or paste does to a secret that is being typed.
#[derive(Debug, PartialEq)]
enum Typing {
    More,
    Done,
    Stopped,
}

/// Adds a key press or a paste to the text. Enter counts only once there is some text: people press
/// Enter after a `y`, and that Enter arrives here before the key does.
fn type_secret(text: &mut String, event: Event) -> Typing {
    match event {
        Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
            KeyCode::Enter if text.trim().is_empty() => {}
            KeyCode::Enter => return Typing::Done,
            KeyCode::Esc => return Typing::Stopped,
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                return Typing::Stopped
            }
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Char(c) => text.push(c),
            _ => {}
        },
        Event::Paste(p) => text.push_str(&p),
        _ => {}
    }
    Typing::More
}

/// Reads a line with nothing echoed to the screen. Returns None on Ctrl-C or Escape.
fn read_secret(prompt: &str) -> Option<String> {
    print!("{prompt}");
    let _ = io::stdout().flush();
    if terminal::enable_raw_mode().is_err() {
        // No real keyboard (a pipe): read a plain line instead.
        let mut line = String::new();
        return match io::stdin().read_line(&mut line) {
            Ok(n) if n > 0 => Some(line.trim().to_string()),
            _ => None,
        };
    }
    let mut text = String::new();
    let result = loop {
        match event::read().map(|event| type_secret(&mut text, event)) {
            Ok(Typing::More) => {}
            Ok(Typing::Done) => break Some(text),
            Ok(Typing::Stopped) | Err(_) => break None,
        }
    };
    let _ = terminal::disable_raw_mode();
    println!();
    result.map(|t| t.trim().to_string())
}

/// Whether a key can be written to the settings file as it is. A quote, `$`, `#` or `\\` would be
/// read back as something else.
pub fn is_plain_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_graphic() && !"\"'`$#\\".contains(c))
}

pub fn save_settings(path: &std::path::Path, settings: &[(&str, &str)]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let text = with_settings(&old, settings);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(text.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(path, text)?;
    Ok(())
}

/// Checks a model and its key, then saves the choice in your own settings file. No service means
/// the free Groq model. Returns the settings it saved.
pub fn check_and_save(
    service: Option<&'static Service>,
    key: Option<&str>,
) -> Result<Vec<(&'static str, String)>, String> {
    let mut settings = vec![(
        "TRIPLE_M_PROVIDER",
        service.map_or("auto", |s| s.name).to_string(),
    )];
    if let (Some(name), Some(key)) = (key_setting(service), key) {
        settings.push((name, key.to_string()));
    }
    let get = |name: &str| {
        let new = settings.iter().find(|(n, _)| *n == name);
        new.map(|(_, value)| value.clone())
            .or_else(|| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
    };
    match service {
        Some(service) => ServiceClient::from_settings(service, &get)
            .and_then(|client| client.check())
            .map_err(|e| e.to_string())?,
        None => triple_m_core::model::check_groq_key(key.unwrap_or_default())?,
    }
    let path = config_path().ok_or("Your settings folder was not found.")?;
    let plain: Vec<(&str, &str)> = settings.iter().map(|(n, v)| (*n, v.as_str())).collect();
    save_settings(&path, &plain).map_err(|e| e.to_string())?;
    Ok(settings)
}

pub fn key_setting(service: Option<&'static Service>) -> Option<&'static str> {
    service.map_or(Some("GROQ_API_KEY"), |s| s.key_setting)
}

/// `/model` and `triple-m model`: without a name it lists the choices, with one it switches.
/// Returns whether it switched.
pub fn choose_model(name: Option<&str>, call: &str) -> Result<bool> {
    use crossterm::style::Stylize;
    use std::io::IsTerminal;
    let Some(name) = name else {
        println!("  Models you can use:");
        let services = SERVICES
            .iter()
            .map(|s| (s.name, format!("{}. {}", s.label, s.notice)));
        let groq = ("groq", "Free. The default. Sent to Groq.".to_string());
        for (name, what) in std::iter::once(groq).chain(services) {
            let width = crate::chat::columns().saturating_sub(15);
            for (i, line) in crate::chat::fold(&what, width).iter().enumerate() {
                let name = if i == 0 { name } else { "" };
                println!("    {}  {line}", format!("{name:<8}").bold());
            }
        }
        println!("  To switch, type for example: {call}model local");
        return Ok(false);
    };
    let service = service(name);
    if service.is_none() && !["groq", "auto"].contains(&name.trim().to_ascii_lowercase().as_str()) {
        bail!("There is no model called '{name}'. Type {call}model to see the list.");
    }
    if local_only() && service.is_none_or(|s| s.name != "local") {
        bail!("Offline mode is on, so only a model on this computer can be used.");
    }
    if !io::stdin().is_terminal() {
        bail!("This needs a keyboard. Run it in a terminal.");
    }
    if let Some(service) = service {
        crate::chat::say(
            &format!("{}: {}", service.label, service.notice),
            crate::chat::plain,
        );
        print!("  Use it? [y] yes   [n] no  ");
        let _ = io::stdout().flush();
        let yes = crate::chat::ask_key() == 'y';
        println!();
        if !yes {
            println!("  Nothing changed.");
            return Ok(false);
        }
    }
    let page = service.map_or("https://console.groq.com/keys", |s| s.page);
    let known = key_setting(service).and_then(|name| std::env::var(name).ok());
    let mut key = known
        .filter(|k| !k.trim().is_empty())
        .map(|k| k.trim().to_string());
    // A saved key is tried first. When it is refused, a new one is asked for, once.
    let mut asked = false;
    let settings = loop {
        if key.is_none() && key_setting(service).is_some() {
            println!("  Get a key here: {page}");
            asked = true;
            println!("  Paste the key, then press Enter. Nothing is shown. Esc stops.");
            let Some(typed) = read_secret("  Key: ") else {
                bail!("Stopped. Nothing changed.");
            };
            if !is_plain_key(&typed) {
                bail!("That does not look like a key: it has spaces or quotes. Copy only the key and try again. Nothing changed.");
            }
            key = Some(typed);
        }
        println!("  Checking...");
        match check_and_save(service, key.as_deref()) {
            Ok(settings) => break settings,
            Err(e) if asked || key.is_none() => bail!("{e} Nothing changed."),
            Err(e) => {
                println!("  {e}");
                key = None;
            }
        }
    };
    for (name, value) in settings {
        std::env::set_var(name, value);
    }
    println!("  Done. This model is used from now on.");
    Ok(true)
}

/// `triple-m setup`: ask for the free Groq key once, check it, and save it.
pub fn run_setup() -> Result<()> {
    let Some(path) = config_path() else {
        bail!("could not find your user folder to save the key in. Put GROQ_API_KEY in a .env file instead.");
    };
    println!("triple-m setup");
    println!();
    println!("triple-m uses a FREE cloud model from Groq. You need a free Groq key, once:");
    println!("  1. Open https://console.groq.com and sign in (it is free, no card).");
    println!("  2. Create an API key and copy it.");
    println!("  3. Paste it below. Nothing is shown while you type or paste.");
    println!();
    let Some(key) = read_secret("Groq key: ") else {
        bail!("setup stopped. Nothing was saved.");
    };
    if !is_plain_key(&key) {
        bail!("that does not look like a key (it has spaces or quotes). Nothing was saved.");
    }
    print!("Checking the key with Groq... ");
    let _ = io::stdout().flush();
    match check_and_save(None, Some(&key)) {
        Ok(_) => println!("accepted."),
        Err(e) => bail!("{e} Nothing was saved."),
    }
    println!("Saved in {}", path.display());
    println!("The key is only in that file in your own user folder. It is never printed or sent anywhere except Groq.");
    println!();
    println!("All set. Open a project folder and type: triple-m");
    println!("Another model: triple-m model. To check everything: triple-m doctor");
    Ok(())
}

fn tool_version(program: &str) -> Option<String> {
    let out = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|l| l.trim().to_string())
}

/// `triple-m doctor`: says what works and what is missing. Exits with an error if the key is
/// missing or refused.
pub fn run_doctor() -> Result<()> {
    println!(
        "triple-m {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let mut problems = 0;
    match config_path() {
        Some(p) if p.exists() => println!("[ok]   saved settings: {}", p.display()),
        Some(p) => println!(
            "[info] no saved settings yet ({}). `triple-m setup` creates them.",
            p.display()
        ),
        None => println!("[info] no user folder found for saved settings"),
    }
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let provider = get("TRIPLE_M_PROVIDER")
        .unwrap_or_else(|| "auto".to_string())
        .trim()
        .to_ascii_lowercase();
    // The Groq key is only tested when Groq is in use.
    let service = triple_m_core::services::service(&provider);
    if provider != "gemini" && service.is_none() {
        if let Some(key) = get("GROQ_API_KEY") {
            match triple_m_core::model::check_groq_key(key.trim()) {
                Ok(()) => println!("[ok]   Groq key accepted"),
                Err(e) => {
                    problems += 1;
                    println!("[FAIL] {e}");
                }
            }
        }
    }
    match triple_m_core::model::client_from_settings(|k| std::env::var(k).ok()) {
        Ok(c) => {
            println!("[ok]   model: {} ({})", c.provider(), c.model_name());
            if c.provider() == "gemini" {
                println!("[info] the Gemini key is not tested here; send a message to try it");
            }
            if let Some(service) = service {
                println!("[info] {}", service.notice);
                println!("[info] it is not tested here; send a message to try it");
            }
        }
        Err(e) => {
            problems += 1;
            println!("[FAIL] model not ready: {e}");
            println!(
                "       Fix it with `triple-m setup` (Groq) or the Gemini settings in the README."
            );
        }
    }
    println!("[info] {}", triple_m_core::sandbox::status());
    println!();
    println!("Tools your own projects may need (triple-m itself needs none of them):");
    for (name, program) in [
        ("git", "git"),
        ("Rust (cargo)", "cargo"),
        ("Python", if cfg!(windows) { "python" } else { "python3" }),
        ("Node.js", "node"),
    ] {
        match tool_version(program) {
            Some(v) => println!("  [ok]      {name}: {v}"),
            None => println!("  [missing] {name}: only needed if your project uses it"),
        }
    }
    if problems > 0 {
        bail!("{problems} problem(s) found. Fix the lines marked FAIL above.");
    }
    println!();
    println!("Everything needed is ready.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn an_enter_before_the_key_is_not_an_empty_key() {
        use crossterm::event::KeyEvent;
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut text = String::new();
        // The Enter from "y, Enter" comes first, then the key, then the real Enter.
        assert_eq!(type_secret(&mut text, press(KeyCode::Enter)), Typing::More);
        for c in "ab-1".chars() {
            assert_eq!(
                type_secret(&mut text, press(KeyCode::Char(c))),
                Typing::More
            );
        }
        assert_eq!(type_secret(&mut text, press(KeyCode::Enter)), Typing::Done);
        assert_eq!(text, "ab-1");
        assert_eq!(type_secret(&mut text, press(KeyCode::Esc)), Typing::Stopped);
        let ctrl_c = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(type_secret(&mut text, ctrl_c), Typing::Stopped);
    }

    #[test]
    fn the_key_line_is_replaced_and_other_lines_kept() {
        let new = [("GROQ_API_KEY", "new"), ("TRIPLE_M_PROVIDER", "auto")];
        let out = with_settings("A=1\nGROQ_API_KEY = old\nB=2\n", &new);
        assert_eq!(out, "A=1\nB=2\nGROQ_API_KEY=new\nTRIPLE_M_PROVIDER=auto\n");
        assert_eq!(with_settings("", &new[..1]), "GROQ_API_KEY=new\n");
        assert!(is_plain_key("sk-ab_C.9") && !is_plain_key("a\nB=1") && !is_plain_key("a$b"));
    }

    #[test]
    fn the_config_path_is_in_the_user_folder() {
        let get = |k: &str| match k {
            "HOME" => Some(OsString::from("/home/u")),
            "APPDATA" => Some(OsString::from("C:\\Users\\u\\AppData\\Roaming")),
            _ => None,
        };
        let p = config_path_from(get).unwrap();
        assert!(p.ends_with("triple-m/config.env") || p.ends_with("triple-m\\config.env"));
        assert!(config_path_from(|_| None).is_none());
    }
}
