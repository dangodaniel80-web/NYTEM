//! First-run setup and the health check: `mynte setup` and `mynte doctor`.
//!
//! The key is typed with nothing shown on screen, checked with Groq, and saved in a file in your
//! own user folder (not in a project, so it cannot be committed by accident). It is never printed.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use mynte_core::model::local_only;
use mynte_core::services::{choices, model_settings, service, Service, ServiceClient, SERVICES};

use crate::pick::{pick, Item};

/// Where the saved settings live: `%APPDATA%\mynte\config.env` on Windows, otherwise
/// `$XDG_CONFIG_HOME/mynte/config.env` or `~/.config/mynte/config.env`.
///
/// Settings saved before the program was renamed stay where they are, in `triple-m`, so a key is
/// never in two places.
pub fn config_path() -> Option<PathBuf> {
    config_path_from(|k| std::env::var_os(k), |p| p.is_file())
}

fn config_path_from(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
    exists: impl Fn(&std::path::Path) -> bool,
) -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(get("APPDATA")?)
    } else if let Some(x) = get("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(x)
    } else {
        PathBuf::from(get("HOME")?).join(".config")
    };
    let (new, old) = (
        base.join("mynte").join("config.env"),
        base.join("triple-m").join("config.env"),
    );
    Some(if !exists(&new) && exists(&old) {
        old
    } else {
        new
    })
}

