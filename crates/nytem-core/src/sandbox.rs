//! Keeps the commands of the agent and of the project's own check inside the project.
//!
//! A command may write only in the project, in the temporary folder and in the folders where
//! package managers keep downloads. It cannot read the usual places for keys and passwords in
//! your home folder. The system enforces this (Landlock on Linux, Seatbelt on macOS), so it also
//! holds for every program that the command starts. Windows has nothing here yet.
//!
//! It does not limit the network, and a command can still change anything in the project.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::OnceLock;

/// Set this to `off` in your own settings to run commands without the sandbox.
pub const SETTING: &str = "NYTEM_SANDBOX";

/// Added to the output of a command that failed on something the sandbox does not allow.
pub const HINT: &str = "Nytem's sandbox lets a command write only inside the project (and the temporary folder), and keeps it away from keys in the home folder. Do it inside the project, for example with a virtual environment, or finish and say what the person has to run.";

/// Places with keys, passwords or logins, below the home folder. Commands cannot read them.
const HIDDEN: &[&str] = &[
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".kube",
    ".docker",
    ".netrc",
    ".git-credentials",
    ".pypirc",
    ".password-store",
    ".mozilla",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".config/nytem",
    ".config/triple-m",
    ".config/gcloud",
    ".config/gh",
    ".config/google-chrome",
    ".config/chromium",
    ".config/BraveSoftware",
    ".config/microsoft-edge",
    ".local/share/keyrings",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Microsoft Edge",
];

/// Downloads that package managers share between projects, below the home folder. Folders with
/// programs in them, such as `.cargo/bin`, are left out on purpose.
const CACHES: &[&str] = &[
    ".cache",
    ".cargo/registry",
    ".cargo/git",
    ".cargo/.package-cache",
    ".cargo/.package-cache-mutate",
    ".cargo/.global-cache",
    ".npm",
    ".yarn",
    ".pnpm-store",
    ".local/share/pnpm",
    ".bun/install/cache",
    "go/pkg",
    ".gradle",
    ".m2",
    ".nuget",
    "Library/Caches",
    "Library/pnpm",
];

/// Where Python keeps packages. Only a `pip` command may write here.
const PYTHON: &[&str] = &[
    ".local",
    ".pyenv",
    "miniconda3",
    "anaconda3",
    "Library/Python",
];

/// What one command may do. Windows has no sandbox yet, so nothing reads it there.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
#[derive(Debug)]
struct Policy {
    write: Vec<PathBuf>,
    hidden: Vec<PathBuf>,
}

fn is_pip(words: &[String]) -> bool {
    let name = words
        .first()
        .and_then(|w| Path::new(w).file_stem())
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.starts_with("pip") || words.windows(2).any(|w| w[0] == "-m" && w[1] == "pip")
}

fn policy(root: &Path, home: Option<&Path>, words: &[String]) -> Policy {
    let mut write = vec![
        root.to_path_buf(),
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
        PathBuf::from("/dev"),
    ];
    let mut hidden = Vec::new();
    if let Some(home) = home {
        // Made before the first use, or the program could not make them itself.
        if home.join(".cargo").is_dir() {
            for name in ["registry", "git"] {
                let _ = std::fs::create_dir(home.join(".cargo").join(name));
            }
        }
        write.extend(CACHES.iter().map(|c| home.join(c)));
        hidden.extend(HIDDEN.iter().map(|h| home.join(h)));
        if is_pip(words) {
            write.extend(PYTHON.iter().map(|p| home.join(p)));
        }
    }
    if is_pip(words) {
        for name in ["VIRTUAL_ENV", "CONDA_PREFIX"] {
            write.extend(std::env::var_os(name).map(PathBuf::from));
        }
        write.extend(["/usr/local", "/opt/homebrew"].map(PathBuf::from));
    }
    // Links are followed first: the system compares real places.
    let real = |paths: Vec<PathBuf>| -> Vec<PathBuf> {
        let found = paths.iter().filter_map(|p| p.canonicalize().ok());
        found.collect()
    };
    Policy {
        write: real(write),
        hidden: real(hidden),
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

fn switched_off() -> bool {
    std::env::var(SETTING).is_ok_and(|v| v.trim().eq_ignore_ascii_case("off"))
}

/// Whether commands run in the sandbox on this computer.
pub fn active() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    !switched_off() && *AVAILABLE.get_or_init(available)
}

/// One plain sentence about it, for the person.
pub fn status() -> &'static str {
    if active() {
        "Commands run in a sandbox: they can write only in the project and cannot read your keys. They can still use the network."
    } else if switched_off() {
        "The sandbox is switched off, so commands run with your own permissions."
    } else {
        "There is no sandbox on this system, so commands run with your own permissions."
    }
}

