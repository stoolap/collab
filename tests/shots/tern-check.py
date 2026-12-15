"""Compare the main scenes' Tern shots with a recorded baseline.

Run it through tests/shots/tern-check.sh; TERN-CHECK.md says when and how.
"""

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

SHOTS = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(SHOTS))
SCENES = ["trust", "members", "inbox", "branch", "collabask", "spend"]
# Most desktop scenes use SCENE.txt; the phone uses tern-check/SCENE.txt.
SIZES = {"desktop": "1200x700", "phone": "390x844"}
# A pixel differs when one of its channels moves by more than this.
TOLERANCE = 24
# Changed pixels group in cells of CELL x CELL; touching cells are one patch.
CELL = 8
# record shoots every scene this many times. A cell that differs between
# them, or touches one that does, is noise: check leaves it out.
ROUNDS = 3
# A shot fails when one patch has more changed pixels than this; measured
# in TERN-CHECK.md.
THRESHOLD = 400
USAGE = """Usage: tests/shots/tern-check.sh record [--replace]
       tests/shots/tern-check.sh check [--out DIR]

record  shoot the main scenes at HEAD and write them as the baseline
check   shoot them at the baseline's commit and compare; never writes it.
        Diff images go in a new directory under DIR (target/tern-check).

Environment:
  TERN_CHECK_BASELINE  baseline directory
                       (default: $XDG_STATE_HOME/collab/tern-check)
  TERN_CHECK_SHOTS     for tests: use these shots, build and shoot nothing
"""


class Fail(Exception):
    """An error that stops the command: no result, exit 2."""


def baseline_dir():
    d = os.environ.get("TERN_CHECK_BASELINE")
    if d:
        return os.path.abspath(d)
    state = os.environ.get("XDG_STATE_HOME") or os.path.expanduser("~/.local/state")
    return os.path.join(state, "collab", "tern-check")


def run(args, **kw):
    return subprocess.run(args, capture_output=True, text=True, **kw)


def git(*args):
    p = run(["git", "-C", ROOT, *args])
    if p.returncode != 0:
        raise Fail(f"git {' '.join(args)}: {p.stderr.strip()}")
    return p.stdout.strip()


def need(tool):
    if shutil.which(tool) is None:
        raise Fail(f"{tool} is required and is not on PATH")


def tern_version():
    if os.environ.get("TERN_CHECK_SHOTS"):
        return os.environ.get("TERN_CHECK_TERN", "test")
    p = run(["tern", "--version"])
    if p.returncode != 0:
        raise Fail(f"tern --version failed: {p.stderr.strip()}")
    return p.stdout.strip().removeprefix("tern ")


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def pngs(top):
    found = []
    for d, _, files in os.walk(top):
        found += [os.path.relpath(os.path.join(d, f), top) for f in files if f.endswith(".png")]
    return sorted(found)


def scene_overrides(scenes):
    overrides = {("phone", scene): (scene, ("both",)) for scene in SCENES}
    # check builds the baseline's commit, which can predate this script.
    for size in SIZES:
        script = f"inbox-{size}"
        if os.path.isfile(os.path.join(scenes, "tern-check", script + ".txt")):
            # run.sh shares the repo and Collab home when both themes run together.
            overrides[size, "inbox"] = script, ("light", "dark")
    return overrides


