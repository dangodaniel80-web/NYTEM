//! Tells "new tests were added to this file" from "the tests in this file were changed".
//!
//! Only for Python, and strict on purpose: every old piece must still be there, unchanged and in
//! the same order, and what was added may only be new tests, imports and comments. Anything else,
//! such as a setup function or a mark that skips tests, counts as a change. The caller also
//! compares how many tests ran, so an old test cannot be switched off without it being seen.

/// How many tests were added, or `None` when something else changed too.
pub fn added_tests(before: &str, after: &str) -> Option<usize> {
    let (old_imports, old) = split_imports(before);
    let (new_imports, new) = split_imports(after);
    let old_names = old_imports.iter().flat_map(|i| imported(i));
    let old_names: Vec<_> = old_names.collect::<Option<_>>()?;
    let new_names = new_imports.iter().flat_map(|i| imported(i));
    let new_names: Vec<(String, String)> = new_names.collect::<Option<_>>()?;
    let mut left = old_names.iter().peekable();
    for name in &new_names {
        if left.peek() == Some(&name) {
            left.next();
            continue;
        }
        // An import that takes over a name the old tests use would change what they test.
        let taken = old_names.iter().any(|(_, bound)| *bound == name.1);
        if name.1 == "*" || taken || old.iter().any(|block| uses(block, &name.1)) {
            return None;
        }
    }
    if left.next().is_some() {
        return None;
    }
    compare(&old, &new)
}

/// How many tests a file holds.
pub fn count(text: &str) -> usize {
    let is_test = |line: &&str| {
        let line = line.trim_start();
        let line = line.strip_prefix("async ").unwrap_or(line);
        line.starts_with("def test")
    };
    text.lines().filter(is_test).count()
}

fn compare(old: &[String], new: &[String]) -> Option<usize> {
    let mut added = 0;
    let mut left = old.iter().peekable();
    for block in new {
        if left.peek() == Some(&block) {
            left.next();
        } else if let Some(more) = left.peek().and_then(|was| in_class(was, block)) {
            added += more;
            left.next();
        } else if block.starts_with('#') {
            // A comment changes nothing.
        } else {
            let name = test_name(block)?;
            // Python keeps only the last of two tests with one name.
            if old.iter().any(|was| uses(was, name)) {
                return None;
            }
            added += count(block);
        }
    }
    left.next().is_none().then_some(added)
}

/// The tests that were added inside a class that was there before.
fn in_class(old: &str, new: &str) -> Option<usize> {
    let (head, old_body) = old.split_once('\n')?;
    let (new_head, new_body) = new.split_once('\n')?;
    if head != new_head || !head.starts_with("class ") || !head.trim_end().ends_with(':') {
        return None;
    }
    let indent = |body: &str| {
        let line = body.lines().find(|l| !l.trim().is_empty())?;
        Some(line[..line.len() - line.trim_start().len()].to_string())
    };
    let space = indent(old_body)?;
    if space.is_empty() || indent(new_body)? != space {
        return None;
    }
    let inner = |body: &str| {
        let lines = body.lines().map(|l| l.strip_prefix(&space).unwrap_or(l));
        blocks(&lines.collect::<Vec<_>>().join("\n"))
    };
    compare(&inner(old_body), &inner(new_body))
}

