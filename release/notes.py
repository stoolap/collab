"""Write draft notes or reformat saved release notes without contacting GitHub."""

import argparse
from html import escape
from pathlib import Path
import re
import subprocess
import sys

from publish import DEB, mac_installer, update_targets, version


CHANGES = re.compile(r"^## All changes(\r?\n)(?:[ \t]*\r?\n)*", re.MULTILINE)
NEXT_SECTION = re.compile(r"^## ", re.MULTILINE)
DETAILS_TAG = re.compile(r"</?(?:details|summary)\b", re.IGNORECASE)


def downloads(tag, repo, names):
    targets = update_targets(tag)
    packages = {
        "macOS (Apple silicon)": mac_installer(tag),
        "Windows (x64)": targets["windows-x86_64"],
        "Windows (ARM64)": targets["windows-aarch64"],
        "Linux (x64 Debian)": DEB,
    }
    present = set(names)
    expected = set(packages.values())
    if present.isdisjoint(expected):
        return ""
    if missing := expected - present:
        raise ValueError(f"Missing desktop packages: {', '.join(sorted(missing))}")
    base = f"https://github.com/{repo}"
    rows = "".join(f"| {system} | [Download]({base}/releases/download/{tag}/{file}) |\n"
                   for system, file in packages.items())
    return ("## Downloads\n\n| System | Package |\n| --- | --- |\n" + rows
            + f"\nSee [Standalone CLI]({base}/blob/{tag}/README.md#standalone-cli) for CLI installation"
              f" and [Assets]({base}/releases/tag/{tag}#release-assets) for all files.\n\n")


def git(*args):
    return subprocess.run(("git", *args), capture_output=True, encoding="utf-8", stdin=subprocess.DEVNULL)


def history(tag):
    ref = f"refs/tags/{tag}"
    if git("rev-parse", "--verify", f"{ref}^{{commit}}").returncode:
        raise ValueError(f"Tag {tag} is not in the local Git history.")
    prev = git("describe", "--tags", "--abbrev=0", "--match", "v*", f"{ref}^")
    return prev.stdout.strip() if prev.returncode == 0 else None


def commit_list(tag, prev):
    if prev is None:
        return "The first release of Collab.\n"
    log = git("log", "--reverse", "--format=- %s", f"refs/tags/{prev}..refs/tags/{tag}", "--")
    if log.returncode:
        raise ValueError(f"Could not read the commit list for {tag}.")
    changes = re.sub(r"^- [0-9]+: ", "- ", log.stdout, flags=re.MULTILINE)
    changes = re.sub(r" \([^\n)]*(?:task [0-9]+|#[0-9]+)[^\n)]*\)", "", changes)
    return DETAILS_TAG.sub(lambda match: "&lt;" + match[0][1:], changes)


def change_block(text, heading):
    start = heading.end()
    next_section = NEXT_SECTION.search(text, start)
    end = next_section.start() if next_section else len(text)
    return text[start:end], text[end:]


def format_notes(text, heading, prev, links):
    if heading is None:
        return links + text
    block, suffix = change_block(text, heading)
    if DETAILS_TAG.search(block):
        raise ValueError("The change list contains a details or summary tag.")
    count = sum(line.startswith("- ") for line in block.split("\n"))
    if not count or prev is None:
        return links + text
    nl = heading[1]
    # Add separators without changing any bytes of the original heading, list or suffix.
    gap = nl if heading[0] == "## All changes" + nl else ""
    opening = f"{gap}<details><summary>{count} changes since {escape(prev)}</summary>{nl}{nl}"
    closing = (nl if block.endswith(nl) else nl * 2) + f"</details>{nl}" + (nl if suffix else "")
    return links + text[:heading.end()] + opening + block + closing + suffix


def build(tag, repo, staged):
    links = downloads(tag, repo, (file.name for file in staged.iterdir() if file.is_file()))
    prev = history(tag)
    highlights = Path(f".github/highlights/{tag}.md")
    text = commit_list(tag, prev)
    if highlights.is_file():
        text = "## Highlights\n\n" + highlights.read_bytes().decode("utf-8") + "\n## All changes\n\n" + text
    return format_notes(text, CHANGES.search(text), prev, links)


def convert(tag, repo, text, names):
    heading = CHANGES.search(text)
    if heading is None:
        return text
    block, _ = change_block(text, heading)
    if block.startswith("<details><summary>") and block.rstrip().endswith("</details>"):
        return text
    return format_notes(text, heading, history(tag), downloads(tag, repo, names))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    for mode in ("build", "convert"):
        args = modes.add_parser(mode)
        args.add_argument("tag")
        args.add_argument("repo", metavar="OWNER/REPO")
        args.add_argument("staged" if mode == "build" else "notes", type=Path)
        if mode == "convert":
            args.add_argument("asset_names", type=Path, help="Text file with one release asset name per line")
    args = parser.parse_args()
    try:
        version(args.tag)
        if not re.fullmatch(r"[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+", args.repo):
            raise ValueError("Use OWNER/REPO for the GitHub repository.")
        text = (build(args.tag, args.repo, args.staged) if args.mode == "build"
                else convert(args.tag, args.repo, args.notes.read_bytes().decode("utf-8"),
                             args.asset_names.read_text(encoding="utf-8").splitlines()))
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")
    sys.stdout.buffer.write(text.encode("utf-8"))


if __name__ == "__main__":
    main()
