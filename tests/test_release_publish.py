"""Test the release command without using GitHub credentials or a signing key."""

import contextlib
import hashlib
import io
import json
from pathlib import Path
import subprocess
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from release import publish


TAG = "v0.7.2"
COMMIT = "a" * 40
PUBLIC = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3"
SIGNATURE = (f"untrusted comment: fixture\nRUQA\ntrusted comment: collab-update-v1 stoolap/collab {TAG}\nfixture\n").encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


class FakeTools:
    def __init__(self):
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

    def check_output(self, args, **kwargs):
        self.calls.append(args)
        match args[:2]:
            case ("git", "ls-remote"):
                ref = f"refs/tags/{TAG}"
                return f"{'b' * 40}\t{ref}\n{self.tag_commit}\t{ref}^{{}}\n"
            case ("git", "show"):
                return PUBLIC
            case ("gh", "release"):
                assert args[2] == "view"
                return json.dumps({"tagName": TAG, "databaseId": 21, "isDraft": self.is_draft, "isPrerelease": False})
            case ("gh", "api"):
                assert args[-1] == "repos/stoolap/collab/releases/21/assets"
                return json.dumps([[{"name": name, "digest": f"sha256:{digest(body)}", "state": "uploaded", "id": i}
                                    for i, (name, body) in enumerate(self.files.items())]])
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
                        assert self.is_draft and publish.SIGNATURE not in self.files
                        self.files[publish.SIGNATURE] = args[4].read_bytes()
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
                args[args.index("-x") + 1].write_bytes(SIGNATURE)
            case ("minisign", "-V"):
                assert args[args.index("-P") + 1] == PUBLIC
                return SimpleNamespace(returncode=0 if self.verify_ok else 1)
            case _:
                raise AssertionError(args)
        return SimpleNamespace(returncode=0)


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.tools = FakeTools()
        self.enterContext(patch.object(subprocess, "check_output", self.tools.check_output))
        self.enterContext(patch.object(subprocess, "run", self.tools.run))

    def sign_and_publish(self, confirmation=lambda _: "y"):
        with patch("builtins.input", confirmation), contextlib.redirect_stdout(io.StringIO()):
            publish.publish(TAG, COMMIT, Path("/unused/test-key"))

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
        with self.assertRaisesRegex(ValueError, "six release archives"):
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

    def test_checks_assets_and_tag_again_before_publishing(self):
        def change_asset(_):
            self.tools.files[min(publish.ARCHIVES)] = b"different"
            return "y"

        with self.assertRaisesRegex(ValueError, "changed before publication"):
            self.sign_and_publish(change_asset)

        def change_tag(_):
            self.tools.tag_commit = "c" * 40
            return "y"

        # Restore the original archives, while keeping the uploaded signature.
        self.tools.files[min(publish.ARCHIVES)] = min(publish.ARCHIVES).encode()
        with self.assertRaisesRegex(ValueError, "does not point"):
            self.sign_and_publish(change_tag)
        self.assertFalse(self.commands("gh", "release", "edit"))