def shoot(commit, work, rounds):
    """Shoot every scene at commit rounds times: a directory of
    SIZE/SCENE/SHOT.png per round, and the scenes that needed a second try."""
    given = os.environ.get("TERN_CHECK_SHOTS")
    if given:
        dirs = [os.path.abspath(d) for d in given.split(":")]
        return (dirs if len(dirs) > 1 else dirs * rounds), []
    src = os.path.join(work, "src")
    os.makedirs(src)
    archive = subprocess.Popen(["git", "-C", ROOT, "archive", commit], stdout=subprocess.PIPE)
    untar = run(["tar", "-x", "-C", src], stdin=archive.stdout)
    archive.stdout.close()
    if archive.wait() != 0 or untar.returncode != 0:
        raise Fail(f"could not unpack {commit}: {untar.stderr.strip()}")
    print(f"building collab at {commit[:12]} …", flush=True)
    start = time.monotonic()
    target = os.path.join(work, "target")
    b = run(["cargo", "build", "-q", "--bin", "collab", "--target-dir", target], cwd=src)
    if b.returncode != 0:
        raise Fail(f"build failed at {commit[:12]}:\n{b.stderr.strip()}")
    print(f"built in {time.monotonic() - start:.0f} s", flush=True)
    collab = os.path.join(target, "debug", "collab")
    scenes = os.path.join(src, "tests", "shots")
    overrides = scene_overrides(scenes)
    # run.sh looks for NAME.sh and NAME/ next to NAME.txt. Keep the same
    # fixture files beside the separate check scripts.
    paths = {}
    for (size, scene), (script, themes) in overrides.items():
        folder = os.path.join(work, size, scene)
        os.makedirs(folder)
        for name in (scene, scene + ".sh", scene + ".py"):
            if os.path.exists(os.path.join(scenes, name)):
                os.symlink(os.path.join(scenes, name), os.path.join(folder, name))
        path = os.path.join(folder, scene + ".txt")
        shutil.copyfile(os.path.join(scenes, "tern-check", script + ".txt"), path)
        paths[size, scene] = path, themes
    dirs, retried = [], []
    for r in range(rounds):
        out = os.path.join(work, f"shots{r}")
        dirs.append(out)
        for size, pixels in SIZES.items():
            for scene in SCENES:
                path, themes = paths.get((size, scene), (os.path.join(scenes, scene + ".txt"), ("both",)))
                env = dict(os.environ, COLLAB=collab, OUT=os.path.join(out, size),
                           # the shots show the repo's path: a name that changes per
                           # run would differ from the baseline's in every check
                           SIZE=pixels, REPO="tern-check-repo")
                for attempt in (1, 2):
                    print(f"round {r + 1} of {rounds}: shooting {size}/{scene}", flush=True)
                    made = os.path.join(out, size, scene)
                    for theme in themes:
                        p = run(["sh", os.path.join(scenes, "run.sh"), path], env=dict(env, THEME=theme))
                        # A script can stop without making a shot, even on exit 0.
                        suffix = "-dark.png" if theme == "dark" else ".png"
                        if p.returncode != 0 or not any(name.endswith(suffix) for name in pngs(made)):
                            break
                    else:
                        break
                    tail = "\n".join((p.stderr.strip() or "no shot made").splitlines()[-3:])
                    if attempt == 2:
                        raise Fail(f"scene {size}/{scene} failed twice:\n{tail}")
                    print(f"scene {size}/{scene} failed, trying it once more:\n{tail}", flush=True)
                    retried.append(f"{size}/{scene}")
                    shutil.rmtree(made, ignore_errors=True)
    shutil.rmtree(src)
    shutil.rmtree(target)
    return dirs, retried


def pixels(path):
    """The PNG's width, height and RGB bytes, or a Fail naming the file."""
    p = run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
             "stream=codec_name,width,height", "-of", "csv=p=0", path])
    fields = p.stdout.strip().split(",")
    if p.returncode != 0 or len(fields) != 3 or fields[0] != "png":
        raise Fail(f"not a readable PNG: {path}")
    w, h = int(fields[1]), int(fields[2])
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
                         capture_output=True)
    if raw.returncode != 0 or len(raw.stdout) != w * h * 3:
        raise Fail(f"not a readable PNG: {path}")
    return w, h, raw.stdout


