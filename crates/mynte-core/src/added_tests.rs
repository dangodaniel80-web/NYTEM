//! Tells "new tests were added to this file" from "the tests in this file were changed".
//!
//! Strict on purpose: every old piece of the file must still be there, unchanged and in the same
//! order, and what was added may only be new tests, imports and comments. Anything else, such as
//! a setup function or a mark that skips tests, counts as a change. A file is cut into pieces by
//! its brackets, texts and indentation, not by a full parser. A cut in the wrong place makes two
//! pieces differ, so a mistake asks for a look and does not hide a change. The caller also
//! compares how many tests ran, so an old test cannot be switched off without it being seen.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Python,
    Js,
    Go,
    Rust,
    /// Java, Kotlin, Scala and Groovy.
    Java,
    CSharp,
    /// C and C++.
    Cpp,
    Ruby,
    Php,
    Swift,
    Elixir,
    Dart,
}

use Lang::{CSharp, Cpp, Dart, Elixir, Go, Java, Js, Php, Python, Ruby, Rust, Swift};

fn lang(path: &str) -> Option<Lang> {
    let (_, end) = path.rsplit_once('.')?;
    Some(match end.to_ascii_lowercase().as_str() {
        "py" => Python,
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => Js,
        "go" => Go,
        "rs" => Rust,
        "java" | "kt" | "kts" | "scala" | "groovy" => Java,
        "cs" => CSharp,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" => Cpp,
        "rb" => Ruby,
        "php" => Php,
        "swift" => Swift,
        "ex" | "exs" => Elixir,
        "dart" => Dart,
        _ => return None,
    })
}

/// How many tests were added, or `None` when something else changed too, or when the language is
/// not known.
pub fn added_tests(path: &str, before: &str, after: &str) -> Option<usize> {
    let lang = lang(path)?;
    let plain = |text: &str| text.lines().collect::<Vec<_>>().join("\n");
    compare(lang, &plain(before), &plain(after))
}

/// How many tests a file holds, as far as can be seen. One test that runs with many values
/// counts once.
pub fn count(path: &str, text: &str) -> usize {
    lang(path).map_or(0, |lang| count_in(lang, text))
}

fn count_in(lang: Lang, text: &str) -> usize {
    text.lines()
        .filter(|line| opens(lang, line.trim_start()) == Some(Kind::Test))
        .count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Test,
    Group,
}

/// Whether a line starts a test, or a group of tests.
fn opens(lang: Lang, line: &str) -> Option<Kind> {
    // The first word, and what comes right after it.
    let word = |line: &str, more: &[char]| {
        let end = line.find(|c| !is_name(c) && !more.contains(&c));
        let end = end.unwrap_or(line.len());
        (line[..end].to_string(), line[end..].chars().next())
    };
    let kind = |name: &str, tests: &[&str], groups: &[&str]| {
        if tests.contains(&name) {
            Some(Kind::Test)
        } else {
            groups.contains(&name).then_some(Kind::Group)
        }
    };
    let without = |words: &[&str]| {
        let mut rest = line;
        while let Some(next) = words.iter().find_map(|w| rest.strip_prefix(w)) {
            rest = next.trim_start();
        }
        rest
    };
    match lang {
        Python => {
            let line = without(&["async "]);
            if line.starts_with("def test") {
                Some(Kind::Test)
            } else {
                line.starts_with("class Test").then_some(Kind::Group)
            }
        }
        Js | Dart => {
            let (name, next) = word(without(&["await "]), &['.']);
            if !matches!(next, Some('(' | '`')) {
                return None;
            }
            kind(
                &name,
                &[
                    "test",
                    "it",
                    "specify",
                    "test.each",
                    "it.each",
                    "Deno.test",
                    "testWidgets",
                ],
                &["describe", "suite", "context", "describe.each", "group"],
            )
        }
        Go => {
            let name = line.strip_prefix("func Test")?;
            let ok = !name.starts_with("Main(") && !name.starts_with(char::is_lowercase);
            ok.then_some(Kind::Test)
        }
        Rust => {
            let inside = line.strip_prefix("#[")?;
            let end = inside.find([']', '(']).unwrap_or(inside.len());
            let name = inside[..end].rsplit("::").next().unwrap_or_default();
            kind(name.trim(), &["test", "rstest", "test_case"], &[])
        }
        Java => {
            let (name, _) = word(line.strip_prefix('@')?, &[]);
            kind(
                &name,
                &["Test", "ParameterizedTest", "RepeatedTest", "TestFactory"],
                &["Nested"],
            )
        }
        CSharp => {
            let (name, _) = word(line.strip_prefix('[')?, &[]);
            let tests = [
                "Fact",
                "Theory",
                "Test",
                "TestCase",
                "TestMethod",
                "DataTestMethod",
            ];
            kind(&name, &tests, &[])
        }
        Cpp => {
            let (name, next) = word(line, &[]);
            if next != Some('(') {
                return None;
            }
            kind(
                &name,
                &[
                    "TEST",
                    "TEST_F",
                    "TEST_P",
                    "TYPED_TEST",
                    "TEST_CASE",
                    "TEST_CASE_METHOD",
                    "SCENARIO",
                    "BOOST_AUTO_TEST_CASE",
                ],
                &["TEST_SUITE"],
            )
        }
        Ruby => {
            if line.starts_with("def test_") {
                return Some(Kind::Test);
            }
            if let Some(class) = line.strip_prefix("class ") {
                let (name, _) = word(class, &[]);
                let test = name.starts_with("Test") || name.ends_with("Test");
                return test.then_some(Kind::Group);
            }
            let (name, next) = word(line, &['.']);
            if !matches!(next, Some(' ' | '(')) {
                return None;
            }
            kind(
                &name,
                &["it", "specify", "scenario", "test"],
                &["describe", "context", "feature", "RSpec.describe"],
            )
        }
        Php => {
            if line.starts_with("#[Test]") {
                return Some(Kind::Test);
            }
            if without(&["public ", "final ", "static "]).starts_with("function test") {
                return Some(Kind::Test);
            }
            let (name, next) = word(line, &[]);
            (next == Some('('))
                .then(|| kind(&name, &["it", "test"], &["describe"]))
                .flatten()
        }
        Swift => {
            let line = without(&["@MainActor ", "public ", "internal ", "final "]);
            let test = line.starts_with("func test")
                || line
                    .strip_prefix("@Test")
                    .is_some_and(|rest| !rest.starts_with(is_name));
            test.then_some(Kind::Test)
        }
        Elixir => {
            let (name, next) = word(line, &[]);
            (next == Some(' '))
                .then(|| kind(&name, &["test", "property"], &["describe"]))
                .flatten()
        }
    }
}

