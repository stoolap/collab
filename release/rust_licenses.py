"""Write the Rust licence notices for one CLI or desktop package target."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
# notices for what ships without its own licence file: <name>/ holds the files
EXTRA = ROOT / "release/licenses"
# These crates publish no licence text. The shared directories have upstream notices.
SHARED = {
    "block2": "objc2",
    "dispatch2": "objc2",
    "objc2-app-kit": "objc2",
    "objc2-core-foundation": "objc2",
    "objc2-core-graphics": "objc2",
    "objc2-encode": "objc2",
    "objc2-exception-helper": "objc2",
    "objc2-foundation": "objc2",
    "objc2-io-surface": "objc2",
    "objc2-osa-kit": "objc2",
    "objc2-quartz-core": "objc2",
    "objc2-user-notifications": "objc2",
    "objc2-web-kit": "objc2",
    "webview2-com-sys": "webview2-com",
}
# the release build's features (release.yml): an optional crate they turn on is linked too
FEATURES = "embedded-web"
NOTICE = re.compile(r"^(un)?licen[cs]e|^copying|^notice", re.IGNORECASE)
RULE = "\n\n" + "-" * 72 + "\n\n"


def metadata(target, *, directory=ROOT, features=FEATURES):
    args = ["cargo", "metadata", "--format-version", "1", "--locked", "--features", features, "--filter-platform", target]
    return json.loads(subprocess.check_output(args, cwd=directory))


def linked(meta):
    """The packages the root links: normal dependencies, not build or dev ones, nor proc macros."""
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]
    seen, todo = set(), [root]
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            if dep["pkg"] in seen or all(k["kind"] is not None for k in dep["dep_kinds"]):
                continue
            if any("proc-macro" in t["kind"] for t in packages[dep["pkg"]]["targets"]):
                continue
            seen.add(dep["pkg"])
            todo.append(dep["pkg"])
    return (packages[i] for i in seen)


def notices(directory, license_file=None):
    files = sorted(f for f in directory.iterdir() if f.is_file() and NOTICE.match(f.name))
    explicit = (directory / license_file).resolve() if license_file else None
    if explicit and explicit not in {f.resolve() for f in files}:
        files.append(explicit)
    texts, has_license = [], False
    for f in files:
        text = f.read_text(encoding="utf-8", errors="replace").strip()
        if text:
            texts.append(text)
            if not f.name.lower().startswith("notice") or explicit and f.resolve() == explicit:
                has_license = True
    return texts, has_license


def entry(title, texts):
    return title + "\n\n" + "\n\n".join(texts)


def render(*graphs):
    standard, has_license = notices(EXTRA / "rust-std")
    if not has_license:
        raise SystemExit("no licence file for the Rust standard library: add it under release/licenses/rust-std/")
    parts = [entry("Rust standard library · MIT OR Apache-2.0", standard)]
    missing = []
    packages = {p["id"]: p for meta in graphs for p in linked(meta)}
    for p in sorted(packages.values(), key=lambda p: (p["name"], p["version"], p["id"])):
        texts, has_license = notices(Path(p["manifest_path"]).parent, p.get("license_file"))
        if not has_license:
            name = p["name"]
            for kept in (EXTRA / f"{name}-{p['version']}", EXTRA / SHARED.get(name, name)):
                if not kept.is_dir():
                    continue
                extra, has_license = notices(kept)
                if has_license:
                    texts.extend(extra)
                    break
        if not has_license:
            missing.append(f"{p['name']} {p['version']}")
            continue
        parts.append(entry(f"{p['name']} {p['version']} · {p.get('license') or 'no licence field'}", texts))
    if missing:
        raise SystemExit(f"no licence file for {', '.join(missing)}: add it under release/licenses/<name>/")
    return RULE.join(parts) + "\n"


def desktop_notices(target, features=()):
    return render(metadata(target, directory=ROOT / "desktop", features=",".join(["packaged", *features])),
                  metadata(target, features=f"packaged-cli,{FEATURES}"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", action="store_true", help="include the desktop app and its bundled CLI")
    parser.add_argument("--desktop-feature", action="append", default=[], help="with --desktop: a feature that this build of the app also has")
    parser.add_argument("--output", type=Path, help="write UTF-8 to this file instead of stdout")
    parser.add_argument("target", help="Rust target triple")
    args = parser.parse_args()
    text = desktop_notices(args.target, args.desktop_feature) if args.desktop else render(metadata(args.target))
    if args.output:
        args.output.write_text(text, encoding="utf-8", newline="\n")
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