/// A setting to save. One without a value is taken out of the file.
type Change = (&'static str, Option<String>);

/// The file's text with these settings changed, keeping every other line.
fn with_settings(existing: &str, settings: &[Change]) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let name = crate::setting_name(l.split('=').next().unwrap_or("").trim());
            !settings.iter().any(|(changed, _)| *changed == name)
        })
        .map(str::to_string)
        .collect();
    lines.extend(
        settings
            .iter()
            .filter_map(|(name, value)| Some(format!("{name}={}", value.as_deref()?))),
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

fn save_settings(path: &std::path::Path, settings: &[Change]) -> Result<()> {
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
/// the free Groq model. `model` holds the settings that choose one of its models, if that changes.
/// Returns the settings it saved.
pub fn check_and_save(
    service: Option<&'static Service>,
    key: Option<&str>,
    model: &[Change],
) -> Result<Vec<Change>, String> {
    let provider = service.map_or("auto", |s| s.name).to_string();
    let mut settings = vec![("MYNTE_PROVIDER", Some(provider))];
    if let (Some(name), Some(key)) = (key_setting(service), key) {
        settings.push((name, Some(key.to_string())));
    }
    settings.extend_from_slice(model);
    let get = |name: &str| match settings.iter().find(|(n, _)| *n == name) {
        Some((_, value)) => value.clone(),
        None => std::env::var(name).ok().filter(|v| !v.trim().is_empty()),
    };
    match service {
        Some(service) => ServiceClient::from_settings(service, &get)
            .and_then(|client| client.check())
            .map_err(|e| e.to_string())?,
        None => {
            let model = model.iter().find(|(name, _)| *name == "GROQ_MODEL");
            let model = model.and_then(|(_, value)| value.as_deref());
            mynte_core::model::check_groq(key.unwrap_or_default(), model)?
        }
    }
    let path = config_path().ok_or("Your settings folder was not found.")?;
    save_settings(&path, &settings).map_err(|e| e.to_string())?;
    Ok(settings)
}

pub fn key_setting(service: Option<&'static Service>) -> Option<&'static str> {
    service.map_or(Some("GROQ_API_KEY"), |s| s.key_setting)
}

/// The service in use now, by the name in the list.
fn service_now() -> String {
    let name = std::env::var("MYNTE_PROVIDER").unwrap_or_default();
    match service(&name) {
        Some(service) => service.name.to_string(),
        None if name.trim().eq_ignore_ascii_case("gemini") => "gemini".to_string(),
        None => "groq".to_string(),
    }
}

/// Which of the choices is in use, when the service itself is.
fn choice_now(
    service: Option<&'static Service>,
    get: impl Fn(&str) -> Option<String>,
) -> Option<usize> {
    let set = |name: &str| get(name).filter(|v| !v.trim().is_empty());
    choices(service).iter().position(|choice| {
        model_settings(service, choice.model)
            .iter()
            .all(|(name, value)| set(name) == *value)
    })
}

/// Asks which of the service's models to use. `None` when the person stopped.
fn ask_model(service: Option<&'static Service>, in_use: bool) -> Result<Option<Vec<Change>>> {
    let list = choices(service);
    let now = choice_now(service, |name| std::env::var(name).ok()).filter(|_| in_use);
    let mut items: Vec<Item> = list
        .iter()
        .enumerate()
        .map(|(i, choice)| {
            let mark = if Some(i) == now { "In use. " } else { "" };
            Item::new(choice.name, format!("{mark}{}", choice.note))
        })
        .collect();
    items.push(Item::new("Another model", "Type its name"));
    println!();
    println!("  Which model?");
    let Some(at) = pick(&items, now.unwrap_or(0)) else {
        return Ok(None);
    };
    let Some(choice) = list.get(at) else {
        print!("  The model's exact name: ");
        let _ = io::stdout().flush();
        let mut name = String::new();
        io::stdin().read_line(&mut name)?;
        let name = name.trim();
        if name.is_empty() {
            return Ok(None);
        }
        if !is_plain_key(name) {
            bail!("That does not look like a model's name. Nothing changed.");
        }
        return Ok(Some(model_settings(service, Some(name))));
    };
    Ok(Some(model_settings(service, choice.model)))
}

/// `/model` and `mynte model`: without a name you pick a service from the list. Then you pick one
/// of its models. Returns whether it switched.
pub fn choose_model(name: Option<&str>, call: &str) -> Result<bool> {
    use crossterm::style::Stylize;
    use std::io::IsTerminal;
    let groq = ("groq", "Free. The default. Sent to Groq.".to_string());
    let services = SERVICES
        .iter()
        .map(|s| (s.name, format!("{}. {}", s.label, s.notice)));
    let listed: Vec<(&str, String)> = std::iter::once(groq).chain(services).collect();
    let now = service_now();
    let picked = match name {
        Some(name) => name.to_string(),
        None if io::stdin().is_terminal() && io::stdout().is_terminal() => {
            println!("  Which service?");
            let items: Vec<Item> = listed
                .iter()
                .map(|(name, what)| {
                    let mark = if *name == now { "In use. " } else { "" };
                    Item::new(*name, format!("{mark}{what}"))
                })
                .collect();
            let start = listed.iter().position(|(name, _)| *name == now);
            match pick(&items, start.unwrap_or(0)) {
                Some(at) => listed[at].0.to_string(),
                None => return Ok(false),
            }
        }
        None => {
            println!("  Models you can use:");
            for (name, what) in &listed {
                let width = crate::chat::columns().saturating_sub(15);
                for (i, line) in crate::chat::fold(what, width).iter().enumerate() {
                    let name = if i == 0 { name } else { "" };
                    println!("    {}  {line}", format!("{name:<8}").bold());
                }
            }
            println!("  To switch, type for example: {call}model local");
            return Ok(false);
        }
    };
    let name = picked.as_str();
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
    let in_use = now == service.map_or("groq", |s| s.name);
    if let Some(service) = service.filter(|_| !in_use) {
        crate::chat::say(
            &format!("{}: {}", service.label, service.notice),
            crate::chat::plain,
        );
        println!("  Use it?");
        let answers = [Item::new("Yes", "Use it"), Item::new("No", "Go back")];
        if pick(&answers, 0) != Some(0) {
            println!("  Nothing changed.");
            return Ok(false);
        }
    }
    let Some(model) = ask_model(service, in_use)? else {
        println!("  Nothing changed.");
        return Ok(false);
    };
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
        match check_and_save(service, key.as_deref(), &model) {
            Ok(settings) => break settings,
            Err(e) if asked || key.is_none() => bail!("{e} Nothing changed."),
            Err(e) => {
                println!("  {e}");
                key = None;
            }
        }
    };
    for (name, value) in settings {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
    println!("  Done. This model is used from now on.");
    Ok(true)
}

/// `mynte setup`: ask for the free Groq key once, check it, and save it.
pub fn run_setup() -> Result<()> {
    let Some(path) = config_path() else {
        bail!("could not find your user folder to save the key in. Put GROQ_API_KEY in a .env file instead.");
    };
    println!("mynte setup");
    println!();
    println!("mynte uses a FREE cloud model from Groq. You need a free Groq key, once:");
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
    match check_and_save(None, Some(&key), &[]) {
        Ok(_) => println!("accepted."),
        Err(e) => bail!("{e} Nothing was saved."),
    }
    println!("Saved in {}", path.display());
    println!("The key is only in that file in your own user folder. It is never printed or sent anywhere except Groq.");
    println!();
    println!("All set. Open a project folder and type: mynte");
    println!("Another model: mynte model. To check everything: mynte doctor");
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

/// `mynte doctor`: says what works and what is missing. Exits with an error if the key is
/// missing or refused.
pub fn run_doctor() -> Result<()> {
    println!(
        "mynte {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let mut problems = 0;
    match config_path() {
        Some(p) if p.exists() => println!("[ok]   saved settings: {}", p.display()),
        Some(p) => println!(
            "[info] no saved settings yet ({}). `mynte setup` creates them.",
            p.display()
        ),
        None => println!("[info] no user folder found for saved settings"),
    }
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let provider = get("MYNTE_PROVIDER")
        .unwrap_or_else(|| "auto".to_string())
        .trim()
        .to_ascii_lowercase();
    // The Groq key is only tested when Groq is in use.
    let service = mynte_core::services::service(&provider);
    if provider != "gemini" && service.is_none() {
        if let Some(key) = get("GROQ_API_KEY") {
            match mynte_core::model::check_groq_key(key.trim()) {
                Ok(()) => println!("[ok]   Groq key accepted"),
                Err(e) => {
                    problems += 1;
                    println!("[FAIL] {e}");
                }
            }
        }
    }
    match mynte_core::model::client_from_settings(|k| std::env::var(k).ok()) {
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
                "       Fix it with `mynte setup` (Groq) or the Gemini settings in the README."
            );
        }
    }
    println!("[info] {}", mynte_core::sandbox::status());
    println!();
    println!("Tools your own projects may need (mynte itself needs none of them):");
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
        let new = [
            ("GROQ_API_KEY", Some("new".to_string())),
            ("MYNTE_PROVIDER", Some("auto".to_string())),
            ("GROQ_MODEL", None),
        ];
        let out = with_settings("A=1\nGROQ_API_KEY = old\nGROQ_MODEL=x\nB=2\n", &new);
        assert_eq!(out, "A=1\nB=2\nGROQ_API_KEY=new\nMYNTE_PROVIDER=auto\n");
        assert_eq!(with_settings("", &new[..1]), "GROQ_API_KEY=new\n");
        assert!(is_plain_key("sk-ab_C.9") && !is_plain_key("a\nB=1") && !is_plain_key("a$b"));
    }

    #[test]
    fn the_list_knows_which_model_is_in_use() {
        let nvidia = service("nvidia");
        let now = |settings: &[(&str, &str)]| {
            let settings: Vec<(String, String)> = settings
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect();
            choice_now(nvidia, |name| {
                let found = settings.iter().find(|(n, _)| n == name);
                found.map(|(_, v)| v.clone())
            })
        };
        assert_eq!(now(&[]), Some(0));
        let ultra = "nvidia/nemotron-3-ultra-550b-a55b";
        let alone = [("NVIDIA_MODEL", ultra), ("NVIDIA_FAST_MODEL", "off")];
        assert_eq!(now(&alone), Some(1));
        assert_eq!(now(&[("NVIDIA_MODEL", "someone/else")]), None);
    }

    #[test]
    fn the_config_path_is_in_the_user_folder() {
        let get = |k: &str| match k {
            "HOME" => Some(OsString::from("/home/u")),
            "APPDATA" => Some(OsString::from("C:\\Users\\u\\AppData\\Roaming")),
            _ => None,
        };
        let p = config_path_from(get, |_| false).unwrap();
        assert!(p.ends_with("mynte/config.env") || p.ends_with("mynte\\config.env"));
        assert!(config_path_from(|_| None, |_| false).is_none());
        // Settings from before the new name are found, until there are new ones.
        let old = |p: &std::path::Path| p.to_string_lossy().contains("triple-m");
        let p = config_path_from(get, old).unwrap();
        assert!(old(&p));
        assert_eq!(
            with_settings(
                "TRIPLE_M_PROVIDER=nvidia\nNVIDIA_API_KEY=k\n",
                &[("MYNTE_PROVIDER", Some("groq".into()))]
            ),
            "NVIDIA_API_KEY=k\nMYNTE_PROVIDER=groq\n"
        );
    }
}