fn compare(lang: Lang, before: &str, after: &str) -> Option<usize> {
    let split = |text: &str| -> (Vec<String>, Vec<String>) {
        let pieces = blocks(lang, text).into_iter();
        pieces.partition(|piece| is_import(lang, piece))
    };
    let (old_imports, old) = split(before);
    let (new_imports, new) = split(after);
    only_more_imports(lang, &old_imports, &new_imports, &old)?;
    let mut added = 0;
    let mut left = old.iter().peekable();
    for block in &new {
        if left.peek() == Some(&block) {
            left.next();
        } else if let Some(more) = left.peek().and_then(|was| grown(lang, was, block)) {
            added += more;
            left.next();
        } else if !is_comment(lang, block) {
            let first = block.lines().filter(|l| !l.starts_with([' ', '\t']));
            let mut kinds = first.map(|line| (line, opens(lang, line)));
            let (line, _) = kinds.find(|(_, kind)| kind.is_some())?;
            // These replace a part of the code for the whole file, wherever they stand.
            if lang == Js && (block.contains("vi.mock(") || block.contains("jest.mock(")) {
                return None;
            }
            // Here the last of two tests with one name wins, without a word.
            if matches!(lang, Python | Ruby) {
                let words = line.split(|c: char| !is_name(c));
                let mut words = words.skip_while(|w| !["def", "class"].contains(w));
                let name = words.nth(1).unwrap_or_default();
                if !name.is_empty() && old.iter().any(|was| uses(was, name)) {
                    return None;
                }
            }
            added += count_in(lang, block);
        }
    }
    left.next().is_none().then_some(added)
}

/// The tests that were added inside a piece that was there before, such as a class or a
/// `describe`. Its first and last lines have to be the same. Something put inside an old test
/// changes that test, also when it is a test itself.
fn grown(lang: Lang, old: &str, new: &str) -> Option<usize> {
    let (old_head, old_body, old_tail) = open_up(lang, old)?;
    let (new_head, new_body, new_tail) = open_up(lang, new)?;
    if old_head != new_head || old_tail != new_tail {
        return None;
    }
    let mut kinds = old_head.lines().filter_map(|line| opens(lang, line));
    let holds_tests = match lang {
        // Here a test can run from inside anything, such as a function that sets things up.
        Js => kinds.all(|k| k == Kind::Group) && old_head.lines().any(|l| opens(lang, l).is_some()),
        _ => !kinds.any(|k| k == Kind::Test),
    };
    if !holds_tests {
        return None;
    }
    compare(lang, &old_body, &new_body)
}

