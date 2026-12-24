#!/usr/bin/env python3
"""Security checks for the mynte repository.

Run:  python3 tools/check_skill.py [repo_root]

Fails (exit 1) when:
  repo-layout      the repo holds anything outside a fixed list of top-level entries
                   (this keeps out a plugin folder, hooks, MCP servers, commands, agents and other
                   files a Claude Code plugin could execute or load)
  invisible-chars  any text file contains invisible formatting characters or variation selectors
  secrets          any text file contains something that looks like a common credential format
  license          the root LICENSE file is missing

Standard library only.
"""

from __future__ import annotations

import os
import re
import sys
import unicodedata
from pathlib import Path
from typing import Iterator, NamedTuple

# Top-level entries allowed in the repo. Anything else (hooks/, .mcp.json, commands/,
# agents/, bin/, settings.json, .claude-plugin/, ...) fails, because a Claude Code plugin can run
# or load it. mynte is a program, not a plugin, so it has no plugin folder.
TOP_LEVEL_ALLOWED = {
    ".github", "tools", "crates", "docs", "install", "examples",
    "README.md", "SECURITY.md", "LICENSE", ".gitignore",
    "Cargo.toml", "Cargo.lock", "problems.json", ".env.example",
}
# Local-only, git-ignored entries that are never published. Their names are not checked
# against the allowlist. Note: a file listed here is still scanned for secrets, and a
# folder listed here is not walked at all (build output in target/ is never scanned).
TOP_LEVEL_IGNORED = {".git", ".superpowers", "target", ".mynte", ".triple-m", ".env"}

# Variation selectors are not "format" characters but can carry hidden text the same way.
VARIATION_SELECTOR_RANGES = ((0xFE00, 0xFE0F), (0xE0100, 0xE01EF))

SECRET_PATTERNS = (
    ("AWS access key", re.compile(r"AKIA[0-9A-Z]{16}")),
    ("GitHub token", re.compile(r"gh[pousr]_[A-Za-z0-9]{36,}")),
    ("GitHub fine-grained token", re.compile(r"github_pat_[A-Za-z0-9_]{22,}")),
    ("Google API key", re.compile(r"AIza[0-9A-Za-z_\-]{35}")),
    ("Anthropic API key", re.compile(r"sk-ant-[A-Za-z0-9_\-]{20,}")),
    ("OpenAI-style API key", re.compile(r"sk-[A-Za-z0-9]{32,}")),
    ("Groq API key", re.compile(r"gsk_[A-Za-z0-9]{20,}")),
    ("NVIDIA API key", re.compile(r"nvapi-[A-Za-z0-9_\-]{20,}")),
    ("Slack token", re.compile(r"xox[baprs]-[A-Za-z0-9-]{10,}")),
    ("private key", re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")),
    ("OpenAI project key", re.compile(r"sk-proj-[A-Za-z0-9_\-]{20,}")),
    ("Stripe key", re.compile(r"(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}")),
    ("GitLab token", re.compile(r"glpat-[A-Za-z0-9_\-]{20,}")),
    ("npm token", re.compile(r"npm_[A-Za-z0-9]{36}")),
    ("Google OAuth token", re.compile(r"ya29\.[A-Za-z0-9_\-]{20,}")),
    ("JSON web token", re.compile(r"eyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}")),
)


class Problem(NamedTuple):
    rule: str
    path: str
    line: int  # 0 when the problem is not tied to one line
    message: str


def _rel(root: Path, path: Path) -> str:
    return path.relative_to(root).as_posix()


def _iter_files(root: Path) -> Iterator[Path]:
    """Every file in the repo except git metadata and local scratch. Never follows symlinks.

    Python bytecode caches are skipped.
    """
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        here = Path(dirpath)
        if here == root:
            dirnames[:] = [d for d in dirnames if d not in TOP_LEVEL_IGNORED]
        dirnames[:] = [d for d in dirnames if d != "__pycache__"]
        dirnames.sort()
        for name in sorted(filenames):
            yield here / name


def _read_text(path: Path) -> str | None:
    if path.is_symlink():
        return None
    try:
        return path.read_text(encoding="utf-8", errors="strict")
    except (UnicodeDecodeError, OSError):
        return None


def _is_invisible(ch: str) -> bool:
    if unicodedata.category(ch) == "Cf":
        return True
    code = ord(ch)
    return any(lo <= code <= hi for lo, hi in VARIATION_SELECTOR_RANGES)


def check_repo_layout(root: Path) -> list[Problem]:
    problems = []
    for entry in sorted(os.listdir(root)):
        if entry in TOP_LEVEL_IGNORED or entry in TOP_LEVEL_ALLOWED:
            continue
        problems.append(Problem("repo-layout", entry, 0, "not an allowed top-level entry"))
    return problems


def check_invisible_chars(root: Path) -> list[Problem]:
    problems = []
    for path in _iter_files(root):
        text = _read_text(path)
        if text is None:
            continue
        for number, line in enumerate(text.splitlines(), start=1):
            hidden = [ch for ch in line if _is_invisible(ch)]
            if hidden:
                problems.append(Problem("invisible-chars", _rel(root, path), number,
                                        "invisible character U+%04X" % ord(hidden[0])))
    return problems


def check_secrets(root: Path) -> list[Problem]:
    problems = []
    for path in _iter_files(root):
        text = _read_text(path)
        if text is None:
            continue
        for number, line in enumerate(text.splitlines(), start=1):
            for label, pattern in SECRET_PATTERNS:
                if pattern.search(line):
                    problems.append(Problem("secrets", _rel(root, path), number, "looks like a %s" % label))
    return problems


def check_license(root: Path) -> list[Problem]:
    """The MIT text must be at the repo root so GitHub and installers can show it."""
    root_license = root / "LICENSE"
    if not root_license.is_file() or _read_text(root_license) is None:
        return [Problem("license", "LICENSE", 0, "LICENSE is missing")]
    return []


def check_repo(root: Path) -> list[Problem]:
    root = Path(root)
    problems: list[Problem] = []
    for check in (
        check_license,
        check_repo_layout,
        check_invisible_chars,
        check_secrets,
    ):
        problems.extend(check(root))
    return problems


def main(argv: list[str]) -> int:
    root = Path(argv[0]) if argv else Path(".")
    problems = check_repo(root)
    for p in problems:
        print("FAIL [%s] %s:%d: %s" % (p.rule, p.path, p.line, p.message))
    if problems:
        return 1
    print("OK: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
