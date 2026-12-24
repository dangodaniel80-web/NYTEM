//! Removes credentials from text before any of it is sent to a model.
//! The token formats are also checked by tools/check_skill.py. The last three (`API_KEY=value`
//! lines, quoted passwords in code, and passwords in web addresses) are only removed here,
//! because documentation shows examples of them.

use std::sync::OnceLock;

use regex::Regex;

/// Replacement text for each removed credential.
pub const REDACTED: &str = "[REDACTED]";

fn patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            // A whole private key; then one cut off at the end or at the start, by a size limit
            // or because only the last lines of a command's output are kept.
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----(?:(?:\\r|\\n|[\s+\-])*[A-Za-z0-9+/=]{16,})*",
            r"(?:(?:[+\- \t]*[A-Za-z0-9+/=]{16,}[ \t]*\r?\n)+(?:[+\- \t]*[A-Za-z0-9+/=]+[ \t]*\r?\n)?)?[+\- \t]*-----END [A-Z ]*PRIVATE KEY-----",
            r"AKIA[0-9A-Z]{16}",
            r"gh[pousr]_[A-Za-z0-9]{36,}",
            r"github_pat_[A-Za-z0-9_]{22,}",
            r"AIza[0-9A-Za-z_\-]{35}",
            r"sk-ant-[A-Za-z0-9_\-]{20,}",
            r"sk-[A-Za-z0-9]{32,}",
            r"gsk_[A-Za-z0-9]{20,}",
            r"nvapi-[A-Za-z0-9_\-]{20,}",
            r"xox[baprs]-[A-Za-z0-9-]{10,}",
            r"sk-proj-[A-Za-z0-9_\-]{20,}",
            r"(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}",
            r"glpat-[A-Za-z0-9_\-]{20,}",
            r"npm_[A-Za-z0-9]{36}",
            r"ya29\.[A-Za-z0-9_\-]{20,}",
            r"eyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
            // A line such as API_KEY=value or +DB_PASSWORD=value, as in an .env file or a diff of one.
            r"(?m)^[+\- \t]*(?:export[ \t]+|set[ \t]+)?[A-Z0-9_]*(?:PASSWORD|PASSWD|SECRET|TOKEN|API_?KEY|PRIVATE_KEY)[A-Z0-9_]*[ \t]*=[ \t]*\S{6,}",
            // A user and password in an address, such as postgres://user:password@host.
            r"[A-Za-z][A-Za-z0-9+.\-]*://[^\s:/@]+:[^\s/@]{3,}@",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("built-in pattern compiles"))
        .collect()
    })
}

/// A quoted value given to a name that says it is a secret, such as `api_key = "..."`,
/// `"password": "..."` or `clientSecret: '...'`.
fn quoted_secret() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r#"(?i)((?:password|passwd|secret|token|api_?key|private_?key|access_?key)[\w\-]*["']?\s*[:=]\s*["'])([^"'\s]{8,})(["'])"#,
        )
        .expect("built-in pattern compiles")
    })
}

/// Hides the lines inside every private key in a file, keeping the first and last lines and the
/// number of lines, so line numbers stay right when the file is shown in pieces.
pub fn mask_private_key_bodies(text: &str) -> String {
    if !text.contains("PRIVATE KEY-----") {
        return text.to_string();
    }
    let is_mark = |line: &str, word: &str| {
        line.contains(&format!("-----{word} ")) && line.contains("PRIVATE KEY-----")
    };
    // A first line with no last line after it is a mention in code, not a key.
    let mut ends_left = text.lines().filter(|l| is_mark(l, "END")).count();
    let mut inside = false;
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if is_mark(line, "END") {
            ends_left -= 1;
            inside = false;
        } else if is_mark(line, "BEGIN") {
            inside = ends_left > 0;
        } else if inside {
            out.push_str(REDACTED);
            out.push('\n');
            continue;
        }
        out.push_str(line);
    }
    out
}

/// Removes control characters, such as the escape that starts terminal commands, keeping line
/// breaks and tabs. Text from a model or a file is shown on a terminal only after this, because
/// escape sequences can hide or fake what the screen says, for example an approval question.
pub fn strip_controls(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}

