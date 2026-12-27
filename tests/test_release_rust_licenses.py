"""Test the Rust licence notices that each release archive carries."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from release import rust_licenses


TARGETS = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
]
DESKTOP_TARGETS = [
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
]


def dep(pkg, *kinds):
    return {"pkg": pkg, "dep_kinds": [{"kind": k, "target": None} for k in kinds]}


class Fake:
    """A fake `cargo metadata` reply with a package directory per crate."""

    def __init__(self, base):
        self.base = Path(base)
        self.packages, self.nodes = [], []

    def add(self, name, deps=(), files=(), kind="lib", license="MIT"):
        directory = self.base / name
        directory.mkdir()
        for f in files:
            (directory / f).write_text(f"{f} of {name}\n")
        (directory / "src.rs").write_text("")
        self.packages.append({
            "id": name, "name": name, "version": "1.0.0", "license": license,
            "manifest_path": str(directory / "Cargo.toml"), "targets": [{"kind": [kind]}],
        })
        self.nodes.append({"id": name, "deps": list(deps)})

    def meta(self, root="collab"):
        return {"packages": self.packages, "resolve": {"root": root, "nodes": self.nodes}}


class RenderTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.fake = Fake(tmp.name)
        extra = Path(tmp.name) / "extra"
        (extra / "rust-std").mkdir(parents=True)
        (extra / "rust-std" / "LICENSE-MIT").write_text("std MIT\n")
        patcher = patch.object(rust_licenses, "EXTRA", extra)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.extra = extra

    def test_only_linked_crates_with_all_their_notices(self):
        f = self.fake
        f.add("collab", [dep("dual", None), dep("tool", "dev"), dep("gen", "build"), dep("derive", None)], ["LICENSE"])
        f.add("dual", [dep("deep", None)], ["LICENSE-MIT", "LICENSE-APACHE", "README.md"], license="MIT OR Apache-2.0")
        f.add("deep", files=["COPYING", "NOTICE"])
        f.add("tool", files=["LICENSE"])
        f.add("gen", files=["LICENSE"])
        f.add("derive", files=["LICENSE"], kind="proc-macro")
        out = rust_licenses.render(f.meta())
        titles = [part.split("\n", 1)[0] for part in out.split(rust_licenses.RULE)]
        self.assertEqual(titles, ["Rust standard library · MIT OR Apache-2.0", "deep 1.0.0 · MIT", "dual 1.0.0 · MIT OR Apache-2.0"])
        for text in ["std MIT", "COPYING of deep", "NOTICE of deep", "LICENSE-MIT of dual", "LICENSE-APACHE of dual"]:
            self.assertIn(text, out)
        self.assertNotIn("README.md", out)
        self.assertNotIn("of collab", out)

    def test_crate_without_a_licence_file_takes_the_kept_one_or_fails(self):
        self.fake.add("collab", [dep("bare", None)])
        self.fake.add("bare", files=["LICENSE"])
        (self.fake.base / "bare" / "LICENSE").write_text("\n")
        with self.assertRaisesRegex(SystemExit, "no licence file for bare 1.0.0"):
            rust_licenses.render(self.fake.meta())
        (self.extra / "bare").mkdir()
        (self.extra / "bare" / "LICENSE").write_text("kept MIT\n")
        self.assertIn("bare 1.0.0 · MIT\n\nkept MIT", rust_licenses.render(self.fake.meta()))

    def test_kept_notice_does_not_replace_the_licence_text(self):
        self.fake.add("collab", [dep("bare", None)])
        self.fake.add("bare")
        kept = self.extra / "bare"
        kept.mkdir()
        (kept / "NOTICE").write_text("source address\n")
        (kept / "LICENSE").write_text("\n")
        with self.assertRaisesRegex(SystemExit, "no licence file for bare 1.0.0"):
            rust_licenses.render(self.fake.meta())
        (kept / "LICENSE").write_text("kept MIT\n")
        self.assertIn("bare 1.0.0 · MIT\n\nkept MIT\n\nsource address", rust_licenses.render(self.fake.meta()))

    def test_desktop_and_cli_notices_have_one_entry_per_linked_package(self):
        f = self.fake
        f.add("desktop", [dep("shared", None), dep("desktop-only", None)])
        f.add("collab", [dep("shared", None), dep("cli-only", None)])
        for name in ("shared", "desktop-only", "cli-only"):
            f.add(name, files=["LICENSE"])
        out = rust_licenses.render(f.meta("desktop"), f.meta())
        titles = [part.split("\n", 1)[0] for part in out.rstrip().split(rust_licenses.RULE)]
        self.assertEqual(titles, ["Rust standard library · MIT OR Apache-2.0",
                                  "cli-only 1.0.0 · MIT", "desktop-only 1.0.0 · MIT", "shared 1.0.0 · MIT"])
        self.assertNotIn(str(f.base), out)

    def test_metadata_resolves_with_the_release_features(self):
        with patch.object(rust_licenses.subprocess, "check_output", return_value=b"{}") as run:
            rust_licenses.metadata("x86_64-pc-windows-msvc")
        args = run.call_args.args[0]
        self.assertEqual(args[args.index("--features") + 1], "embedded-web")
        self.assertEqual(args[args.index("--filter-platform") + 1], "x86_64-pc-windows-msvc")
        self.assertIn("--locked", args)
        for name in ("build-packages.yml", "build-windows.yml"):
            workflow = (rust_licenses.ROOT / ".github/workflows" / name).read_text()
            self.assertIn(f"--features {rust_licenses.FEATURES}\n", workflow)


class RepositoryTest(unittest.TestCase):
    """The real lock file: every release target has a notice for every linked crate."""

    def test_every_release_target(self):
        for target in TARGETS:
            with self.subTest(target=target):
                out = rust_licenses.render(rust_licenses.metadata(target))
                self.assertTrue(out.startswith("Rust standard library · "))
                for name in ["tern-sdk 0.2.0 · MIT", "stoolap ", "ratatui "]:
                    self.assertIn("\n" + name, out)
                self.assertIn("Copyright (c) 2026 Stencil Labs, Inc.", out)
                self.assertIn("Copyright (c) The Rust Project Contributors", out)

    def test_each_desktop_release_target(self):
        for target in DESKTOP_TARGETS:
            with self.subTest(target=target), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "rust-licenses.txt"
                subprocess.run([sys.executable, rust_licenses.ROOT / "release/rust_licenses.py",
                                "--desktop", target, "--output", path], check=True)
                out = path.read_bytes().decode("utf-8")
                self.assertIn("\ntauri ", out)
                self.assertIn("\ntern-sdk ", out)
                self.assertEqual(out.count("\nserde "), 1)
                self.assertNotIn("\nportable-pty ", out)
                self.assertNotIn(str(Path.home()), out)
                self.assertIn("https://crates.io/api/v1/crates/selectors/0.38.0/download", out)
                self.assertEqual("\ngtk " in out, target.endswith("linux-gnu"))
                self.assertEqual("\nwebview2-com " in out, target.endswith("windows-msvc"))

    def test_a_desktop_build_with_the_terminal_tab(self):
        for target in (t for t in DESKTOP_TARGETS if "windows" not in t):
            with self.subTest(target=target):
                out = rust_licenses.desktop_notices(target, ["trial-console"])
                for name in ["tauri ", "filedescriptor ", "portable-pty "]:
                    self.assertIn("\n" + name, out)


if __name__ == "__main__":
    unittest.main()
