"""Write the licence notices of every crate linked into the release binary for one target."""

import json
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
# notices for what ships without its own licence file: <name>/ holds the files
EXTRA = ROOT / "release/licenses"
# the release build's features (release.yml): an optional crate they turn on is linked too
FEATURES = "embedded-web"
NOTICE = re.compile(r"^(un)?licen[cs]e|^copying|^notice", re.IGNORECASE)
RULE = "\n\n" + "-" * 72 + "\n\n"


def metadata(target):
    args = ["cargo", "metadata", "--format-version", "1", "--locked", "--features", FEATURES, "--filter-platform", target]
    return json.loads(subprocess.check_output(args, cwd=ROOT))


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
    return sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"]))


def notices(directory, license_file=None):
    files = sorted(f for f in directory.iterdir() if f.is_file() and NOTICE.match(f.name))
    if license_file and (directory / license_file).resolve() not in {f.resolve() for f in files}:
        files.append(directory / license_file)
    return [f.read_text(encoding="utf-8", errors="replace").strip() for f in files]


def entry(title, texts):
    return title + "\n\n" + "\n\n".join(texts)


def render(meta):
    parts = [entry("Rust standard library · MIT OR Apache-2.0", notices(EXTRA / "rust-std"))]
    missing = []
    for p in linked(meta):
        texts = notices(Path(p["manifest_path"]).parent, p.get("license_file"))
        if not texts and (EXTRA / p["name"]).is_dir():
            texts = notices(EXTRA / p["name"])
        if not texts:
            missing.append(f"{p['name']} {p['version']}")
            continue
        parts.append(entry(f"{p['name']} {p['version']} · {p.get('license') or 'no licence field'}", texts))
    if missing:
        raise SystemExit(f"no licence file for {', '.join(missing)}: add it under release/licenses/<name>/")
    return RULE.join(parts) + "\n"


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: rust_licenses.py <target>")
    sys.stdout.write(render(metadata(sys.argv[1])))


if __name__ == "__main__":
    main()