def patches(w, h, a, b, mask=frozenset()):
    """The changed pixels out of mask's cells, as patches: (pixels,
    [x0, y0, x1, y1]), largest first; and the changed pixels' indexes."""
    changed = []
    cells = {}
    row = w * 3
    for y in range(h):
        ra, rb = a[y * row:(y + 1) * row], b[y * row:(y + 1) * row]
        if ra == rb:
            continue
        for x in range(w):
            i = x * 3
            if max(abs(ra[i] - rb[i]), abs(ra[i + 1] - rb[i + 1]), abs(ra[i + 2] - rb[i + 2])) > TOLERANCE:
                key = (y // CELL, x // CELL)
                if key in mask:
                    continue
                changed.append(y * w + x)
                cells[key] = cells.get(key, 0) + 1
    seen = set()
    found = []
    for start in cells:
        if start in seen:
            continue
        seen.add(start)
        stack, count, box = [start], 0, [w, h, 0, 0]
        while stack:
            cy, cx = stack.pop()
            count += cells[(cy, cx)]
            box = [min(box[0], cx * CELL), min(box[1], cy * CELL),
                   max(box[2], min(w, (cx + 1) * CELL)), max(box[3], min(h, (cy + 1) * CELL))]
            for dy in (-1, 0, 1):
                for dx in (-1, 0, 1):
                    n = (cy + dy, cx + dx)
                    if n in cells and n not in seen:
                        seen.add(n)
                        stack.append(n)
        found.append((count, box))
    found.sort(key=lambda p: -p[0])
    return found, changed


def noise(w, h, base, others):
    """The cells where another round differs from base, and the cells
    touching them, as [row, column] pairs."""
    cells = set()
    for other in others:
        _, changed = patches(w, h, base, other)
        for px in changed:
            cy, cx = px // w // CELL, px % w // CELL
            cells.update((cy + dy, cx + dx) for dy in (-1, 0, 1) for dx in (-1, 0, 1))
    return sorted([cy, cx] for cy, cx in cells if cy >= 0 and cx >= 0)


def diff_image(w, h, base, changed, out):
    """The baseline faded, its changed pixels red, as a PNG at out."""
    img = bytearray(b // 2 + 128 for b in base)
    for px in changed:
        img[px * 3:px * 3 + 3] = b"\xff\x00\x00"
    os.makedirs(os.path.dirname(out), exist_ok=True)
    p = subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{w}x{h}",
                        "-i", "-", "-frames:v", "1", out], input=bytes(img), capture_output=True)
    if p.returncode != 0:
        raise Fail(f"could not write {out}: {p.stderr.decode().strip()}")


def manifest(top):
    path = os.path.join(top, "manifest.json")
    if not os.path.isfile(path):
        raise Fail(f"no baseline at {top}: run tests/shots/tern-check.sh record first")
    try:
        with open(path) as f:
            m = json.load(f)
        shots = m["shots"]
        m["tern"], m["commit"]
    except (OSError, ValueError, KeyError, TypeError) as e:
        raise Fail(f"baseline is corrupt: {path} cannot be read ({e})")
    for rel, digest in shots.items():
        f = os.path.join(top, rel)
        if not os.path.isfile(f) or sha256(f) != digest:
            raise Fail(f"baseline is corrupt: {rel} is missing or does not match manifest.json")
    return m


def old_shots(top):
    """The shots of the verified baseline at top: the only files record replaces."""
    if not os.path.isfile(os.path.join(top, "manifest.json")):
        raise Fail(f"{top} has files but no manifest.json: it is not a baseline that record "
                   "wrote, so record leaves it alone. Name another directory with TERN_CHECK_BASELINE")
    shots = list(manifest(top)["shots"])
    for rel in shots:
        if os.path.isabs(rel) or os.path.normpath(rel).split(os.sep)[0] == "..":
            raise Fail(f"baseline is corrupt: manifest.json names {rel}, outside {top}")
    return shots


def overlaps(a, b):
    a, b = os.path.realpath(a), os.path.realpath(b)
    return a == b or a.startswith(b + os.sep) or b.startswith(a + os.sep)


