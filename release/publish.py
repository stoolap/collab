"""Sign and publish a collab release draft from the maintainer's terminal."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


REPO = "stoolap/collab"
REMOTE = f"https://github.com/{REPO}.git"
ROOT = Path(__file__).resolve().parent.parent
KEY_PATH = "release/update-keys"
SUMS = "SHA256SUMS"
SIGNATURE = f"{SUMS}.minisig"
ARCHIVES = {
    f"collab-{arch}-{os_name}{ext}"
    for arch in ("aarch64", "x86_64")
    for os_name, ext in (("unknown-linux-gnu", ".tar.gz"), ("apple-darwin", ".tar.gz"), ("pc-windows-msvc", ".zip"))
}
REQUIRED = ARCHIVES | {SUMS}


def keys(text):
    test_material = base64.b64decode((ROOT / "tests/fixtures/update-test.pub").read_text().strip())[10:]
    values = []
    for line in map(str.strip, text.splitlines()):
        if not line or line.startswith("#"):
            continue
        raw = base64.b64decode(line, validate=True)
        if len(raw) != 42 or raw[:2] != b"Ed" or base64.b64encode(raw).decode() != line:
            raise ValueError(f"Invalid Minisign Ed25519 public key in {KEY_PATH}.")
        if raw[10:] == test_material:
            raise ValueError(f"Test public key in {KEY_PATH} cannot sign a release.")
        values.append(line)
    if not values:
        raise ValueError(f"Add the release public key to {KEY_PATH} before tagging a release.")
    return values


def read(*args):
    return subprocess.check_output(args, text=True, stdin=subprocess.DEVNULL)


def run(*args):
    subprocess.run(args, check=True, stdin=subprocess.DEVNULL)


def release(*args):
    return ("gh", "release", *args, "--repo", f"github.com/{REPO}")


def check_tag(tag, expected):
    ref = f"refs/tags/{tag}"
    refs = dict(line.split()[::-1] for line in read("git", "ls-remote", REMOTE, ref, f"{ref}^{{}}").splitlines())
    if ref not in refs or refs.get(f"{ref}^{{}}", refs[ref]) != expected:
        raise ValueError(f"Remote tag {tag} does not point to {expected}.")


def draft(tag):
    info = json.loads(read(*release("view", tag, "--json", "databaseId,isDraft,isPrerelease,tagName")))
    if info["tagName"] != tag or not info["isDraft"] or info["isPrerelease"]:
        raise ValueError(f"{tag} is not a stable draft. Do not change a published release.")
    release_id = info["databaseId"]
    pages = json.loads(read("gh", "api", "--hostname", "github.com", "--paginate", "--slurp", f"repos/{REPO}/releases/{release_id}/assets"))
    assets = {}
    for page in pages:
        for asset in page:
            name, digest = asset["name"], asset.get("digest")
            if name in assets or asset["state"] != "uploaded" or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest or ""):
                raise ValueError(f"Draft {tag} has a duplicate asset or an asset without a SHA-256 digest.")
            assets[name] = (asset["id"], digest.removeprefix("sha256:"))
    if not REQUIRED <= assets.keys() or assets.keys() - REQUIRED - {SIGNATURE}:
        raise ValueError(f"Draft {tag} must contain exactly the six release archives and {SUMS}, with at most one signature.")
    return release_id, assets


def hash_file(path):
    sha = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def verify_signature(work, public_keys, comment):
    sig = work / SIGNATURE
    with sig.open("rb") as file:
        data = file.read(4097)
    lines = data.splitlines()
    if (len(data) > 4096 or len(lines) != 4 or not base64.b64decode(lines[1], validate=True).startswith(b"ED")
            or lines[2] != f"trusted comment: {comment}".encode()):
        raise ValueError(f"{SIGNATURE} is not a prehashed Ed25519 signature for this release.")
    if not any(subprocess.run(["minisign", "-V", "-Q", "-P", key, "-m", work / SUMS, "-x", sig],
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0 for key in public_keys):
        raise ValueError(f"{SIGNATURE} does not match the public keys in the tagged commit. Leave the draft unpublished.")


def publish(tag, expected, secret):
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag) or not re.fullmatch(r"[0-9a-f]{40}", expected):
        raise ValueError("Use a vX.Y.Z tag and its full 40-character commit ID.")
    check_tag(tag, expected)
    run("git", "fetch", "--no-tags", REMOTE, "refs/heads/main")
    try:
        run("git", "merge-base", "--is-ancestor", expected, "FETCH_HEAD")
    except subprocess.CalledProcessError as error:
        raise ValueError(f"Commit {expected} is not on the remote main branch.") from error
    public_keys = keys(read("git", "show", f"{expected}:{KEY_PATH}"))
    release_id, assets = draft(tag)

    with tempfile.TemporaryDirectory(prefix="collab-release-") as temp:
        work = Path(temp)
        patterns = [arg for name in sorted(assets) for arg in ("--pattern", name)]
        run(*release("download", tag, "--dir", work, *patterns))
        hashes = {name: hash_file(work / name) for name in assets}
        if any(hashes[name] != asset[1] for name, asset in assets.items()):
            raise ValueError("Draft asset digests changed during download. Try again after checking the draft.")
        with (work / SUMS).open("rb") as file:
            lines = sorted(file.read(4097).splitlines(keepends=True))
        if lines != sorted(f"{hashes[name]}  {name}\n".encode() for name in ARCHIVES):
            raise ValueError(f"{SUMS} does not match the six downloaded archives.")

        comment = f"collab-update-v1 {REPO} {tag}"
        if SIGNATURE not in assets:
            # Only Minisign reads the password, from the maintainer's terminal.
            subprocess.run(["minisign", "-S", "-s", secret, "-m", work / SUMS, "-x", work / SIGNATURE, "-t", comment], check=True)
            verify_signature(work, public_keys, comment)
            if draft(tag) != (release_id, assets):
                raise ValueError("The draft changed before signature upload. Nothing was uploaded.")
            run(*release("upload", tag, work / SIGNATURE))
        else:
            verify_signature(work, public_keys, comment)

        if input(f"Publish signed {tag} ({expected}) as latest? [y/N] ").strip().lower() != "y":
            print(f"{tag} remains a signed draft. Run the same command to continue later.")
            return
        check_tag(tag, expected)
        current_id, current_assets = draft(tag)
        expected_hashes = {**hashes, SIGNATURE: hash_file(work / SIGNATURE)}
        if (current_id != release_id or any(current_assets.get(name) != asset for name, asset in assets.items())
                or {name: asset[1] for name, asset in current_assets.items()} != expected_hashes):
            raise ValueError("The draft changed before publication. It was not published.")
        run(*release("edit", tag, "--draft=false", "--latest", "--verify-tag"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("check-keys", help="Check the embedded public keys before a release build.")
    signer = sub.add_parser("publish", help="Sign the draft, then ask whether to publish it.")
    signer.add_argument("tag")
    signer.add_argument("expected_commit")
    signer.add_argument("--key", type=Path, default=Path.home() / ".minisign/minisign.key")
    args = parser.parse_args()
    if args.command == "check-keys":
        keys((ROOT / KEY_PATH).read_text())
    else:
        if not os.isatty(sys.stdin.fileno()):
            raise ValueError("Run this command in your own terminal, not in CI or through collab.")
        if not shutil.which("minisign"):
            raise ValueError("Install Minisign (on Debian or Ubuntu: `sudo apt install minisign`), then run this command again.")
        publish(args.tag, args.expected_commit, args.key.expanduser().resolve())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, EOFError, subprocess.CalledProcessError) as error:
        sys.exit(f"Release stopped: {error}")
