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
SITE_CONFIG = "docs/_config.yml"
SUMS = "SHA256SUMS"
SIGNATURE = f"{SUMS}.minisig"
DEB = "collab-desktop-x86_64-unknown-linux-gnu.deb"
DEB_SUMS = f"{DEB}.sha256"
DEB_SIGNATURE = f"{DEB_SUMS}.minisig"
MAC_UPDATE = "Collab.app.tar.gz"
MANIFEST = "latest.json"
VERSION_PATTERN = r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}"
TAG_PATTERN = f"v{VERSION_PATTERN}"
ARCHIVES = {
    f"collab-{arch}-{os_name}{ext}"
    for arch in ("aarch64", "x86_64")
    for os_name, ext in (("unknown-linux-gnu", ".tar.gz"), ("apple-darwin", ".tar.gz"), ("pc-windows-msvc", ".zip"))
}
REQUIRED = ARCHIVES | {SUMS}


def version(tag):
    if not re.fullmatch(TAG_PATTERN, tag):
        raise ValueError("Use a vX.Y.Z tag.")
    return tag[1:]


def includes_desktop(tag):
    return tuple(map(int, version(tag).split("."))) >= (0, 9, 0)


def update_targets(tag):
    number = version(tag)
    return {
        "darwin-aarch64": MAC_UPDATE,
        "windows-aarch64": f"Collab_{number}_arm64-setup.exe",
        "windows-x86_64": f"Collab_{number}_x64-setup.exe",
    }


def mac_installer(tag):
    return f"Collab_{version(tag)}_aarch64.dmg"


def desktop_assets(tag):
    return {DEB, DEB_SUMS, mac_installer(tag)} | {
        name for file in update_targets(tag).values() for name in (file, f"{file}.sig")
    }


def require_assets(tag, names, required, optional=()):
    names = set(names)
    missing, extra = required - names, names - required - set(optional)
    if missing or extra:
        raise ValueError(f"Assets for {tag}: missing {sorted(missing)}; unexpected {sorted(extra)}.")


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
    return release_id, assets