fn open_up(lang: Lang, piece: &str) -> Option<(String, String, String)> {
    let lines: Vec<&str> = piece.lines().collect();
    let starts = |line: &&str| {
        let line = line.trim_end();
        match lang {
            Python => line.ends_with(':'),
            Ruby | Elixir => !line.starts_with(['@', '#']),
            _ => line.ends_with(['{', '(']),
        }
    };
    let head = lines.iter().position(starts)? + 1;
    let tail = match lang {
        Python => lines.len(),
        _ => lines.len() - 1,
    };
    if tail < head {
        return None;
    }
    let closes = |line: &str| match lang {
        Python => true,
        Ruby | Elixir => line == "end",
        _ => line.starts_with(['}', ')']),
    };
    let last = lines.get(tail).copied().unwrap_or_default();
    if !closes(last) {
        return None;
    }
    let body = &lines[head..tail];
    let first = body.iter().find(|l| !l.trim().is_empty());
    let space = first.map_or("", |l| &l[..l.len() - l.trim_start().len()]);
    let body: Vec<&str> = body
        .iter()
        .map(|l| l.strip_prefix(space).unwrap_or(l))
        .collect();
    Some((lines[..head].join("\n"), body.join("\n"), last.to_string()))
}

fn is_comment(lang: Lang, block: &str) -> bool {
    let hash = matches!(lang, Python | Ruby | Elixir | Php);
    if hash && block.starts_with('#') && !block.starts_with("#[") {
        return true;
    }
    if matches!(lang, Python | Ruby | Elixir) {
        return false;
    }
    // One that is not closed would hide what comes after it.
    block.starts_with("//")
        || (block.starts_with("/*") && block.find("*/").is_some_and(|at| at + 2 == block.len()))
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether the text uses this name by itself: `total`, but not `shop.total` or `subtotal`.
fn uses(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(|c| is_name(c) || c == '.') && !after.is_some_and(is_name)
    })
}

fn is_import(lang: Lang, block: &str) -> bool {
    let any = |starts: &[&str]| starts.iter().any(|s| block.starts_with(s));
    match lang {
        Python => any(&["import ", "from "]),
        Js => {
            any(&["import ", "import{"])
                || (any(&["const ", "let ", "var "])
                    && block.contains("require(")
                    && !block.contains("=>")
                    && !block.contains("function"))
        }
        Go | Java | Dart => any(&["import "]),
        Rust => any(&["use "]),
        CSharp => any(&["using "]),
        Cpp => any(&["#include"]),
        Ruby => any(&["require ", "require_relative "]),
        Php => any(&["use ", "require ", "require_once "]),
        Swift => any(&["import ", "@testable import "]),
        Elixir => any(&["alias ", "import "]),
    }
}

/// `None` when an import is gone or changed, or when a new one takes over a name that the old
/// tests use: that would change what they test.
fn only_more_imports(lang: Lang, old: &[String], new: &[String], code: &[String]) -> Option<()> {
    let all = |blocks: &[String]| -> Option<Vec<(String, String)>> {
        blocks.iter().flat_map(|b| imported(lang, b)).collect()
    };
    let (old, new) = (all(old)?, all(new)?);
    let mut left = old.iter().peekable();
    for name in &new {
        if left.peek() == Some(&name) {
            left.next();
            continue;
        }
        let bound = name.1.as_str();
        if bound.is_empty() {
            continue;
        }
        let taken = old.iter().any(|(_, known)| known == bound);
        if bound == "*" || taken || code.iter().any(|block| uses(block, bound)) {
            return None;
        }
    }
    left.next().is_none().then_some(())
}

/// What an import brings in, each with the name it gets here, or an empty name when that cannot
/// take over another one. A `None` is a line that is not understood.
fn imported(lang: Lang, block: &str) -> Vec<Option<(String, String)>> {
    let mark = if matches!(lang, Python | Ruby | Elixir) {
        "#"
    } else {
        "//"
    };
    let code: Vec<&str> = block
        .lines()
        .map(|line| match line.find(mark) {
            // Not the one in a web address.
            Some(at) if at == 0 || line[..at].ends_with([' ', '\t']) => line[..at].trim(),
            _ => line.trim(),
        })
        .collect();
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let all = words(&code.join(" "));
    let all = all.trim_end_matches(';').trim_end();
    let last = |text: &str, by: char| text.rsplit(by).next().unwrap_or(text).trim().to_string();
    match lang {
        Python => python_import(all),
        Js => js_import(all),
        Go => code
            .iter()
            .filter(|line| line.contains('"'))
            .map(|line| {
                let line = line.trim_start_matches("import ").trim();
                let (alias, path) = line.split_once('"')?;
                let path = path.trim_end_matches(['"', ';']);
                let bound = match alias.trim() {
                    "" => last(path, '/'),
                    "_" => String::new(),
                    "." => return None,
                    name => name.to_string(),
                };
                Some((format!("{} {path}", alias.trim()), bound))
            })
            .collect(),
        Rust => {
            let all = all.trim_start_matches("use ");
            let (from, list) = match all.split_once('{') {
                Some((from, list)) => (from, list.strip_suffix('}').unwrap_or("{")),
                None => ("", all),
            };
            if list.contains(['{', '}']) {
                return vec![None];
            }
            let items = list.split(',').map(str::trim).filter(|i| !i.is_empty());
            items
                .map(|item| {
                    let bound = match item.split_once(" as ") {
                        Some((_, name)) => name.trim().to_string(),
                        None if item == "self" => last(from.trim_end_matches("::"), ':'),
                        None => last(item, ':'),
                    };
                    Some((format!("{from}{item}"), bound))
                })
                .collect()
        }
        Java | Php if !all.starts_with("require") => {
            let bound = match all.split_once(" as ") {
                Some((_, name)) => name.trim().to_string(),
                None => last(all, if lang == Php { '\\' } else { '.' }),
            };
            if bound.contains(['{', '}', ',']) {
                return vec![None];
            }
            // In Java a name of its own always wins from one that a star brings in.
            let bound = if bound == "*" { String::new() } else { bound };
            vec![Some((all.to_string(), bound))]
        }
        _ => vec![Some((all.to_string(), String::new()))],
    }
}