/// Starts a command in the sandbox, or as it is where there is none. When there should be one
/// but it cannot be set up, the command does not run.
pub(crate) fn spawn(command: Command, root: &Path, words: &[String]) -> std::io::Result<Child> {
    if !active() {
        let mut command = command;
        return command.spawn();
    }
    spawn_with(command, &policy(root, home().as_deref(), words))
}

/// The folders and files that together are everything below `dir` except the hidden places.
#[cfg(target_os = "linux")]
fn all_but(dir: &Path, hidden: &[PathBuf], found: &mut Vec<PathBuf>) {
    if hidden.iter().any(|h| dir.starts_with(h)) {
        return;
    }
    if !hidden.iter().any(|h| h.starts_with(dir)) {
        found.push(dir.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(real) = path.canonicalize() else {
            continue;
        };
        // A link to a hidden place, or to a folder that holds one, must not open it again. What
        // the link points to is reached by its own name where that is allowed.
        if real == path {
            all_but(&path, hidden, found);
        } else if !hidden
            .iter()
            .any(|h| h.starts_with(&real) || real.starts_with(h))
        {
            found.push(real);
        }
    }
}

#[cfg(target_os = "linux")]
fn restrict(policy: &Policy) -> Result<bool, landlock::RulesetError> {
    use landlock::{
        path_beneath_rules, Access, AccessFs, Ruleset, RulesetAttr, RulesetCreatedAttr,
        RulesetStatus, Scope, ABI,
    };
    // What the kernel does not know is left out, so older ones protect a little less.
    let abi = ABI::V6;
    let mut readable = Vec::new();
    all_but(Path::new("/"), &policy.hidden, &mut readable);
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))?
        .scope(Scope::Signal)?
        .create()?
        .add_rules(path_beneath_rules(&readable, AccessFs::from_read(abi)))?
        .add_rules(path_beneath_rules(&policy.write, AccessFs::from_all(abi)))?
        .restrict_self()?;
    Ok(status.ruleset != RulesetStatus::NotEnforced)
}

