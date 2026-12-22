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
        match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => match k.code {
                KeyCode::Enter => break Some(text),
                KeyCode::Esc => break None,
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) => text.push(c),
                _ => {}
            },
            Ok(Event::Paste(p)) => text.push_str(&p),
            Ok(_) => {}
            Err(_) => break None,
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
        bail!(
            "that does not look like a key (empty, or it has spaces or quotes). Nothing was saved."
        );
    }
    print!("Checking the key with Groq... ");
    let _ = io::stdout().flush();
    match triple_m_core::model::check_groq_key(&key) {
        Ok(()) => println!("accepted."),
        Err(e) => bail!("{e} Nothing was saved."),
    }
    save_settings(&path, &[("GROQ_API_KEY", &key)])?;
    println!("Saved in {}", path.display());
    println!("The key is only in that file in your own user folder. It is never printed or sent anywhere except Groq.");
    println!();
    println!("All set. Open a project folder and type: triple-m");
    println!("To check everything any time, type: triple-m doctor");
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