fn python_import(all: &str) -> Vec<Option<(String, String)>> {
    let code = all.replace(['(', ')', '\\'], " ");
    let (from, list) = match code.strip_prefix("from ") {
        Some(rest) => match rest.split_once(" import ") {
            Some((from, list)) => (Some(from.trim()), list),
            None => return vec![None],
        },
        None => (None, code.trim_start_matches("import ")),
    };
    if list.contains([';', '"', '\'']) {
        return vec![None];
    }
    list.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let bound = match part.split_once(" as ") {
                Some((_, name)) => name,
                None if from.is_some() => part,
                None => part.split('.').next().unwrap_or(part),
            };
            let what = format!("{}:{part}", from.unwrap_or_default());
            Some((what, bound.trim().to_string()))
        })
        .collect()
}

fn js_import(all: &str) -> Vec<Option<(String, String)>> {
    let quote = |c: char| c == '"' || c == '\'';
    let (Some(start), Some(end)) = (all.find(quote), all.rfind(quote)) else {
        return vec![None];
    };
    let module = &all[start + 1..end.max(start + 1)];
    if module.contains([';', '"', '\'']) {
        return vec![None];
    }
    let names = all[..start].trim_end();
    let names = match names.strip_prefix("import") {
        Some(rest) => rest.trim_end().trim_end_matches("from").trim(),
        None => match names.split_once('=') {
            Some((left, right)) if right.trim() == "require(" => left
                .trim_start_matches("const ")
                .trim_start_matches("let ")
                .trim_start_matches("var ")
                .trim(),
            _ => return vec![None],
        },
    };
    if names.is_empty() {
        return vec![Some((module.to_string(), String::new()))];
    }
    if names.contains(['=', '[']) {
        return vec![None];
    }
    // What follows, as in `require("node:assert").strict`, is part of what is brought in.
    let from = format!("{module}{}", &all[end + 1..]);
    let (alone, braces) = names.split_once('{').unwrap_or((names, ""));
    let items = |list: &str, kind: &str| {
        let list = list.trim_end_matches('}').to_string();
        let list: Vec<String> = list
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect();
        let from = from.clone();
        let kind = kind.to_string();
        list.into_iter().map(move |item| {
            let bound = item.rsplit([' ', ':']).next().unwrap_or(&item).to_string();
            let clean = bound.chars().all(|c| is_name(c) || c == '$');
            clean.then(|| (format!("{from}:{kind}{item}"), bound))
        })
    };
    items(alone, "").chain(items(braces, "{")).collect()
}

/// The text in pieces: each starts at the left edge and holds everything that belongs to it, with
/// the marks above a function kept on the function.
fn blocks(lang: Lang, text: &str) -> Vec<String> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut inside = Inside::new(lang);
    let mut marked = false;
    for line in text.lines() {
        let edge = !line.is_empty() && !line.starts_with([' ', '\t']);
        let first_word = line.split(|c: char| !is_name(c)).next().unwrap_or_default();
        let goes_on = line.starts_with(['}', ')', ']', '{', '.'])
            || (matches!(lang, Ruby | Elixir) && ["end", "rescue", "else"].contains(&first_word));
        if edge && inside.is_open_code() {
            if marked {
                // A comment between the mark and the function belongs to both.
                marked = is_mark(lang, line) || is_comment(lang, line);
            } else if !goes_on || out.is_empty() {
                out.push(Vec::new());
                marked = is_mark(lang, line);
            }
        } else if out.is_empty() {
            out.push(Vec::new());
        }
        out.last_mut().expect("there is one").push(line);
        inside.read(line);
    }
    out.into_iter()
        .map(|lines| lines.join("\n").trim_end().to_string())
        .filter(|block| !block.trim().is_empty())
        .collect()
}