/// The name of the test, or of the class of tests, that this piece holds.
fn test_name(block: &str) -> Option<&str> {
    let line = block
        .lines()
        .find(|l| !l.starts_with(['@', '#', ' ', ')']))?;
    let line = line.strip_prefix("async ").unwrap_or(line);
    let rest = line
        .strip_prefix("def ")
        .filter(|name| name.starts_with("test"))
        .or_else(|| {
            let class = line.strip_prefix("class ");
            class.filter(|name| name.starts_with("Test"))
        })?;
    rest.split(|c: char| !is_name(c)).next()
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

fn split_imports(text: &str) -> (Vec<String>, Vec<String>) {
    let import = |b: &String| b.starts_with("import ") || b.starts_with("from ");
    blocks(text).into_iter().partition(import)
}

/// What an import line brings in, each with the name it gets here. A `None` is a line that is not
/// understood.
fn imported(block: &str) -> Vec<Option<(String, String)>> {
    let code: Vec<&str> = block
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default())
        .collect();
    let code = code.join(" ").replace(['(', ')', '\\'], " ");
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let code = words(&code);
    let (from, list) = match code.strip_prefix("from ") {
        Some(rest) => match rest.split_once(" import ") {
            Some((from, list)) => (Some(from.to_string()), list.to_string()),
            None => return vec![None],
        },
        None => (None, code.trim_start_matches("import ").to_string()),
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
            let what = format!("{}:{part}", from.as_deref().unwrap_or_default());
            Some((what, bound.trim().to_string()))
        })
        .collect()
}

/// The file in pieces: each starts at the left edge and holds everything that belongs to it, with
/// the decorators above a function kept on the function.
fn blocks(text: &str) -> Vec<String> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut inside = Inside::default();
    let mut decorated = false;
    for line in text.lines() {
        let edge = !line.is_empty() && !line.starts_with([' ', '\t']);
        if out.is_empty() || (edge && inside.is_open_code() && !decorated) {
            out.push(Vec::new());
            decorated = line.starts_with('@');
        } else if edge && inside.is_open_code() && !line.starts_with(['@', '#']) {
            decorated = false;
        }
        out.last_mut().expect("there is one").push(line);
        inside.read(line);
    }
    out.into_iter()
        .map(|lines| lines.join("\n").trim_end().to_string())
        .filter(|block| !block.trim().is_empty())
        .collect()
}

/// Whether the next line goes on with a long text or an open bracket.
#[derive(Default)]
struct Inside {
    quote: Option<(char, bool)>,
    depth: usize,
    goes_on: bool,
}

impl Inside {
    fn is_open_code(&self) -> bool {
        self.quote.is_none() && self.depth == 0 && !self.goes_on
    }

    fn read(&mut self, line: &str) {
        let c: Vec<char> = line.chars().collect();
        let three = |at: usize, q: char| c[at..].iter().take_while(|x| **x == q).count() >= 3;
        self.goes_on = line.ends_with('\\');
        let mut at = 0;
        while at < c.len() {
            match self.quote {
                Some(_) if c[at] == '\\' => at += 1,
                Some((q, true)) if three(at, q) => {
                    self.quote = None;
                    at += 2;
                }
                Some((q, false)) if c[at] == q => self.quote = None,
                Some(_) => {}
                None => match c[at] {
                    '#' => {
                        self.goes_on = false;
                        break;
                    }
                    q @ ('"' | '\'') => {
                        let long = three(at, q);
                        self.quote = Some((q, long));
                        at += if long { 2 } else { 0 };
                    }
                    '(' | '[' | '{' => self.depth += 1,
                    ')' | ']' | '}' => self.depth = self.depth.saturating_sub(1),
                    _ => {}
                },
            }
            at += 1;
        }
        // A short text ends with its line, unless the line goes on.
        if !self.goes_on && matches!(self.quote, Some((_, false))) {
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
        assert_eq!(added_tests(old, old), Some(0));
        assert_eq!(added_tests(old, &format!("{old}{NEW}")), Some(1));
        // Windows line ends are no change.
        let windows = format!("{old}{NEW}").replace('\n', "\r\n");
        assert_eq!(added_tests(old, &windows), Some(1));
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
            assert_eq!(added_tests(old, &new), Some(count), "{to}");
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
            assert_eq!(added_tests(OLD, &new), None, "{to}");
        }
    }

    #[test]
    fn long_texts_and_brackets_stay_in_one_piece() {
        let text = "A = '''\ndef test_x():\n'''\nB = [\n1,\n]\nC = 'it\\'s' # (\nD = \"(\"\nE = 1 + \\\n2\n";
        let found = blocks(text);
        assert_eq!(found.len(), 5, "{found:?}");
    }
}
