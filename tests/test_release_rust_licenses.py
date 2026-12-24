"""Test the Rust licence notices that each release archive carries."""

from pathlib import Path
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

    def meta(self):
        return {"packages": self.packages, "resolve": {"root": "collab", "nodes": self.nodes}}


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
        self.fake.add("bare")
        with self.assertRaisesRegex(SystemExit, "no licence file for bare 1.0.0"):
            rust_licenses.render(self.fake.meta())
        (self.extra / "bare").mkdir()
        (self.extra / "bare" / "LICENSE").write_text("kept MIT\n")
        self.assertIn("bare 1.0.0 · MIT\n\nkept MIT", rust_licenses.render(self.fake.meta()))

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


if __name__ == "__main__":
    unittest.main()