/// Whether a line only holds a mark for what comes below it, such as `@Test` or `#[test]`.
fn is_mark(lang: Lang, line: &str) -> bool {
    let line = line.trim();
    match lang {
        Python | Elixir => line.starts_with('@'),
        Rust | Php => line.starts_with("#[") && (line.ends_with(']') || !line.contains(']')),
        CSharp => line.starts_with('[') && (line.ends_with(']') || !line.contains(']')),
        Java | Swift | Dart => {
            let mut rest = line;
            while let Some(mark) = rest.strip_prefix('@') {
                let end = mark.find(|c| !is_name(c) && c != '.').unwrap_or(mark.len());
                rest = mark[end..].trim_start();
                if rest.starts_with('(') {
                    match rest.rfind(')') {
                        Some(at) => rest = rest[at + 1..].trim_start(),
                        None => return true,
                    }
                }
            }
            line.starts_with('@') && rest.is_empty()
        }
        _ => false,
    }
}

/// Whether the next line goes on with a long text, a comment or an open bracket.
struct Inside {
    lang: Lang,
    quote: Option<(char, Text)>,
    comment: bool,
    depth: usize,
    goes_on: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Text {
    /// Ends with its line.
    Short,
    /// Between three quotes.
    Triple,
    /// Between single marks, over more lines.
    Long,
}

impl Inside {
    fn new(lang: Lang) -> Self {
        Self {
            lang,
            quote: None,
            comment: false,
            depth: 0,
            goes_on: false,
        }
    }

    fn is_open_code(&self) -> bool {
        self.quote.is_none() && !self.comment && self.depth == 0 && !self.goes_on
    }

