"""Run the notes script against local tags and disposable asset names."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from release import publish


ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "tests/fixtures"
OLD = (FIXTURES / "release-notes-open.md").read_bytes()
NEW = (FIXTURES / "release-notes.md").read_bytes()
TAG = "v0.9.1"
PREV = "v0.9.0"


class ReleaseNotesTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.git("init", "--quiet")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "tests@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        self.commit("First release")
        self.git("tag", PREV)
        self.commit("42: Improve testing (task 5)")
        self.commit("Keep all changes (follow-up for #7)")
        self.git("tag", TAG)
        self.highlights = self.root / f".github/highlights/{TAG}.md"
        self.highlights.parent.mkdir(parents=True)
        self.highlights.write_bytes(OLD.split(b"\n\n", 1)[1].split(b"\n## All changes", 1)[0])
        self.staged = self.root / "staged"
        self.staged.mkdir()
        self.assets(publish.REQUIRED | publish.desktop_assets(TAG))

    def git(self, *args):
        subprocess.run(("git", *args), cwd=self.root, check=True, capture_output=True)

    def commit(self, title):
        self.git("commit", "--quiet", "--allow-empty", "-m", title)

    def assets(self, names):
        for file in self.staged.iterdir():
            file.unlink()
        for name in names:
            (self.staged / name).touch()

    def script(self, mode, tag, *args):
        return subprocess.run((sys.executable, ROOT / "release/notes.py", mode, tag, "owner/repo", *args),
                              cwd=self.root, capture_output=True)

    def build(self, tag=TAG):
        return self.script("build", tag, self.staged)

    def convert(self, old=OLD, tag=TAG):
        notes = self.root / "old.md"
        assets = self.root / "names.txt"
        notes.write_bytes(old)
        assets.write_text("\n".join(sorted(file.name for file in self.staged.iterdir())) + "\n", encoding="utf-8")
        return self.script("convert", tag, notes, assets)

    def success(self, result):
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertEqual(result.stderr, b"")
        return result.stdout

    def failure(self, result, reason):
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(reason, result.stderr)
        self.assertEqual(result.stdout, b"")

    def test_build_and_convert_write_the_same_complete_notes(self):
        self.assertEqual(self.success(self.build()), NEW)
        self.assertEqual(self.success(self.convert()), NEW)
        self.assertEqual(self.success(self.convert(NEW)), NEW)
        prefix, rest = NEW.split(b"## Highlights", 1)
        self.assertFalse(any(line.startswith(b"- ") for line in prefix.splitlines()))
        self.assertIn(b"/blob/v0.9.1/README.md#standalone-cli", prefix)
        self.assertIn(b"\n### Standalone CLI\n", (ROOT / "README.md").read_bytes())
        restored = b"## Highlights" + rest.replace(b"<details><summary>2 changes since v0.9.0</summary>\n\n", b"")
        self.assertEqual(restored.removesuffix(b"\n</details>\n"), OLD)

    def test_conversion_keeps_existing_line_ends_and_later_sections(self):
        self.assets(set())
        old = OLD.replace(b"\n", b"\r\n") + b"\r\n## Other notes\r\n\r\nNo final newline"
        converted = self.success(self.convert(old))
        self.assertIn(b"\r\n</details>\r\n\r\n## Other notes\r\n", converted)
        self.assertEqual(self.success(self.convert(converted)), converted)
        self.assertEqual(converted.replace(b"<details><summary>2 changes since v0.9.0</summary>\r\n\r\n", b"")
                         .replace(b"\r\n</details>\r\n\r\n", b""), old)

    def test_build_without_highlights_does_not_collapse_the_list(self):
        self.highlights.unlink()
        prefix = NEW.split(b"## Highlights", 1)[0]
        changes = OLD.split(b"## All changes\n\n", 1)[1]
        self.assertEqual(self.success(self.build()), prefix + changes)

    def test_cli_only_build_and_conversion_do_not_add_downloads(self):
        self.assets({"collab-x86_64-unknown-linux-gnu.tar.gz"})
        expected = b"## Highlights" + NEW.split(b"## Highlights", 1)[1]
        self.assertEqual(self.success(self.build()), expected)
        self.assertEqual(self.success(self.convert()), expected)
        self.assertEqual(self.success(self.convert(b"Old notes\r\nNo change list")), b"Old notes\r\nNo change list")

    def test_first_release_keeps_its_original_note(self):
        self.assets(set())
        self.assertEqual(self.success(self.build(PREV)), b"The first release of Collab.\n")

    def test_missing_package_or_tag_has_an_error_and_no_output(self):
        (self.staged / publish.DEB).unlink()
        self.failure(self.build(), publish.DEB.encode())
        self.failure(self.convert(), publish.DEB.encode())
        self.failure(self.convert(tag="v9.9.9"), b"not in the local Git history")

    def test_only_new_commit_titles_can_escape_detail_tags(self):
        self.commit("Close </details> early")
        self.git("tag", "--force", TAG)
        new = NEW.replace(b"2 changes", b"3 changes").replace(b"\n\n</details>", b"\n- Close &lt;/details> early\n\n</details>")
        self.assertEqual(self.success(self.build()), new)
        self.failure(self.convert(OLD + b"- Close </details> early\n"), b"contains a details or summary tag")