def install(new, top, old, found):
    """Move the shots in new into top. Other files in top stay."""
    # Check every path record writes or deletes before it changes any.
    for rel in set(found) | set(old):
        path = os.path.join(top, rel)
        parts = rel.split(os.sep)
        for i in range(1, len(parts)):
            d = os.path.join(top, *parts[:i])
            if os.path.islink(d) or (os.path.lexists(d) and not os.path.isdir(d)):
                raise Fail(f"{d} is a link or a file, not a directory of the baseline: "
                           "record changes nothing. Move it, then record again")
        if os.path.islink(path) or (rel not in old and os.path.lexists(path)):
            raise Fail(f"{path} is not a shot of the old baseline: record leaves it alone "
                       "and changes nothing. Move it, then record again")
    os.makedirs(top, exist_ok=True)
    # Without a manifest, a stop part way leaves no baseline, never a mixed one.
    if os.path.exists(os.path.join(top, "manifest.json")):
        os.remove(os.path.join(top, "manifest.json"))
    for rel in set(old) - set(found):
        if os.path.isfile(os.path.join(top, rel)):
            os.remove(os.path.join(top, rel))
    for rel in found:
        os.makedirs(os.path.dirname(os.path.join(top, rel)), exist_ok=True)
        os.replace(os.path.join(new, rel), os.path.join(top, rel))
    os.replace(os.path.join(new, "manifest.json"), os.path.join(top, "manifest.json"))
    for rel in set(old) - set(found):
        d = os.path.dirname(os.path.join(top, rel))
        while d != top and os.path.isdir(d) and not os.listdir(d):
            os.rmdir(d)
            d = os.path.dirname(d)


def record(args):
    replace = args == ["--replace"]
    if args and not replace:
        raise Fail(f"record takes only --replace, not {' '.join(args)}")
    need("ffmpeg")
    if not os.environ.get("TERN_CHECK_SHOTS"):
        need("tern")
    if git("status", "--porcelain", "--untracked-files=no"):
        raise Fail("the work tree has uncommitted changes: commit them first, "
                   "so that check can build the baseline's commit again")
    commit = git("rev-parse", "HEAD")
    top = baseline_dir()
    old = []
    if os.path.isdir(top) and os.listdir(top):
        if not replace:
            raise Fail(f"a baseline is at {top} already: record --replace writes over it")
        old = old_shots(top)
    version = tern_version()
    os.makedirs(os.path.dirname(top), exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="tern-check-") as work, \
            tempfile.TemporaryDirectory(prefix=".tern-check-new-", dir=os.path.dirname(top)) as new:
        rounds, retried = shoot(commit, work, ROUNDS)
        found = pngs(rounds[0])
        if not found:
            raise Fail(f"no shots were made in {rounds[0]}")
        masks = {}
        for rel in found:
            w, h, base = pixels(os.path.join(rounds[0], rel))
            others = []
            for d in rounds[1:]:
                if not os.path.isfile(os.path.join(d, rel)):
                    raise Fail(f"{rel}: a later round did not make it")
                ow, oh, other = pixels(os.path.join(d, rel))
                if (ow, oh) != (w, h):
                    raise Fail(f"{rel}: its size changed between rounds, {w}x{h} then {ow}x{oh}")
                others.append(other)
            mask = noise(w, h, base, others)
            if mask:
                masks[rel] = mask
            os.makedirs(os.path.dirname(os.path.join(new, rel)), exist_ok=True)
            shutil.copyfile(os.path.join(rounds[0], rel), os.path.join(new, rel))
        m = {"tern": version, "commit": commit, "recorded": time.strftime("%Y-%m-%d %H:%M:%S"),
             "shots": {rel: sha256(os.path.join(new, rel)) for rel in found}, "noise": masks}
        with open(os.path.join(new, "manifest.json"), "w") as f:
            json.dump(m, f)
        install(new, top, old, found)
    print(f"recorded {len(found)} shots of Tern {version} at {commit[:12]} in {top}, "
          f"each shot {len(rounds)} times")
    for rel, mask in sorted(masks.items(), key=lambda kv: -len(kv[1])):
        print(f"noise: {rel}: {len(mask) * CELL * CELL} px change between rounds; check leaves them out")
    for r in retried:
        print(f"note: {r} failed once and passed on its second try")
    return 0


