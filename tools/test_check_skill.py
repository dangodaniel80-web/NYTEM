"""Tests for check_skill.py.

Every secret-like or invisible string is built at runtime, so this file never
trips the checker it tests.
"""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_skill  # noqa: E402

VALID_SKILL = "Body line one.\n"


class CheckSkillTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        (self.root / "README.md").write_text("# Readme\nline two\n", encoding="utf-8")
        (self.root / "LICENSE").write_text("MIT License\n\nCopyright (c) 2026 o\n", encoding="utf-8")

    def tearDown(self):
        self._tmp.cleanup()

    def rules(self):
        return [p.rule for p in check_skill.check_repo(self.root)]

    def problems_for(self, rule):
        return [p for p in check_skill.check_repo(self.root) if p.rule == rule]

    def write_skill(self, text):
        # Text checks run on every file; README.md is the simplest place to put test text.
        (self.root / "README.md").write_text(text, encoding="utf-8")

    # --- valid baseline ---

    def test_valid_repo_passes(self):
        self.assertEqual(check_skill.check_repo(self.root), [])

    # --- invisible-chars ---

    def test_zero_width_char_fails(self):
        (self.root / "README.md").write_text(
            "# Readme\nline" + chr(0x200B) + " two\n", encoding="utf-8"
        )
        found = self.problems_for("invisible-chars")
        self.assertEqual(len(found), 1)
        self.assertEqual(found[0].line, 2)
        self.assertEqual(found[0].path, "README.md")

    def test_bidi_override_fails(self):
        self.write_skill(VALID_SKILL + "evil " + chr(0x202E) + " text\n")
        self.assertIn("invisible-chars", self.rules())

    def test_tag_character_fails(self):
        self.write_skill(VALID_SKILL + "hidden " + chr(0xE0041) + "\n")
        self.assertIn("invisible-chars", self.rules())

    def test_variation_selector_fails(self):
        self.write_skill(VALID_SKILL + "text" + chr(0xE0100) + "\n")
        self.assertIn("invisible-chars", self.rules())

    def test_other_format_character_fails(self):
        self.write_skill(VALID_SKILL + "text" + chr(0x061C) + "\n")
        self.assertIn("invisible-chars", self.rules())

    # --- secrets ---

    def test_github_token_fails(self):
        (self.root / "README.md").write_text(
            "token " + "ghp_" + "a" * 36 + "\n", encoding="utf-8"
        )
        self.assertIn("secrets", self.rules())

    def test_google_key_fails(self):
        (self.root / "notes.txt").write_text("key=" + "AIza" + "b" * 35 + "\n", encoding="utf-8")
        self.assertIn("secrets", self.rules())

    def test_groq_key_fails(self):
        (self.root / "notes.txt").write_text("key=" + "gsk_" + "c" * 40 + "\n", encoding="utf-8")
        self.assertIn("secrets", self.rules())

    def test_private_key_fails(self):
        (self.root / "id.txt").write_text(
            "-----BEGIN " + "RSA PRIVATE KEY-----\nabc\n", encoding="utf-8"
        )
        self.assertIn("secrets", self.rules())

    # --- repo-layout: files a Claude Code plugin could execute or load ---

    def test_hooks_dir_fails(self):
        (self.root / "hooks").mkdir()
        (self.root / "hooks" / "hooks.json").write_text("{}", encoding="utf-8")
        self.assertIn("repo-layout", self.rules())

    def test_mcp_json_fails(self):
        (self.root / ".mcp.json").write_text("{}", encoding="utf-8")
        self.assertIn("repo-layout", self.rules())

    def test_commands_dir_fails(self):
        (self.root / "commands").mkdir()
        (self.root / "commands" / "x.md").write_text("# x\n", encoding="utf-8")
        self.assertIn("repo-layout", self.rules())

    def test_plugin_folder_is_not_allowed(self):
        # nytem is a program, not a plugin, so a plugin folder fails the layout check.
        (self.root / ".claude-plugin").mkdir()
        (self.root / ".claude-plugin" / "plugin.json").write_text("{}", encoding="utf-8")
        self.assertIn("repo-layout", self.rules())

    def test_workspace_entries_are_allowed(self):
        (self.root / "crates" / "core" / "src").mkdir(parents=True)
        (self.root / "crates" / "core" / "src" / "lib.rs").write_text("//! x\n", encoding="utf-8")
        (self.root / "docs").mkdir()
        (self.root / "docs" / "prd.md").write_text("# PRD\n", encoding="utf-8")
        (self.root / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        (self.root / "Cargo.lock").write_text("version = 4\n", encoding="utf-8")
        (self.root / "problems.json").write_text("{}", encoding="utf-8")
        (self.root / ".env.example").write_text("ANTHROPIC_API_KEY=\n", encoding="utf-8")
        self.assertNotIn("repo-layout", self.rules())

    def test_build_output_is_ignored(self):
        # target/ is created by cargo build. Its contents are never walked, so a build
        # artifact cannot trip the checker.
        (self.root / "target" / "debug").mkdir(parents=True)
        (self.root / "target" / "debug" / "x.txt").write_text(
            "token " + "ghp_" + "a" * 36 + "\n", encoding="utf-8"
        )
        self.assertEqual(check_skill.check_repo(self.root), [])

    def test_dotenv_is_not_a_layout_problem_but_is_scanned(self):
        # A local .env is git-ignored, so it is not an unknown entry. It is still scanned,
        # so a real key left in it is reported.
        (self.root / ".env").write_text("KEY=" + "sk-ant-" + "x" * 30 + "\n", encoding="utf-8")
        found = [p.rule for p in check_skill.check_repo(self.root)]
        self.assertNotIn("repo-layout", found)
        self.assertIn("secrets", found)

    # --- license ---

    def test_missing_root_license_fails(self):
        (self.root / "LICENSE").unlink()
        self.assertIn("license", self.rules())

    # --- main ---

    def test_main_exit_codes(self):
        self.assertEqual(check_skill.main([str(self.root)]), 0)
        (self.root / "hooks").mkdir()
        (self.root / "hooks" / "hooks.json").write_text("{}", encoding="utf-8")
        self.assertEqual(check_skill.main([str(self.root)]), 1)


if __name__ == "__main__":
    unittest.main()
