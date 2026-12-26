"""Test the release command without using GitHub credentials or a signing key."""

import contextlib
import hashlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from release import publish


TAG = "v0.7.2"
COMMIT = "a" * 40
PUBLIC = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3"
DESKTOP_TAG = "v0.9.0"


def digest(data):
    return hashlib.sha256(data).hexdigest()


class FakeTools:
    def __init__(self):
        self.tag = TAG
        self.files = {name: name.encode() for name in sorted(publish.ARCHIVES)}
        self.files[publish.SUMS] = "".join(f"{digest(body)}  {name}\n" for name, body in self.files.items()).encode()
        self.calls = []
        self.tag_commit = COMMIT
        self.is_main = True
        self.is_draft = True
        self.download_override = {}
        self.sign_ok = True
        self.verify_ok = True
        self.lose_upload_reply = False

    def add_desktop(self, *, finalized):
        self.tag = DESKTOP_TAG
        for name in publish.desktop_assets(self.tag):
            self.files[name] = name.encode()
        for name in publish.update_targets(self.tag).values():
            self.files[f"{name}.sig"] = b"fixture signature"
        name = publish.DEB
        self.files[publish.DEB_SUMS] = f"{digest(self.files[name])}  {name}\n".encode()
        if finalized:
            self.files[publish.MANIFEST] = (json.dumps({
                "version": self.tag[1:], "platforms": {
                    target: {"url": f"https://github.com/stoolap/collab/releases/download/{self.tag}/{name}",
                             "signature": "fixture signature"}
                    for target, name in publish.update_targets(self.tag).items()
                }
            }, indent=2) + "\n").encode()

    def check_output(self, args, **kwargs):
        self.calls.append(args)
        match args[:2]:
            case ("git", "ls-remote"):
                ref = f"refs/tags/{self.tag}"
                return f"{'b' * 40}\t{ref}\n{self.tag_commit}\t{ref}^{{}}\n"
            case ("git", "show"):
                if args[-1].endswith("desktop/updater.conf.json"):
                    return json.dumps({"plugins": {"updater": {"pubkey": "fixture", "endpoints": [
                        "https://github.com/stoolap/collab/releases/latest/download/latest.json"
                    ]}}})
                return PUBLIC
            case ("gh", "release"):
                assert args[2] == "view"
                return json.dumps({"tagName": self.tag, "databaseId": 21, "isDraft": self.is_draft, "isPrerelease": False})
            case ("gh", "api"):
                assert args[-1] == "repos/stoolap/collab/releases/21/assets"
                return json.dumps([[{"name": name, "digest": f"sha256:{digest(body)}", "state": "uploaded", "id": i}
                                    for i, (name, body) in enumerate(self.files.items())]])
            case ("dpkg-deb", "-f"):
                return {"Package": "collab-desktop", "Version": self.tag[1:], "Architecture": "amd64"}[args[-1]]
        raise AssertionError(args)

    def run(self, args, **kwargs):
        self.calls.append(tuple(args))
        match tuple(args[:2]):
            case ("git", "fetch"):
                assert args[-1] == "refs/heads/main"
            case ("git", "merge-base"):
                if not self.is_main:
                    raise subprocess.CalledProcessError(1, args)
            case ("gh", "release"):
                match args[2]:
                    case "download":
                        folder = args[args.index("--dir") + 1]
                        for name, body in self.files.items():
                            (folder / name).write_bytes(self.download_override.get(name, body))
                    case "upload":
                        assert self.is_draft and "--clobber" not in args
                        for path in args[4:args.index("--repo")]:
                            assert path.name not in self.files
                            self.files[path.name] = path.read_bytes()
                        if self.lose_upload_reply:
                            raise subprocess.CalledProcessError(1, args)
                    case "edit":
                        assert self.is_draft and publish.SIGNATURE in self.files and "--latest" in args
                        self.is_draft = False
                    case _:
                        raise AssertionError(args)
            case ("minisign", "-S"):
                # No password in arguments and no redirected input for Minisign.
                assert kwargs == {"check": True} and args[3] == Path("/unused/test-key")
                if not self.sign_ok:
                    raise subprocess.CalledProcessError(1, args)
                comment = args[args.index("-t") + 1]
                args[args.index("-x") + 1].write_bytes(
                    f"untrusted comment: fixture\nRUQA\ntrusted comment: {comment}\nfixture\n".encode())
            case ("minisign", "-V"):
                assert args[args.index("-P") + 1] == PUBLIC
                return SimpleNamespace(returncode=0 if self.verify_ok else 1)
            case ("node", entry):
                assert entry.name == "verify-update.mjs" and args[-2] == self.tag[1:]
                if not self.verify_ok:
                    raise subprocess.CalledProcessError(1, args)
            case _:
                raise AssertionError(args)
        return SimpleNamespace(returncode=0)


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.tools = FakeTools()
        self.enterContext(patch.object(subprocess, "check_output", self.tools.check_output))
        self.enterContext(patch.object(subprocess, "run", self.tools.run))

    def sign_and_publish(self, confirmation=lambda _: "y"):
        with patch("builtins.input", confirmation), contextlib.redirect_stdout(io.StringIO()) as output:
            publish.publish(self.tools.tag, COMMIT, Path("/unused/test-key"))
        return output.getvalue()

    def commands(self, *prefix):
        return [call for call in self.tools.calls if call[:len(prefix)] == prefix]

    def test_key_preflight_rejects_empty_invalid_and_test_keys(self):
        fixture = (publish.ROOT / "tests/fixtures/update-test.pub").read_text()
        for text in ("", "# no key", "short", fixture):
            with self.subTest(text=text), self.assertRaises(ValueError):
                publish.keys(text)
        self.assertEqual(publish.keys(f"# release key\n\n{PUBLIC}\n"), [PUBLIC])

    def test_refuses_wrong_tag_commit_and_commit_not_on_main(self):
        self.tools.tag_commit = "c" * 40
        with self.assertRaisesRegex(ValueError, "does not point"):
            self.sign_and_publish()
        self.tools.tag_commit, self.tools.is_main = COMMIT, False
        with self.assertRaisesRegex(ValueError, "not on the remote main"):
            self.sign_and_publish()
        self.assertFalse(self.commands("minisign"))

    def test_refuses_published_release_and_missing_archive(self):
        self.tools.is_draft = False
        with self.assertRaisesRegex(ValueError, "not a stable draft"):
            self.sign_and_publish()
        self.tools.is_draft = True
        del self.tools.files[min(publish.ARCHIVES)]
        with self.assertRaisesRegex(ValueError, "missing"):
            self.sign_and_publish()
        self.assertFalse(self.commands("gh", "release", "download"))

    def test_rehashes_archives_and_checks_remote_assets(self):
        name = min(publish.ARCHIVES)
        self.tools.download_override[name] = b"different download"
        with self.assertRaisesRegex(ValueError, "digests changed during download"):
            self.sign_and_publish()
        self.tools.download_override.clear()
        self.tools.files[name] = b"replaced with a different digest"
        with self.assertRaisesRegex(ValueError, "does not match the six downloaded archives"):
            self.sign_and_publish()
        self.assertFalse(self.commands("minisign"))

    def test_a_failed_signature_does_not_upload_or_publish(self):
        self.tools.sign_ok = False
        with self.assertRaises(subprocess.CalledProcessError):
            self.sign_and_publish()
        self.tools.sign_ok, self.tools.verify_ok = True, False
        with self.assertRaisesRegex(ValueError, "does not match the public keys"):
            self.sign_and_publish()
        self.assertFalse(self.commands("gh", "release", "upload"))
        self.assertFalse(self.commands("gh", "release", "edit"))

    def test_resumes_after_user_defers_or_upload_reply_is_lost(self):
        self.tools.lose_upload_reply = True
        with self.assertRaises(subprocess.CalledProcessError):
            self.sign_and_publish()
        self.tools.lose_upload_reply = False
        self.sign_and_publish(lambda _: "n")
        self.assertTrue(self.tools.is_draft)
        self.sign_and_publish()
        self.assertFalse(self.tools.is_draft)
        self.assertEqual(len(self.commands("minisign", "-S")), 1)
        self.assertEqual(len(self.commands("gh", "release", "upload")), 1)
        self.assertEqual(len(self.commands("gh", "release", "edit")), 1)

    def test_names_the_site_version_to_change_only_after_a_newer_release_is_public(self):
        with patch.object(publish, "site_version", return_value="0.7.1"):
            self.assertNotIn(publish.SITE_CONFIG, self.sign_and_publish(lambda _: "n"))
            output = self.sign_and_publish()
        self.assertFalse(self.tools.is_draft)
        self.assertIn("In docs/_config.yml, change collab_version from '0.7.1' to '0.7.2'.\n", output)
        self.assertIn("remove the release marks in docs/ that have after 0.7.1.\n", output)
        self.assertTrue(output.endswith("after you push that commit to main.\n"))

        self.tools.is_draft = True
        with patch.object(publish, "site_version", return_value="0.7.2"):
            self.assertEqual(self.sign_and_publish(), "")

    def test_reads_the_site_version_before_it_signs(self):
        self.assertRegex(publish.site_version(), r"^\d+\.\d+\.\d+$")
        with tempfile.TemporaryDirectory() as temp:
            config = Path(temp) / "_config.yml"
            with patch.object(publish, "SITE_CONFIG", config):
                for text in ("title: Collab\n", *(f"collab_version: '{value}'\n" for value in ("oops", "0.9", "v0.9.0", "0.9.0\n", ""))):
                    config.write_text(text)
                    with self.subTest(text=text), self.assertRaisesRegex(ValueError, "Set collab_version"):
                        self.sign_and_publish()
        self.assertFalse(self.tools.calls)

    def test_checks_assets_and_tag_again_before_publishing(self):
        def change_asset(_):
            self.tools.files[min(publish.ARCHIVES)] = b"different"
            return "y"

        with self.assertRaisesRegex(ValueError, "draft changed"):
            self.sign_and_publish(change_asset)

        def change_tag(_):
            self.tools.tag_commit = "c" * 40
            return "y"

        # Restore the original archives, while keeping the uploaded signature.
        self.tools.files[min(publish.ARCHIVES)] = min(publish.ARCHIVES).encode()
        with self.assertRaisesRegex(ValueError, "does not point"):
            self.sign_and_publish(change_tag)
        self.assertFalse(self.commands("gh", "release", "edit"))

    def test_desktop_draft_refuses_missing_extra_or_wrong_version(self):
        self.tools.add_desktop(finalized=True)
        files = self.tools.files.copy()
        name = publish.update_targets(DESKTOP_TAG)["windows-aarch64"]
        del self.tools.files[f"{name}.sig"]
        with self.assertRaisesRegex(ValueError, "missing.*arm64.*sig"):
            self.sign_and_publish()
        self.tools.files = files | {"unsigned.exe": b"extra"}
        with self.assertRaisesRegex(ValueError, "unexpected.*unsigned.exe"):
            self.sign_and_publish()
        self.tools.files = files | {publish.MANIFEST: files[publish.MANIFEST].replace(b"0.9.0", b"0.9.1")}
        with self.assertRaisesRegex(ValueError, "does not match the tag"):
            self.sign_and_publish()
        self.assertFalse(self.commands("minisign"))
        self.tools.files = files
        self.sign_and_publish()
        self.assertIn(publish.DEB_SIGNATURE, self.tools.files)
        self.assertIn(publish.SIGNATURE, self.tools.files)
        self.assertFalse(self.tools.is_draft)

    def test_desktop_manifest_is_uploaded_only_after_confirmation(self):
        self.tools.add_desktop(finalized=False)
        self.sign_and_publish(lambda _: "n")
        self.assertNotIn(publish.MANIFEST, self.tools.files)
        self.sign_and_publish()
        *_, last = self.commands("gh", "release", "upload")
        self.assertEqual(last[4].name, publish.MANIFEST)
        self.assertFalse(self.tools.is_draft)

    def test_publish_rejects_changed_windows_asset_and_wrong_updater_signature(self):
        self.tools.add_desktop(finalized=False)
        name = publish.update_targets(DESKTOP_TAG)["windows-aarch64"]
        self.tools.download_override[name] = b"different installer"
        with self.assertRaisesRegex(ValueError, "digests changed"):
            self.sign_and_publish()
        self.tools.download_override.clear()
        self.tools.verify_ok = False
        with self.assertRaises(subprocess.CalledProcessError):
            self.sign_and_publish()
        self.assertFalse(self.commands("gh", "release", "upload"))

    def test_publish_resumes_after_the_manifest_upload_reply_is_lost(self):
        self.tools.add_desktop(finalized=False)
        self.sign_and_publish(lambda _: "n")
        self.tools.lose_upload_reply = True
        with self.assertRaises(subprocess.CalledProcessError):
            self.sign_and_publish()
        self.assertIn(publish.MANIFEST, self.tools.files)
        self.tools.lose_upload_reply = False
        self.sign_and_publish()
        self.assertEqual(len(self.commands("gh", "release", "upload")), 2)
        self.assertFalse(self.tools.is_draft)

    def test_rejects_tag_for_a_different_build_version(self):
        with self.assertRaisesRegex(ValueError, r"Cargo\.toml does not match v0\.0\.0"):
            publish.check_version("v0.0.0")

    def test_stage_verifies_exactly_the_draft_assets_without_a_manifest(self):
        self.tools.add_desktop(finalized=False)
        with (tempfile.TemporaryDirectory() as temp, patch.object(publish, "check_version"),
              patch.object(publish, "checked_config", side_effect=lambda config: config)):
            base = Path(temp)
            cli, desktop, output = (base / name for name in ("cli", "desktop", "out"))
            cli.mkdir()
            desktop.mkdir()
            for name in publish.ARCHIVES:
                (cli / name).write_bytes(self.tools.files[name])
            for name in publish.desktop_assets(DESKTOP_TAG):
                (desktop / name).write_bytes(self.tools.files[name])
            self.tools.verify_ok = False
            with self.assertRaises(subprocess.CalledProcessError):
                publish.stage(DESKTOP_TAG, cli, desktop, output)
            self.assertFalse(output.exists())
            self.tools.verify_ok = True
            publish.stage(DESKTOP_TAG, cli, desktop, output)
            self.assertEqual((output / publish.SUMS).read_bytes().splitlines(),
                             sorted(self.tools.files[publish.SUMS].splitlines(), key=lambda line: (line.endswith(b".zip"), line[66:])))
            self.assertEqual({path.name for path in output.iterdir()},
                             publish.REQUIRED | publish.desktop_assets(DESKTOP_TAG))
        self.assertFalse(self.commands("gh"))