/// Returns the text with every credential replaced, and how many were replaced.
pub fn redact(text: &str) -> (String, usize) {
    let mut out = text.to_string();
    let mut count = 0usize;
    for pattern in patterns() {
        let found = pattern.find_iter(&out).count();
        if found > 0 {
            count += found;
            out = pattern.replace_all(&out, REDACTED).into_owned();
        }
    }
    // Names and messages are far more common than secrets here (`token = "access_token"`), so the
    // value must hold both a letter and a digit. The name is kept: a reviewer still needs to see
    // that a secret was written into the code.
    out = quoted_secret()
        .replace_all(&out, |found: &regex::Captures<'_>| {
            let value = &found[2];
            let random = value.bytes().any(|b| b.is_ascii_digit())
                && value.bytes().any(|b| b.is_ascii_alphabetic());
            if random && !value.contains(REDACTED) {
                count += 1;
                format!("{}{REDACTED}{}", &found[1], &found[3])
            } else {
                found[0].to_string()
            }
        })
        .into_owned();
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Built at run time so this file never contains a real-looking credential.
    fn github_token() -> String {
        format!("gh{}_{}", "p", "a".repeat(36))
    }

    #[test]
    fn removes_a_github_token_and_counts_it() {
        let (out, count) = redact(&format!("token={}", github_token()));
        assert_eq!(count, 1);
        assert!(!out.contains("ghp_"));
        assert!(out.contains(REDACTED));
    }

    #[test]
    fn removes_each_known_format() {
        let samples = [
            format!("AKIA{}", "A".repeat(16)),
            format!("github_pat_{}", "a".repeat(22)),
            format!("AIza{}", "b".repeat(35)),
            format!("sk-ant-{}", "c".repeat(20)),
            format!("sk-{}", "d".repeat(32)),
            format!("gsk_{}", "f".repeat(20)),
            format!("nvapi-{}", "a1_-".repeat(16)),
            format!("xox{}-{}", "b", "e".repeat(10)),
            format!("-----BEGIN {}PRIVATE KEY-----", "RSA "),
        ];
        for sample in samples {
            let (out, count) = redact(&sample);
            assert_eq!(count, 1, "not removed: {sample}");
            assert_eq!(out, REDACTED);
        }
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let text = "let total = compute(width, height);\n";
        assert_eq!(redact(text), (text.to_string(), 0));
    }

    #[test]
    fn newer_key_formats_and_env_lines_are_removed() {
        let samples = [
            format!("sk-proj-{}", "a1_-".repeat(10)),
            format!("sk_live_{}", "b".repeat(24)),
            format!("rk_test_{}", "c".repeat(24)),
            format!("glpat-{}", "d".repeat(24)),
            format!("npm_{}", "e".repeat(36)),
            format!("ya29.{}", "f".repeat(30)),
            format!(
                "eyJ{}.eyJ{}.{}",
                "a".repeat(12),
                "b".repeat(12),
                "c".repeat(12)
            ),
            "DB_PASSWORD=hunter2hunter2".to_string(),
            "+API_KEY=abcdef123456".to_string(),
        ];
        for sample in samples {
            let (out, n) = redact(&format!("before\n{sample}\nafter"));
            assert!(n >= 1, "{sample} was not removed");
            assert!(out.contains("before") && out.contains("after"));
            assert!(
                !out.contains(sample.trim_start_matches('+')),
                "{sample} is still there: {out}"
            );
        }
        // A name with no value is left alone.
        assert_eq!(redact("GROQ_API_KEY=").1, 0);
    }

    #[test]
    fn terminal_escapes_are_stripped_but_text_and_line_breaks_stay() {
        let hostile = "ok\x1b[2J\x1b]0;fake title\x07 line\n\ttabbed\u{9b}31m";
        let clean = strip_controls(hostile);
        assert!(!clean.contains('\x1b') && !clean.contains('\x07') && !clean.contains('\u{9b}'));
        assert!(clean.contains("ok") && clean.contains("\n\ttabbed"));
    }

    #[test]
    fn the_whole_private_key_goes_not_just_its_first_line() {
        let kind = "RSA PRIVATE KEY-----";
        let (begin, end) = (format!("-----BEGIN {kind}"), format!("-----END {kind}"));
        let body = "QUJD0123456789abcdefQUJD0123456789abcdefQUJD";
        let samples = [
            format!("{begin}\n{body}\n{body}\nQUJD==\n{end}"),
            // Added in a diff, as one JSON string, and cut off at either end.
            format!("+{begin}\n+{body}\n+{body}\n+{end}"),
            format!("\"{begin}\\n{body}\\n{body}\\n{end}\\n\""),
            format!("{begin}\n{body}\n{body}"),
            format!("{body}\n{body}\nQUJD==\n{end}"),
        ];
        for sample in samples {
            let (out, n) = redact(&format!("before\n{sample}\nafter"));
            assert!(!out.contains("QUJD"), "{out}");
            assert_eq!(n, 1, "{out}");
            assert!(out.contains("before") && out.contains("after"), "{out}");
        }
    }

    #[test]
    fn passwords_in_code_and_addresses_are_removed_but_code_is_not() {
        for (text, secret) in [
            (r#"api_key = "abc123def456""#, "abc123def456"),
            (r#"  "dbPassword": "hunter2hunter2","#, "hunter2hunter2"),
            ("const clientSecret = 'q1w2e3r4t5';", "q1w2e3r4t5"),
            ("export API_KEY=abcdef123456", "abcdef123456"),
            ("url: postgres://app:s3cret@db/main", "s3cret"),
        ] {
            let (out, n) = redact(text);
            assert_eq!(n, 1, "{text} -> {out}");
            assert!(!out.contains(secret), "{out}");
        }
        for code in [
            r#"let token = "access_token";"#,
            r#"password: "This field is required","#,
            "let token = next_token(&input1);",
            "see http://localhost:8080/a@b",
            "git@github.com:me/x.git",
        ] {
            assert_eq!(redact(code), (code.to_string(), 0));
        }
    }
}