def check(args):
    out = os.path.join(ROOT, "target", "tern-check")
    if args[:1] == ["--out"] and len(args) == 2:
        out = os.path.abspath(args[1])
    elif args:
        raise Fail(f"check takes only --out DIR, not {' '.join(args)}")
    need("ffmpeg")
    need("ffprobe")
    if not os.environ.get("TERN_CHECK_SHOTS"):
        need("tern")
    top = baseline_dir()
    if overlaps(out, top):
        raise Fail(f"--out {out} and the baseline {top} overlap: name a directory outside the baseline")
    m = manifest(top)
    if run(["git", "-C", ROOT, "cat-file", "-e", m["commit"] + "^{commit}"]).returncode != 0:
        raise Fail(f"the baseline's commit {m['commit']} is not in this repository")
    version = tern_version()
    print(f"baseline: Tern {m['tern']}, collab {m['commit'][:12]}, recorded {m.get('recorded', '?')}")
    print(f"now:      Tern {version}")
    if version == m["tern"]:
        print("the same Tern version: this check measures only how stable the shots are")
    report = None
    failed, errors = [], []
    # the largest patch of the shots that pass: the margin below the threshold
    margin = (0, None)
    masks = m.get("noise", {})
    with tempfile.TemporaryDirectory(prefix="tern-check-") as work:
        rounds, retried = shoot(m["commit"], work, 1)
        shots = rounds[0]
        made = set(pngs(shots))
        for rel in sorted(m["shots"]):
            new = os.path.join(shots, rel)
            if rel not in made:
                errors.append(f"{rel}: missing: the scene made no such shot")
                continue
            try:
                w, h, a = pixels(os.path.join(top, rel))
                nw, nh, b = pixels(new)
            except Fail as e:
                errors.append(f"{rel}: {e}")
                continue
            if (w, h) != (nw, nh):
                errors.append(f"{rel}: size {nw}x{nh}, baseline {w}x{h}")
                continue
            found, changed = patches(w, h, a, b, frozenset(map(tuple, masks.get(rel, []))))
            if found and found[0][0] > THRESHOLD:
                if report is None:
                    # A new directory each run: check never deletes or writes over a file.
                    os.makedirs(out, exist_ok=True)
                    report = tempfile.mkdtemp(prefix=time.strftime("%Y%m%d-%H%M%S-"), dir=out)
                img = os.path.join(report, "diff", rel)
                diff_image(w, h, a, changed, img)
                os.makedirs(os.path.dirname(os.path.join(report, "new", rel)), exist_ok=True)
                shutil.copyfile(new, os.path.join(report, "new", rel))
                big = [p for p in found if p[0] > THRESHOLD]
                where = "; ".join(f"{n} px at x {b[0]}-{b[2]}, y {b[1]}-{b[3]}" for n, b in big[:3])
                failed.append(f"{rel}: {len(big)} patch(es) over {THRESHOLD} px: {where}\n  diff: {img}")
            elif found and found[0][0] > margin[0]:
                margin = (found[0][0], rel)
        for rel in sorted(made - set(m["shots"])):
            errors.append(f"{rel}: not in the baseline")
    total = len(m["shots"])
    for line in failed:
        print("DIFF  " + line)
    for line in errors:
        print("ERROR " + line)
    for r in retried:
        print(f"note: {r} failed once and passed on its second try")
    if masks:
        print(f"note: {len(masks)} shots have cells that changed between record's rounds; "
              "they are left out (tests/shots/TERN-CHECK.md)")
    if margin[1]:
        print(f"note: the largest patch of the shots that pass is {margin[0]} px ({margin[1]})")
    if errors:
        print(f"{len(errors)} error(s): the check has no result")
        return 2
    if failed:
        print(f"{len(failed)} of {total} shots differ (diff images and new shots in {report}). Look at each diff image: a Tern change "
              f"to fix, or one to keep? Record the new baseline only after that.")
        return 1
    print(f"all {total} shots match (no patch over {THRESHOLD} px)")
    if version != m["tern"]:
        print("Tern changed and the shots match: run tests/shots/tern-check.sh record --replace "
              "now, before the next Tern update")
    return 0


def main(argv):
    if not argv or argv[0] in ("-h", "--help"):
        print(USAGE, end="")
        return 0 if argv else 2
    try:
        if argv[0] == "record":
            return record(argv[1:])
        if argv[0] == "check":
            return check(argv[1:])
        raise Fail(f"unknown command {argv[0]}\n{USAGE}")
    except Fail as e:
        print(f"tern-check: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