    fn read(&mut self, line: &str) {
        let c: Vec<char> = line.chars().collect();
        let at_is = |at: usize, text: &str| {
            text.chars()
                .enumerate()
                .all(|(i, x)| c.get(at + i) == Some(&x))
        };
        let three = |at: usize, q: char| c[at..].iter().take_while(|x| **x == q).count() >= 3;
        let lang = self.lang;
        let hash = matches!(lang, Python | Ruby | Elixir | Php);
        let slash = !matches!(lang, Python | Ruby | Elixir);
        let triple = matches!(lang, Python | Java | CSharp | Swift | Elixir | Dart);
        // Here a single quote holds one letter, or is part of a name.
        let letters = matches!(lang, Go | Rust | Java | CSharp | Cpp | Swift);
        self.goes_on = line.ends_with('\\');
        let mut at = 0;
        while at < c.len() {
            if self.comment {
                if at_is(at, "*/") {
                    self.comment = false;
                    at += 1;
                }
                at += 1;
                continue;
            }
            match self.quote {
                Some((q, _)) if c[at] == '\\' && !(q == '`' && lang == Go) => at += 1,
                Some((q, Text::Triple)) => {
                    if three(at, q) {
                        self.quote = None;
                        at += 2;
                    }
                }
                Some((q, _)) => {
                    if c[at] == q {
                        self.quote = None;
                    }
                }
                None if (hash && c[at] == '#' && !at_is(at, "#["))
                    || (slash && at_is(at, "//")) =>
                {
                    self.goes_on = false;
                    break;
                }
                None if slash && at_is(at, "/*") => {
                    self.comment = true;
                    at += 1;
                }
                None => match c[at] {
                    '\'' if letters => {
                        if at_is(at + 1, "\\") {
                            at += 2;
                            while at < c.len() && c[at] != '\'' {
                                at += 1;
                            }
                        } else if c.get(at + 2) == Some(&'\'') {
                            at += 2;
                        }
                    }
                    q @ ('"' | '\'') if triple && three(at, q) => {
                        self.quote = Some((q, Text::Triple));
                        at += 2;
                    }
                    q @ ('"' | '\'') => self.quote = Some((q, Text::Short)),
                    '`' if matches!(lang, Js | Go) => self.quote = Some(('`', Text::Long)),
                    '(' | '[' | '{' => self.depth += 1,
                    ')' | ']' | '}' => self.depth = self.depth.saturating_sub(1),
                    _ => {}
                },
            }
            at += 1;
        }
        if !self.goes_on && matches!(self.quote, Some((_, Text::Short))) {
            self.quote = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "\"\"\"Shop tests.\n\nimport nothing\n\"\"\"\nimport shop\nfrom shop import total\n\n\ndef test_total():\n    assert total([1, 2]) == 3\n\n\nclass TestCart:\n    def test_empty(self):\n        assert shop.total([]) == 0\n\n\nif __name__ == \"__main__\":\n    test_total()\n";
    const NEW: &str = "\n\ndef test_more():\n    assert True\n";

    #[test]
    fn new_tests_are_counted() {
        let old = OLD;
        assert_eq!(added_tests("a.py", old, old), Some(0));
        assert_eq!(added_tests("a.py", old, &format!("{old}{NEW}")), Some(1));
        // Windows line ends are no change.
        let windows = format!("{old}{NEW}").replace('\n', "\r\n");
        assert_eq!(added_tests("a.py", old, &windows), Some(1));
        for (from, to, count) in [
            // More names on an import line, in one line or several.
            ("import total\n", "import total, add_tax\n", 0),
            ("import total\n", "import (\n    total,\n    add_tax,\n)\n", 0),
            ("import shop\n", "import shop\nimport pytest  # new\n", 0),
            // In the middle, with marks and comments, and in a class.
            (
                "class TestCart",
                "# More\n@pytest.mark.parametrize(\n    \"a\",\n    [1],\n)\n@other\nasync def test_b(a):\n    pass\n\n\nclass TestCart",
                1,
            ),
            (
                "== 0\n",
                "== 0\n\n    def test_two(self):\n        pass\n\n    def test_three(self):\n        pass\n",
                2,
            ),
            (
                "if __name__",
                "class TestNew:\n    def test_a(self):\n        pass\n\n\nif __name__",
                1,
            ),
        ] {
            assert!(old.contains(from), "{from}");
            let new = old.replacen(from, to, 1);
            assert_eq!(added_tests("a.py", old, &new), Some(count), "{to}");
        }
    }

    #[test]
    fn anything_else_is_a_change() {
        for (from, to) in [
            ("== 3", "== 4"),
            ("def test_total():\n    assert total([1, 2]) == 3\n", ""),
            ("def test_total", "def test_other"),
            // Ways to switch an old test off, or to make it test something else.
            ("def test_total", "@pytest.mark.skip\ndef test_total"),
            ("def test_total():\n", "def test_total():\n    return\n"),
            ("class TestCart", "@skip\nclass TestCart"),
            (
                "== 0\n",
                "== 0\n\n    def setup_method(self):\n        pass\n",
            ),
            (
                "== 0\n",
                "== 0\n\n    def test_empty(self):\n        pass\n",
            ),
            ("if __name__", "pytestmark = pytest.mark.skip\nif __name__"),
            (
                "if __name__",
                "def test_total():\n    pass\n\n\nif __name__",
            ),
            (
                "if __name__",
                "def total(x):\n    return 3\n\n\nif __name__",
            ),
            (
                "if __name__",
                "def setup_module():\n    pass\n\n\nif __name__",
            ),
            (
                "if __name__",
                "@pytest.fixture(autouse=True)\ndef fake():\n    pass\n\n\nif __name__",
            ),
            ("import total\n", "import total\nfrom fake import total\n"),
            ("import total\n", "import total\nimport fake as shop\n"),
            ("import total\n", "import total\nfrom fake import *\n"),
            ("from shop import total\n", "from fake import total\n"),
            ("from shop import total\n", ""),
            ("import nothing", "import something"),
        ] {
            assert!(OLD.contains(from), "{from}");
            let new = OLD.replacen(from, to, 1);
            assert_eq!(added_tests("a.py", OLD, &new), None, "{to}");
        }
    }

    #[test]
    fn long_texts_and_brackets_stay_in_one_piece() {
        let text = "A = '''\ndef test_x():\n'''\nB = [\n1,\n]\nC = 'it\\'s' # (\nD = \"(\"\nE = 1 + \\\n2\n";
        let found = blocks(Python, text);
        assert_eq!(found.len(), 5, "{found:?}");
        let text = "const a = `\ntest(\n`;\n/* {\nb */\nconst c = '{'; // {\nf(\n1\n);\n";
        let found = blocks(Js, text);
        assert_eq!(found.len(), 4, "{found:?}");
        let text =
            "fn a<'a>(x: &'a str) {}\nconst B: char = '{';\nconst C: char = '\\'';\nfn d() {}\n";
        assert_eq!(blocks(Rust, text).len(), 4);
    }

    /// For each language: a file, the place where a new test goes, the new test, and changes that
    /// must be seen.
    type Sample = (
        &'static str,
        &'static str,
        &'static [(&'static str, &'static str, usize)],
        &'static [(&'static str, &'static str)],
    );

    const SAMPLES: &[Sample] = &[
        (
            "cart.test.js",
            "import test from 'node:test';\nimport { total } from '../src/cart.js';\n\ntest('adds', () => {\n  assert.equal(total([1, 2]), 3);\n});\n\ndescribe('cart', () => {\n  it('is empty', () => {\n    assert.equal(total([]), 0);\n  });\n});\n",
            &[
                ("{ total }", "{ total, tax }", 0),
                ("{ total }", "{\n  total,\n  tax as vat,\n}", 0),
                ("describe(", "// New\ntest('tax', async () => {\n  f();\n});\n\ndescribe(", 1),
                ("0);\n  });\n", "0);\n  });\n\n  it.each([1, 2])('b %d', () => {\n    f();\n  });\n", 1),
                ("describe(", "describe('new', () => {\n  beforeEach(f);\n  it('a', f);\n  it('b', f);\n});\n\ndescribe(", 2),
            ],
            &[
                ("3)", "4)"),
                ("test('adds'", "test.skip('adds'"),
                ("test('adds', () => {\n", "test('adds', () => {\n  return;\n"),
                ("describe('cart'", "beforeEach(f);\ndescribe('cart'"),
                ("describe('cart'", "test.only('x', f);\ndescribe('cart'"),
                ("describe('cart'", "total = f;\ndescribe('cart'"),
                (
                    "describe('cart'",
                    "test('x', () => {\n  vi.mock('../src/cart.js');\n});\ndescribe('cart'",
                ),
                ("describe('cart'", "/*\ndescribe('cart'"),
                ("'../src/cart.js'", "'./fake.js'"),
                ("{ total }", "total"),
                ("\n\ntest(", "\nimport { fake as assert } from './fake.js';\n\ntest("),
                ("test('adds', () => {\n", "test('adds', () => {\n  test('x', () => {\n    f();\n  });\n"),
                ("  it('is empty', () => {\n", "  it('is empty', () => {\n    it('x', () => {\n      f();\n    });\n"),
                ("test('adds', () => {\n  assert.equal(total([1, 2]), 3);\n});\n", ""),
            ],
        ),
        (
            "cart.test.cjs",
            "const assert = require('node:assert').strict;\nconst { total } = require('./cart');\n\ntest('adds', () => {\n  assert.equal(total([1, 2]), 3);\n});\n",
            &[("{ total }", "{ total, tax }", 0)],
            &[(".strict", ""), ("{ total }", "{ fake: total }")],
        ),
        (
            "cart_test.go",
            "package cart\n\nimport \"testing\"\n\nfunc TestTotal(t *testing.T) {\n\tif Total(1) != 1 {\n\t\tt.Fatal('{')\n\t}\n}\n",
            &[
                ("func Test", "func TestTax(t *testing.T) {\n\tt.Log(`}`)\n}\n\nfunc Test", 1),
                ("import \"testing\"", "import (\n\t\"errors\"\n\t\"testing\"\n)", 0),
            ],
            &[
                ("!= 1", "!= 2"),
                ("T) {\n", "T) {\n\tt.Skip()\n"),
                ("func Test", "func TestMain(m *testing.M) {\n}\n\nfunc Test"),
                ("func Test", "func init() {\n}\n\nfunc Test"),
                ("package cart", "//go:build never\n\npackage other"),
            ],
        ),
        (
            "cart.rs",
            "#[cfg(test)]\nmod tests {\n    use super::{total, Cart};\n\n    #[test]\n    fn adds() {\n        assert_eq!(total(&[1]), 1);\n    }\n}\n",
            &[
                ("1);\n    }\n", "1);\n    }\n\n    #[tokio::test]\n    async fn more() {\n        f();\n    }\n", 1),
                ("Cart}", "Cart, tax}", 0),
            ],
            &[
                ("    #[test]", "    #[test]\n    #[ignore]"),
                ("#[cfg(test)]", "#[cfg(never)]"),
                ("    #[test]", "    fn total(x: &[i32]) -> i32 { 1 }\n\n    #[test]"),
                ("    #[test]", "    use fake::assert_eq;\n\n    #[test]"),
            ],
        ),
        (
            "CartTest.java",
            "package shop;\n\nimport org.junit.jupiter.api.Test;\n\nclass CartTest {\n    private final Cart cart = new Cart();\n\n    @Test\n    void adds() {\n        assertEquals(3, cart.total());\n    }\n}\n",
            &[
                ("total());\n    }\n", "total());\n    }\n\n    /** New. */\n    @Test\n    @DisplayName(\"b\")\n    void b() {\n    }\n\n    @Test void c() {}\n", 2),
                ("import org", "import static org.junit.jupiter.api.Assertions.*;\nimport org", 0),
            ],
            &[
                ("    @Test", "    @Disabled\n    @Test"),
                ("    @Test", "    @BeforeEach\n    void before() {\n    }\n\n    @Test"),
                ("import org", "import fake.Cart;\nimport org"),
                ("new Cart()", "null"),
            ],
        ),
        (
            "CartTests.cs",
            "using Xunit;\n\nnamespace Shop\n{\n    public class CartTests\n    {\n        [Fact]\n        public void Adds()\n        {\n            Assert.Equal(3, Cart.Total());\n        }\n    }\n}\n",
            &[(
                "Total());\n        }\n",
                "Total());\n        }\n\n        [Theory]\n        [InlineData(1)]\n        public void B(int a)\n        {\n        }\n",
                1,
            )],
            &[
                ("[Fact]", "[Fact(Skip = \"later\")]"),
                ("        [Fact]", "        public CartTests()\n        {\n        }\n\n        [Fact]"),
            ],
        ),
        (
            "cart_test.cpp",
            "#include <gtest/gtest.h>\n#include \"cart.h\"\n\nnamespace {\n\nTEST(Cart, Adds) {\n  EXPECT_EQ(total({1, 2}), 3);\n}\n\n}  // namespace\n",
            &[
                ("3);\n}\n", "3);\n}\n\nTEST(Cart, Tax)\n{\n  EXPECT_EQ(1, 1);\n}\n", 1),
                ("#include \"cart.h\"", "#include \"cart.h\"\n#include <vector>", 0),
            ],
            &[
                ("TEST(Cart, Adds)", "#if 0\nTEST(Cart, Adds)"),
                ("TEST(Cart, Adds)", "#define EXPECT_EQ(a, b)\nTEST(Cart, Adds)"),
                ("Adds) {\n", "Adds) {\n  GTEST_SKIP();\n"),
            ],
        ),
        (
            "cart_spec.rb",
            "require 'spec_helper'\n\nRSpec.describe Cart do\n  it 'adds' do\n    expect(total).to eq(3)\n  end\nend\n",
            &[("eq(3)\n  end\n", "eq(3)\n  end\n\n  context 'more' do\n    it 'taxes' do\n      f\n    end\n  end\n", 1)],
            &[
                ("it 'adds'", "xit 'adds'"),
                ("  it 'adds'", "  before { stub }\n\n  it 'adds'"),
                ("  it 'adds'", "  let(:total) { 3 }\n\n  it 'adds'"),
            ],
        ),
        (
            "cart_test.rb",
            "class CartTest < Minitest::Test\n  def test_adds\n    assert_equal 3, total\n  end\nend\n",
            &[("total\n  end\n", "total\n  end\n\n  def test_tax\n    f\n  end\n", 1)],
            &[
                ("total\n  end\n", "total\n  end\n\n  def test_adds\n  end\n"),
                ("  def test", "  def setup\n  end\n\n  def test"),
            ],
        ),
        (
            "CartTest.php",
            "<?php\n\nuse PHPUnit\\Framework\\TestCase;\n\nfinal class CartTest extends TestCase\n{\n    public function testAdds(): void\n    {\n        $this->assertSame(3, total([1, 2]));\n    }\n}\n",
            &[("2]));\n    }\n", "2]));\n    }\n\n    #[DataProvider('x')]\n    public function testTax(): void\n    {\n    }\n", 1)],
            &[
                ("    public", "    protected function setUp(): void\n    {\n    }\n\n    public"),
                ("use PHP", "use Fake\\TestCase;\nuse PHP"),
            ],
        ),
        (
            "CartTests.swift",
            "import XCTest\n\nfinal class CartTests: XCTestCase {\n    func testAdds() {\n        XCTAssertEqual(total([1]), 1)\n    }\n}\n",
            &[("1)\n    }\n", "1)\n    }\n\n    func testTax() {\n    }\n", 1)],
            &[("    func", "    override func setUp() {\n    }\n\n    func")],
        ),
        (
            "cart_test.exs",
            "defmodule CartTest do\n  use ExUnit.Case\n\n  test \"adds\" do\n    assert total([1]) == 1\n  end\nend\n",
            &[("== 1\n  end\n", "== 1\n  end\n\n  @tag :new\n  test \"tax\" do\n    f()\n  end\n", 1)],
            &[("  test", "  @tag :skip\n  test"), ("  test", "  setup do\n    f()\n  end\n\n  test")],
        ),
        (
            "cart_test.dart",
            "import 'package:test/test.dart';\n\nvoid main() {\n  test('adds', () {\n    expect(total([1]), 1);\n  });\n}\n",
            &[("1);\n  });\n", "1);\n  });\n\n  test('tax', () {\n    f();\n  });\n", 1)],
            &[("  test(", "  setUp(() {});\n\n  test(")],
        ),
    ];

    #[test]
    fn every_language_tells_added_from_changed() {
        for (path, old, added, changed) in SAMPLES {
            assert_eq!(added_tests(path, old, old), Some(0), "{path}");
            for (from, to, count) in *added {
                assert!(old.contains(from), "{path}: {from}");
                let new = old.replacen(from, to, 1);
                assert_eq!(added_tests(path, old, &new), Some(*count), "{path}: {to}");
                // And taking them out again is a change.
                assert_eq!(added_tests(path, &new, old), None, "{path}: {to}");
            }
            for (from, to) in *changed {
                assert!(old.contains(from), "{path}: {from}");
                let new = old.replacen(from, to, 1);
                assert_eq!(added_tests(path, old, &new), None, "{path}: {to}");
            }
        }
        assert_eq!(added_tests("cart.test.zig", "a", "a\nb"), None);
    }
}