def hash_file(path):
    sha = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def verify_signature(work, public_keys, comment, record=SUMS):
    sig = work / f"{record}.minisig"
    with sig.open("rb") as file:
        data = file.read(4097)
    lines = data.splitlines()
    if (len(data) > 4096 or len(lines) != 4 or not base64.b64decode(lines[1], validate=True).startswith(b"ED")
            or lines[2] != f"trusted comment: {comment}".encode()):
        raise ValueError(f"{sig.name} is not a prehashed Ed25519 signature for this release.")
    if not any(subprocess.run(["minisign", "-V", "-Q", "-P", key, "-m", work / record, "-x", sig],
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0 for key in public_keys):
        raise ValueError(f"{sig.name} does not match the public keys in the tagged commit. Leave the draft unpublished.")


def verify_sums(work, record, names, hashes):
    with (work / record).open("rb") as file:
        lines = sorted(file.read(4097).splitlines(keepends=True))
    if lines != sorted(f"{hashes[name]}  {name}\n".encode() for name in names):
        expected = "the six downloaded archives" if record == SUMS else "the downloaded Linux package"
        raise ValueError(f"{record} does not match {expected}.")


def download(tag, work, assets):
    patterns = [arg for name in sorted(assets) for arg in ("--pattern", name)]
    run(*release("download", tag, "--dir", work, *patterns))
    return verify_download(work, assets)


def verify_download(work, assets):
    hashes = {name: hash_file(work / name) for name in assets}
    if any(hashes[name] != asset[1] for name, asset in assets.items()):
        raise ValueError("Draft asset digests changed during download. Try again after checking the draft.")
    return hashes


def verify_linux(work, tag, hashes):
    verify_sums(work, DEB_SUMS, {DEB}, hashes)
    for field, expected in (("Package", "collab-desktop"), ("Version", version(tag)), ("Architecture", "amd64")):
        if read("dpkg-deb", "-f", work / DEB, field).strip() != expected:
            raise ValueError(f"{DEB} {field} does not match {expected}.")


def manifest(work, tag, config):
    platforms = {}
    for target, name in update_targets(tag).items():
        run("node", ROOT / "desktop/package/verify-update.mjs", work / name, version(tag), config)
        platforms[target] = {
            "url": f"https://github.com/{REPO}/releases/download/{tag}/{name}",
            "signature": (work / f"{name}.sig").read_text().strip(),
        }
    return {"version": version(tag), "platforms": platforms}


def manifest_text(expected):
    return json.dumps(expected, indent=2) + "\n"


def check_manifest(work, expected):
    if (work / MANIFEST).read_text() != manifest_text(expected):
        raise ValueError(f"{MANIFEST} does not match the tag, assets and updater signatures.")


def committed_config(work, expected):
    config = work / "updater-config.json"
    config.write_text(read("git", "show", f"{expected}:desktop/updater.conf.json"))
    return config


def checked_config(config):
    updater = json.loads(config.read_text())["plugins"]["updater"]
    if not updater["pubkey"] or updater["endpoints"] != [f"https://github.com/{REPO}/releases/latest/download/{MANIFEST}"]:
        raise ValueError("Set the desktop update public key and release endpoint before tagging a release.")
    return config


def check_version(tag):
    import tomllib  # Only the CI staging commands need Python 3.11 or newer.

    for name in ("Cargo.toml", "desktop/Cargo.toml"):
        with (ROOT / name).open("rb") as file:
            if tomllib.load(file)["package"]["version"] != version(tag):
                raise ValueError(f"{name} does not match {tag}.")


def stage(tag, cli, desktop, work):
    check_version(tag)
    expected = desktop_assets(tag)
    require_assets(tag, (path.name for path in cli.iterdir()), ARCHIVES)
    require_assets(tag, (path.name for path in desktop.iterdir()), expected)
    hashes = {name: hash_file(desktop / name) for name in (DEB, DEB_SUMS)}
    verify_linux(desktop, tag, hashes)
    manifest(desktop, tag, checked_config(ROOT / "desktop/updater.conf.json"))
    work.mkdir()
    for directory, names in ((cli, ARCHIVES), (desktop, expected)):
        for name in names:
            shutil.copyfile(directory / name, work / name)
    ordered = sorted(name for name in ARCHIVES if name.endswith(".tar.gz")) + sorted(name for name in ARCHIVES if name.endswith(".zip"))
    (work / SUMS).write_text("".join(f"{hash_file(work / name)}  {name}\n" for name in ordered))


def check_snapshot(tag, expected_id, assets, added):
    release_id, current = draft(tag)
    hashes = {name: asset[1] for name, asset in assets.items()} | added
    if (release_id != expected_id or any(current.get(name) != asset for name, asset in assets.items())
            or {name: asset[1] for name, asset in current.items()} != hashes):
        raise ValueError("The draft changed. Do not publish it.")


def site_version():
    found = re.search(rf"^collab_version: '({VERSION_PATTERN})'$", (ROOT / SITE_CONFIG).read_text(), re.MULTILINE)
    if not found:
        raise ValueError(f"Set collab_version in {SITE_CONFIG} to the published version, for example '0.9.0'.")
    return found[1]


def publish(tag, expected, secret):
    if not re.fullmatch(TAG_PATTERN, tag) or not re.fullmatch(r"[0-9a-f]{40}", expected):
        raise ValueError("Use a vX.Y.Z tag and its full 40-character commit ID.")
    # Read this first: an error after the release is public would look like a failed release.
    site = site_version()
    check_tag(tag, expected)
    run("git", "fetch", "--no-tags", REMOTE, "refs/heads/main")
    try:
        run("git", "merge-base", "--is-ancestor", expected, "FETCH_HEAD")
    except subprocess.CalledProcessError as error:
        raise ValueError(f"Commit {expected} is not on the remote main branch.") from error
    public_keys = keys(read("git", "show", f"{expected}:{KEY_PATH}"))
    release_id, assets = draft(tag)
    records = {SUMS: "collab-update-v1"}
    required = REQUIRED
    desktop = includes_desktop(tag)
    if desktop:
        records[DEB_SUMS] = "collab-desktop-linux-v1"
        required = REQUIRED | desktop_assets(tag)
    signatures = {f"{name}.minisig" for name in records}
    require_assets(tag, assets, required, signatures | ({MANIFEST} if desktop else set()))

    with tempfile.TemporaryDirectory(prefix="collab-release-") as temp:
        work = Path(temp)
        hashes = download(tag, work, assets)
        verify_sums(work, SUMS, ARCHIVES, hashes)
        if desktop:
            verify_linux(work, tag, hashes)
            verified = manifest(work, tag, checked_config(committed_config(work, expected)))
            if MANIFEST in assets:
                check_manifest(work, verified)
            else:
                (work / MANIFEST).write_text(manifest_text(verified))

        for record, prefix in records.items():
            name, comment = f"{record}.minisig", f"{prefix} {REPO} {tag}"
            if name not in assets:
                # Only Minisign reads the password, from the maintainer's terminal.
                subprocess.run(["minisign", "-S", "-s", secret, "-m", work / record, "-x", work / name, "-t", comment], check=True)
            verify_signature(work, public_keys, comment, record)
        new_signatures = signatures - hashes.keys()
        if new_signatures:
            if draft(tag) != (release_id, assets):
                raise ValueError("The draft changed before signature upload. Nothing was uploaded.")
            run(*release("upload", tag, *(work / name for name in sorted(new_signatures))))

        if input(f"Publish signed {tag} ({expected}) as latest? [y/N] ").strip().lower() != "y":
            print(f"{tag} remains a signed draft. Run the same command to continue later.")
            return
        check_tag(tag, expected)
        added = {name: hash_file(work / name) for name in new_signatures}
        check_snapshot(tag, release_id, assets, added)
        if desktop and MANIFEST not in assets:
            run(*release("upload", tag, work / MANIFEST))
            added[MANIFEST] = hash_file(work / MANIFEST)
            check_tag(tag, expected)
            check_snapshot(tag, release_id, assets, added)
        run(*release("edit", tag, "--draft=false", "--latest", "--verify-tag"))
    if site != version(tag):
        print(f"{tag} is public. The site still offers {site}.\n"
              f"In {SITE_CONFIG}, change collab_version from '{site}' to '{version(tag)}'.\n"
              f"In the same commit, remove the release marks in docs/ that have after {site}.\n"
              "The site shows the new downloads after you push that commit to main.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("check-keys", help="Check the embedded public keys before a release build.")
    preflight = sub.add_parser("check-desktop", help="Check the version and desktop update configuration before a release build.")
    preflight.add_argument("tag")
    prepare = sub.add_parser("stage", help="Verify and collect exactly the allowed draft assets.")
    prepare.add_argument("tag")
    prepare.add_argument("cli", type=Path)
    prepare.add_argument("desktop", type=Path)
    prepare.add_argument("work", type=Path)
    signer = sub.add_parser("publish", help="Sign the draft, then ask whether to publish it.")
    signer.add_argument("tag")
    signer.add_argument("expected_commit")
    signer.add_argument("--key", type=Path, default=Path.home() / ".minisign/minisign.key")
    args = parser.parse_args()
    if args.command == "check-keys":
        keys((ROOT / KEY_PATH).read_text())
    elif args.command == "check-desktop":
        check_version(args.tag)
        if not includes_desktop(args.tag):
            raise ValueError("Desktop releases start with v0.9.0.")
        checked_config(ROOT / "desktop/updater.conf.json")
    elif args.command == "stage":
        stage(args.tag, args.cli, args.desktop, args.work)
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
