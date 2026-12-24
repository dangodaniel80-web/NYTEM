//! Basic checks for a project that has no tests, such as a simple website. They need no other
//! program. They can show that something broke, never that a goal was met.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

const MAX_FILES: usize = 5000;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const SKIPPED_DIRS: &[&str] = &["node_modules", "target", "venv", "__pycache__", "vendor"];

/// Everything that looks wrong, one line each: links between pages that lead nowhere, and data
/// files that cannot be read.
pub(crate) fn problems(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect(root, &mut files);
    let mut found = Vec::new();
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let name = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .display()
            .to_string()
            .replace('\\', "/");
        match extension(&file).as_str() {
            "html" | "htm" => found.extend(
                dead_links(root, &file, &text)
                    .into_iter()
                    .map(|link| format!("{name}: the link to {link} leads nowhere")),
            ),
            "json" if serde_json::from_str::<serde_json::Value>(&text).is_err() => {
                found.push(format!("{name}: this is not valid JSON"));
            }
            "toml" if toml::from_str::<toml::Table>(&text).is_err() => {
                found.push(format!("{name}: this is not valid TOML"));
            }
            _ => {}
        }
    }
    found.sort();
    found.dedup();
    found
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if out.len() >= MAX_FILES || name.starts_with('.') || kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if !SKIPPED_DIRS.contains(&name.as_str()) {
                collect(&entry.path(), out);
            }
        // These two are allowed to hold comments, so they are not plain JSON.
        } else if !name.starts_with("tsconfig")
            && !name.starts_with("jsconfig")
            && ["html", "htm", "json", "toml"].contains(&extension(&entry.path()).as_str())
            && entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE_BYTES)
        {
            out.push(entry.path());
        }
    }
}

fn dead_links(root: &Path, page: &Path, text: &str) -> Vec<String> {
    static LINK: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| {
        Regex::new(r#"(?i)\s(?:href|src)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("valid pattern")
    });
    link.captures_iter(text)
        .filter_map(|c| c.get(1).or(c.get(2)))
        .map(|m| m.as_str().split(['#', '?']).next().unwrap_or("").trim())
        // Other websites, mail links and template placeholders are not files.
        .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.contains([':', '{', '<', '$']))
        .filter(|l| {
            let plain = l.replace("%20", " ");
            let target = match plain.strip_prefix('/') {
                Some(rest) => root.join(rest),
                None => page.parent().unwrap_or(root).join(&plain),
            };
            !target.exists()
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_links_and_broken_data_are_found_and_the_rest_is_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let page = r##"<a href="about.html">a</a> <a href='gone.html#x'>b</a>
<img src="my%20cat.png"> <a href="https://example.com/x">c</a> <a href="mailto:a@b.c">d</a>
<a href="{{ url }}">e</a> <a href="#top">f</a> <link rel="icon" href="/icon.png">"##;
        for (name, text) in [
            ("index.html", page),
            ("about.html", ""),
            ("my cat.png", ""),
            ("bad.json", "{"),
            ("good.json", "{}"),
            ("tsconfig.json", "{ // a comment\n}"),
        ] {
            fs::write(d.path().join(name), text).unwrap();
        }
        let found = problems(d.path());
        assert_eq!(
            found,
            [
                "bad.json: this is not valid JSON",
                "index.html: the link to /icon.png leads nowhere",
                "index.html: the link to gone.html leads nowhere",
            ]
        );
    }
}