#[cfg(target_os = "linux")]
fn available() -> bool {
    // Tried on a thread of its own, because it cannot be taken back.
    let nothing = Policy {
        write: Vec::new(),
        hidden: Vec::new(),
    };
    std::thread::spawn(move || restrict(&nothing).unwrap_or(false))
        .join()
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn spawn_with(mut command: Command, policy: &Policy) -> std::io::Result<Child> {
    // The limits hold for the thread that sets them and for what it starts, so this program
    // itself stays free.
    std::thread::scope(|scope| {
        let started = scope.spawn(|| match restrict(policy) {
            Ok(true) => command.spawn(),
            Ok(false) => Err(std::io::Error::other("the sandbox did not start")),
            Err(e) => Err(std::io::Error::other(format!("the sandbox failed: {e}"))),
        });
        started
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the sandbox failed")))
    })
}

#[cfg(target_os = "macos")]
const SEATBELT: &str = "/usr/bin/sandbox-exec";

#[cfg(target_os = "macos")]
fn available() -> bool {
    Command::new(SEATBELT)
        .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The rules in Seatbelt's own language. A later rule wins over an earlier one.
#[cfg(any(target_os = "macos", test))]
fn profile(policy: &Policy) -> String {
    let list = |paths: &[PathBuf]| -> String {
        paths
            .iter()
            .map(|p| {
                let text = p.to_string_lossy();
                let text = text.replace('\\', "\\\\").replace('"', "\\\"");
                format!(" (subpath \"{text}\")")
            })
            .collect()
    };
    let mut rules = format!(
        "(version 1)(allow default)(deny file-write*)(allow file-write*{})",
        list(&policy.write)
    );
    if !policy.hidden.is_empty() {
        let hidden = list(&policy.hidden);
        rules.push_str(&format!("(deny file-read* file-write*{hidden})"));
    }
    rules.push_str("(deny signal (target others))");
    rules
}

#[cfg(target_os = "macos")]
fn spawn_with(command: Command, policy: &Policy) -> std::io::Result<Child> {
    use std::process::Stdio;
    let program = command.get_program();
    // The wrapper would start and then fail, which looks like a check that did not pass.
    let named = Path::new(program);
    let found = if named.components().count() > 1 {
        let folder = command.get_current_dir().unwrap_or(Path::new("."));
        folder.join(named).is_file()
    } else {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(named).is_file()))
    };
    if !found {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    let mut wrapped = Command::new(SEATBELT);
    wrapped
        .arg("-p")
        .arg(profile(policy))
        .arg(program)
        .args(command.get_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(folder) = command.get_current_dir() {
        wrapped.current_dir(folder);
    }
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => wrapped.env(name, value),
            None => wrapped.env_remove(name),
        };
    }
    wrapped.spawn()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn available() -> bool {
    false
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn spawn_with(mut command: Command, _: &Policy) -> std::io::Result<Child> {
    command.spawn()
}

/// Whether a failed command's output looks as if the sandbox stopped it.
pub(crate) fn looks_blocked(output: &str) -> bool {
    active()
        && [
            "Permission denied",
            "Operation not permitted",
            "EACCES",
            "EPERM",
            "PermissionError",
        ]
        .iter()
        .any(|sign| output.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn only_pip_may_write_where_python_keeps_packages() {
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().canonicalize().unwrap();
        std::fs::create_dir_all(home_path.join(".local/lib")).unwrap();
        std::fs::create_dir_all(home_path.join(".ssh")).unwrap();
        let may = |command: &str| {
            let policy = policy(home.path(), Some(&home_path), &words(command));
            assert_eq!(policy.hidden, [home_path.join(".ssh")]);
            policy.write.contains(&home_path.join(".local"))
        };
        assert!(may("pip3 install x") && may("python3 -m pip install x"));
        assert!(!may("python3 -m pytest") && !may("npm install x"));
    }

    #[test]
    fn a_mac_profile_cannot_be_broken_by_a_folder_name() {
        let policy = Policy {
            write: vec![PathBuf::from("/a\")(allow default)")],
            hidden: vec![PathBuf::from("/home/me/.ssh")],
        };
        let text = profile(&policy);
        assert!(
            text.contains(r#"(subpath "/a\")(allow default)")"#),
            "{text}"
        );
        assert!(text.contains(r#"(deny file-read* file-write* (subpath "/home/me/.ssh"))"#));
    }

    /// The real thing: what a command can and cannot do.
    #[cfg(unix)]
    #[test]
    fn a_command_cannot_leave_the_project_or_read_keys() {
        if !available() {
            // Every Mac has it, so there a missing sandbox is a mistake. Linux depends on the kernel.
            if cfg!(target_os = "macos") {
                panic!("the sandbox did not start");
            }
            eprintln!("no sandbox on this system, so nothing was tested");
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let base = base.path().canonicalize().unwrap();
        let (project, home) = (base.join("project"), base.join("home"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id"), "key").unwrap();
        std::fs::write(home.join("notes"), "fine").unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("link")).unwrap();
        // Not `policy`, because the test's own folder is inside the temporary folder.
        let policy = Policy {
            write: vec![project.clone(), PathBuf::from("/dev")],
            hidden: vec![home.join(".ssh")],
        };
        let run = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", script])
                .current_dir(&project)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let child = spawn_with(command, &policy).unwrap();
            child.wait_with_output().unwrap().status.success()
        };
        assert!(run("echo hi > inside && cat inside ../home/notes"));
        assert!(!run("echo hi > ../outside"));
        assert!(!run("echo hi >> ../home/notes"));
        assert!(!run("rm ../home/notes"));
        assert!(!run("cat ../home/.ssh/id"));
        assert!(!run("cat ../home/link/id"));
        // A program started by the command is held too.
        assert!(!run("sh -c 'sh -c \"echo hi > ../outside\"'"));
        assert!(!base.join("outside").exists());
        assert_eq!(std::fs::read_to_string(home.join("notes")).unwrap(), "fine");
        // This program itself is not held.
        std::fs::write(base.join("outside"), "").unwrap();
        // A program that is not there still says so.
        let missing = Command::new("no-such-program-here");
        let error = spawn_with(missing, &policy).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
}
