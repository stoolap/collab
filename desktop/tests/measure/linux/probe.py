"""Adapt #3391's Linux trial to the unchanged release packages via AT-SPI and X11."""
import os
from pathlib import Path
import re
import signal
import socket
from statistics import median
import subprocess as sp
import sys
from time import monotonic, sleep, time
from urllib.request import urlopen

import gi

gi.require_version('Atspi', '2.0')
gi.require_version('Gdk', '3.0')
gi.require_version('GdkX11', '3.0')
from gi.repository import Atspi, Gdk, GdkX11, GLib
from package_support import action, descendants, request_close, run, seed, shows, until, visible

here, root, out = map(Path, sys.argv[1:4])
mode, section = sys.argv[4:]
app = root / 'pkg/usr/bin/collab-desktop'
cli = root / 'pkg/usr/lib/collab-desktop/collab'
remote_cli = Path(os.environ.get('TRIAL_WEB_CLI', cli))
projects = {name: root / name for name in ('Alpha', 'Beta', 'Gamma', 'Delta', 'Far')}
if section == 'close':
    projects['Long-project-name'] = root / 'Long-project-name'
for directory in projects.values():
    seed(directory)
for group in Path(os.environ['COLLAB_HOME']).glob('*/*'):
    (group / 'models').write_text('alice openai/gpt-6.2-sol -\n')

processes = []
tabs = mode == 'after'
ax = Atspi.get_desktop


def note(*items):
    print(*items, flush=True)


def start(args, logfile, cwd=None):
    with (out / logfile).open('w') as log:
        process = sp.Popen(args, cwd=cwd, stdout=log, stderr=log, start_new_session=True)
    processes.append(process)
    return process


def x(*args):
    if {'click', 'mousedown', 'mouseup', 'key', 'type'}.intersection(args):
        active = prop('xdotool', 'getactivewindow')
        owner = prop('xprop', '-id', active, '_NET_WM_PID').rsplit(' ', 1)[-1]
        if owner != str(desktop.pid):
            raise RuntimeError(f'Input stopped: active window {active} does not belong to the trial')
    run(['xdotool', *map(str, args)])


def prop(*args):
    return sp.check_output([str(a) for a in args], text=True, stderr=sp.DEVNULL, timeout=4).strip()


def showing(node):
    return node.get_state_set().contains(Atspi.StateType.SHOWING)


def rect(node):
    r = node.get_component_iface().get_extents(Atspi.CoordType.SCREEN)
    return r.x, r.y, r.width, r.height


def middle(node):
    x0, y0, w, h = rect(node)
    return x0 + w // 2, y0 + h // 2


def click(node):
    x('mousemove', *middle(node), 'click', 1)


def named(text, role=None):
    return next((n for n in descendants(ax(0)) if showing(n) and n.get_name() == text
                 and (role is None or n.get_role_name() == role)), None)


def composer():
    try:
        title = active_title().split(' — ')[0]
    except sp.CalledProcessError:
        return None
    doc = next((n for n in descendants(ax(0)) if n.get_role_name() == 'document web'
                and n.get_name().startswith(title + ' ·') and showing(n)), None)
    return next((n for n in descendants(doc) if n.get_name() == 'Message' and showing(n)), None) if doc else None


def composer_position():
    left, top, _, height = rect(until(composer, 'composer'))
    return left + 24, top + height // 2


def active_title():
    return prop('xdotool', 'getactivewindow', 'getwindowname')


def xid_for(name):
    try:
        ids = prop('xdotool', 'search', '--name', '^' + re.escape(name) + r'( |$)').splitlines()
    except sp.CalledProcessError:
        return None
    return int(ids[-1]) if ids else None


def open_local(name):
    run([app, projects[name]])
    until(lambda: front(name), f'{name} marker or tab')


def tab_nodes():
    return [n for n in descendants(ax(0)) if n.get_role_name() in ('page tab', 'tab') and showing(n)]


def tab(name):
    return next((n for n in tab_nodes() if n.get_name() == name or n.get_name().startswith((name + ',', name + ' —'))), None)


def front(name):
    try:
        return active_title().startswith(name)
    except sp.CalledProcessError:
        return False


def say(name, text):
    run([remote_cli if name == 'Far' else cli, 'say', text], cwd=projects[name], stdout=sp.DEVNULL)


def show(name):
    if tabs:
        click(until(lambda: tab(name), f'{name} tab'))
    else:
        x('windowactivate', '--sync', xid_for(name))


def shot(tag, pointer=False):
    run(['ffmpeg', '-hide_banner', '-loglevel', 'error', '-y', '-f', 'x11grab', '-draw_mouse', str(int(pointer)),
         '-video_size', '1180x850', '-i', os.environ['DISPLAY'], '-frames:v', '1', '-threads', '1', out / f'{tag}.png'])


def sample(memory=False):
    processes_found = {}
    tick = os.sysconf('SC_CLK_TCK')
    trial_env = b'COLLAB_HOME=' + os.environb[b'COLLAB_HOME']
    for pid_dir in Path('/proc').iterdir():
        if not pid_dir.name.isdigit():
            continue
        try:
            tail = (pid_dir / 'stat').read_text().rsplit(')', 1)[1].split()
            pid = int(pid_dir.name)
            kind = None
            exe = (pid_dir / 'exe').readlink().name
            if pid == desktop.pid:
                kind = 'app'
            elif exe == 'collab' and trial_env in (pid_dir / 'environ').read_bytes().split(b'\0'):
                kind = 'project'
            elif 'WebKit' in exe:
                kind = ('page' if 'WebProcess' in exe else 'network' if 'Network' in exe else 'GPU')
            if kind:
                processes_found[pid] = (kind, int(tail[1]), (int(tail[11]) + int(tail[12])) / tick)
        except (OSError, IndexError):
            continue
    results = {}
    for pid, (kind, parent, cpu) in processes_found.items():
        if kind not in ('app', 'project') and parent != desktop.pid:
            continue
        pss = None
        if memory:
            pss = int(re.search(r'^Pss:\s+(\d+)', Path(f'/proc/{pid}/smaps_rollup').read_text(), re.M)[1]) / 1024
        affinity = os.sched_getaffinity(pid)
        if affinity != os.sched_getaffinity(0):
            raise RuntimeError(f'PID {pid}: wrong affinity {affinity}')
        results[pid] = (kind, cpu, pss)
    return results


def sums(rows):
    parts = [(k, sum(value for kind, value in rows if kind == k)) for k in ('app', 'page', 'GPU', 'network', 'project')]
    return ', '.join(f'{k} {value:.2f}' for k, value in [*parts, ('total', sum(v for _, v in parts))])


def cpu(label, port):
    sleep(10)
    words = lambda: int(urlopen(f'http://127.0.0.1:{port}/words', timeout=2).read())
    first_words = words()
    samples = []
    start_at = monotonic()
    for i in range(61):
        sleep(max(0, start_at + i - monotonic()))
        if active_title() != alpha_window:
            raise RuntimeError(f'Alpha lost focus at {i}s')
        if i % 10 == 0:
            samples.append(sample())
    first, last = samples[0], samples[-1]
    if first.keys() != last.keys():
        raise RuntimeError(f'process set changed: {first} -> {last}')
    note(f'CPU {label}: {sums([(kind, used - first[pid][1]) for pid, (kind, used, _) in last.items()])} CPU s; '
         f'{len(samples)} samples, 60 s, stream words {words() - first_words}; Alpha in front 61/61')


def open_address():
    if tabs:
        click(until(lambda: named('Open the Projects list'), 'add tab'))
    else:
        run([app])
    action(until(lambda: named('Open Address…'), 'open address'))
    return until(lambda: named('Address'), 'address field')


def address():
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    server = start([remote_cli, 'web', 'serve', projects['Far'], '--port', str(port)], 'remote.log', projects['Far'])
    def log():
        text = (out / 'remote.log').read_text()
        if server.poll() is not None:
            raise RuntimeError(f'Far server exited ({server.returncode}): {text.strip()}')
        return text
    url = until(lambda: re.search(r'http://127\.0\.0\.1:\d+', log()), 'remote URL')[0]
    code = until(lambda: re.search(r'Pairing code: (\d{3} \d{3})', log()), 'pairing code')[1].replace(' ', '')
    field = open_address()
    x('mousemove', *middle(field), 'click', 3, 'sleep', .25)
    items = [n.get_name() for n in descendants(ax(0)) if showing(n) and n.get_role_name() == 'menu item']
    note('Address field right-click:', items)
    shot('right-click-address-field')
    x('key', 'Escape') if items else None
    click(field)
    x('type', url)
    action(until(lambda: named('Open'), 'open button'))
    click(until(lambda: named('Six-digit connection code'), 'pairing field'))
    x('type', code)
    until(lambda: front('Far') and composer(), 'remote project')
    return server


def worker(name):
    return sp.run([cli, 'read', '-n', '1'], cwd=projects[name], stdout=sp.DEVNULL, stderr=sp.DEVNULL, timeout=4).returncode == 0


def theme(choice):
    for _ in range(4):
        button = until(lambda: next((n for n in descendants(ax(0)) if showing(n)
                                    and n.get_name().startswith('Theme: ')), None), 'theme button')
        if button.get_name().startswith(f'Theme: {choice}.'):
            return
        action(button)
        sleep(.2)
    raise RuntimeError(f'cannot select {choice} theme')


def marker(name):
    return any(showing(n) and n.get_role_name() == 'document web' and shows(n, f'Fixture page {name}')
               for n in descendants(ax(0)))


def check_cases(names, method=None):
    for name in names:
        say(name, f'Fixture page {name}')
        show(name)
        until(lambda: marker(name), f'{name} fixture marker')
    if method == 'control':
        x('mousemove', *composer_position(), 'click', 1)
    count = int(os.getenv('TRIAL_CYCLES', '200'))
    dwell = float(os.getenv('TRIAL_DWELL', '.120'))
    expected = dict.fromkeys(names, '')
    times = []
    tags = {}
    for i in range(count):
        name = names[(i // 6 + i % 6 + (i % 6 >= 3)) % len(names)]
        text = f'q{i:03d}z'
        tags[text] = name
        expected[name] += text
        if method == 'control':
            x('sleep', dwell, 'type', '--delay', 25, text)
            continue
        # Cache the tab center before starting the stopwatch, so AX lookup is not timed.
        target = middle(until(lambda: tab(name), f'{name} tab')) if tabs else xid_for(name)
        if method:
            switch = (['mousemove', *target, 'mousedown', 1, 'mouseup', 1] if method == 'mouse'
                      else ['key', '--delay', 0, f'ctrl+{1 + names.index(name)}'])
            x(*switch, 'sleep', dwell, 'type', '--delay', 25, text)
            until(lambda: front(name), f'{name} after {method} cycle {i}')
            continue
        at = monotonic()
        if tabs:
            x('mousemove', *target, 'click', 1)
        else:
            x('windowactivate', '--sync', target)
        sent_at = monotonic()
        until(lambda: front(name) and marker(name), f'{name} shown at switch {i}')
        times.append((monotonic() - at) * 1000)
        sleep(max(0, sent_at + dwell - monotonic()))
        if not tabs:
            # A window retains its last focus; prime the baseline's composer with a click only if not focused.
            field = until(composer, f'{name} composer')
            if not field.get_state_set().contains(Atspi.StateType.FOCUSED):
                x('mousemove', *composer_position(), 'click', 1)
        x('type', '--delay', 25, text)
        if (i + 1) % 25 == 0:
            note('Cycles complete:', i + 1)
    failures = 0
    all_seen = set()
    wrong = 0
    for name, text in expected.items():
        if method != 'control':
            show(name)
        until(lambda: front(name) and marker(name), f'final draft on {name}')
        sleep(.25)
        if os.getenv('TRIAL_DRAFT_SHOTS'):
            shot(f'draft-{name}')
        # Deliberately refocus only for the final audit. No composer click occurs during measured tab cycles.
        x('mousemove', *composer_position(), 'click', 1)
        x('key', 'Return')
        use = remote_cli if name == 'Far' else cli
        def contents():
            return prop('env', '-C', projects[name], use, 'read', '-n', '12')
        sleep(.4)
        read = contents()
        (out / f'cycles-{name}.txt').write_text(read)
        expected_items = set(re.findall(r'q\d{3}z', text))
        drafts = [body for body in re.findall(r'^#\d+ fixture \[say\] (.*)$', read, re.M)
                  if body != f'Fixture page {name}']
        items = [item for body in drafts for item in re.findall(r'q\d{3}z', body)]
        all_seen.update(items)
        wrong += len(set(items) - expected_items)
        if drafts != [text]:
            failures += 1
            note(f'{name} expected {len(expected_items)}, received {len(items)}; missing {sorted(expected_items - set(items))}; '
                 f'unexpected {sorted(set(items) - expected_items)}; duplicates {len(items) - len(set(items))}; submitted {len(drafts)}; exact draft False')
    label = f'{method or "UI"} {dwell * 1000:.0f} ms'
    if times:
        note(f'Cycle switch: median {median(times):.1f} ms, p95 {sorted(times)[(95 * count + 99) // 100 - 1]:.1f} ms')
    lost = sorted(tags.keys() - all_seen)
    note(f'Cycles {label}: {count} attempted, absent {len(lost)}, wrong project {wrong}, drafts not exact {failures}/{len(expected)}; lost {lost}')
    if not method:
        assert not failures, 'some typed markers did not reach their one page'


def step(label, fn):
    try:
        note(f'{label}: {fn()}')
    except (RuntimeError, AssertionError, GLib.Error, sp.SubprocessError) as e:
        note(f'{label}: FAILED: {e}')
        shot('failed-' + label.replace(' ', '-'))


def reopen():
    open_local('Alpha')
    xid = int(prop('xdotool', 'getactivewindow'))
    request_close(xid)
    action(until(lambda: named('Keep running'), 'keep running'))
    until(lambda: not visible(xid), 'window hidden')
    run([app, projects['Alpha']])
    until(lambda: visible(xid), 'original window visible after second start')
    return 'the original window hid and returned; Alpha remains running'


def order_on_return():
    remote = xid_for('Far')
    show('Alpha')
    until(lambda: front('Alpha'), 'Alpha foreground')
    original = int(prop('xdotool', 'getactivewindow'))
    owns = []
    for pid, (kind, _, _) in sample().items():
        if kind == 'project' and Path(f'/proc/{pid}/cwd').resolve() == projects['Alpha']:
            owns.append(pid)
    assert len(owns) == 2, owns
    request_close(original)
    action(until(lambda: named('Keep running'), 'keep running'))
    until(lambda: not visible(original), 'native window hidden')
    start(['xmessage', '-title', 'Fixture foreground', '-geometry', '360x200+150+140', 'A normal overlapping window'], 'foreground.log')
    ordinary = until(lambda: xid_for('Fixture foreground'), 'ordinary window')
    x('windowactivate', '--sync', ordinary)
    assert '_NET_WM_STATE_ABOVE' not in prop('xprop', '-id', ordinary, '_NET_WM_STATE')
    # End only the fixture project's own worker, not the supervisor or another process.
    worker_pid = next(pid for pid in owns if b'--desktop-worker' in Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0'))
    os.kill(worker_pid, signal.SIGTERM)
    until(lambda: not worker('Alpha'), 'last local worker ended')
    target = original if tabs else remote
    until(lambda: target and visible(target), 'remote window visible')
    sleep(.5)
    ids = [int(xid, 16) for xid in re.findall(r'0x[0-9a-f]+', prop('xprop', '-root', '_NET_CLIENT_LIST_STACKING'))]
    assert ordinary in ids and target in ids, ids
    above = ids.index(target) > ids.index(ordinary)
    note(f'Last local ended: Collab {"above" if above else "below"} ordinary window; focus: {active_title()}; '
         f'{"Collab remapped" if tabs else "remote window independently mapped throughout"}')
    shot('ordinary-foreground')


def right_click():
    x('mousemove', 620, 440, 'click', 3)
    sleep(.25)
    blank = [n.get_name() for n in descendants(ax(0)) if showing(n) and n.get_role_name() == 'menu item']
    x('key', 'Escape')
    x('mousemove', *composer_position(), 'click', 3)
    sleep(.25)
    input_menu = [n.get_name() for n in descendants(ax(0)) if showing(n) and n.get_role_name() == 'menu item']
    shot('right-click-composer')
    x('key', 'Escape')
    assert not blank, blank
    return f'blank: no menu; Collab composer menu: {input_menu}; editable address field checked separately'


def window_state(label, expected):
    show('Alpha')
    until(lambda: front('Alpha'), 'Alpha before WM operation')
    xid = int(prop('xdotool', 'getactivewindow'))
    states = lambda: prop('xprop', '-id', xid, '_NET_WM_STATE')
    display = Gdk.Display.get_default()
    window = GdkX11.X11Window.foreign_new_for_display(display, xid)
    getattr(window, label)()
    display.flush()
    try:
        until(lambda: all(state in states() for state in expected), f'window {label}')
        if tabs:
            show('Far')
            until(lambda: front('Far'), f'Far while {label}')
            assert all(state in states() for state in expected)
        shot(label)
    finally:
        getattr(window, 'un' + label)()
        display.flush()
    until(lambda: all(state not in states() for state in expected), 'restored window')
    return f'WM state set and cleared; {"tab switch retained the state" if tabs else "per-project window"}'


def drag():
    def order():
        return [n.get_name().split(',')[0] for n in tab_nodes()]

    def move(from_, to, escape=False):
        x0, y0 = middle(tab(from_))
        x1, y1 = middle(tab(to))
        right, _, width, _ = rect(tab(to))
        x1 = right + width - 5 if x1 > x0 else right + 5
        x('mousemove', x0, y0, 'mousedown', 1, 'mousemove', (x0 + x1) // 2, y0, 'sleep', .12,
          'mousemove', x1, y1, 'sleep', .25)
        if escape:
            x('key', 'Escape')
        x('mouseup', 1)

    before = order()
    move('Alpha', 'Beta')
    until(lambda: (after := order()) != before and sorted(after) == sorted(before), 'Alpha moved after Beta')
    swapped = order()
    assert swapped[0].startswith('Beta'), swapped
    shot('reordered')
    open_local('Gamma')
    open_local('Delta')
    all_tabs = order()
    active = int(prop('xdotool', 'getactivewindow'))
    x('windowsize', active, 470, 690)
    until(lambda: any(n.get_name().startswith('All projects,') and showing(n) for n in descendants(ax(0))), 'tab overflow')
    x('key', 'ctrl+1')
    until(lambda: front('Beta'), 'Beta active in overflowing row')
    move('Beta', swapped[1].split(' — ')[0], escape=True)
    strip = until(lambda: named('Open projects', 'page tab list'), 'tab row after Escape')
    x0, _, width, _ = rect(strip)
    assert x0 <= middle(tab('Beta'))[0] < x0 + width, 'active Beta did not come back into view'
    shot('overflow-escape')
    x('windowsize', active, 1000, 700)
    until(lambda: order() == all_tabs, 'Escape restored row order')
    assert front('Beta'), active_title()
    return f'initial {before}; committed {swapped}; Escape in full row retained {all_tabs} and active Beta'


def close_behind():
    long = 'Long-project-name'
    open_local(long)
    click(until(lambda: named('Open the Projects list'), 'add tab'))
    until(lambda: tab('Projects'), 'Projects tab')
    show('Alpha')
    until(lambda: front('Alpha') and composer(), 'Alpha in front')

    def close(name):
        return next((node for node in descendants(ax(0)) if showing(node) and node.get_name().startswith(f'Close {name}')), None)

    for choice in ('Light', 'Dark'):
        theme(choice)
        x('mousemove', *composer_position())
        until(lambda: close('Alpha') and not close(long) and not close('Projects'), 'only the front close button')
        before = {name: rect(tab(name)) for name in ('Alpha', long, 'Projects')}
        shot(f'close-away-{choice.lower()}', pointer=True)
        x('mousemove', *middle(tab(long)))
        until(lambda: close(long), 'background close button')
        left, top, width, height = rect(tab(long))
        assert (left, top, width + 32, height) == before[long], (before, rect(tab(long)))
        assert all(rect(tab(name)) == before[name] for name in ('Alpha', 'Projects')), 'neighbor moved'
        shot(f'close-hover-{choice.lower()}', pointer=True)
        if choice == 'Dark':
            x('mousemove', *middle(close(long)))
            shot('close-over-button-dark', pointer=True)
            note(f'Pointer over close: {width - 28} px for the name without a mark')

    click(until(composer, 'front composer'))
    x('type', 'close-behind-draft-')
    x('mousemove', *middle(tab('Projects')))
    click(until(lambda: close('Projects'), 'Projects close button'))
    until(lambda: not tab('Projects'), 'closed Projects tab')
    assert front('Alpha'), active_title()
    x('key', 'x', 'Return')
    until(lambda: 'close-behind-draft-x' in prop('env', '-C', projects['Alpha'], cli, 'read', '-n', 5),
          'next letter and intact draft received in Alpha')

    for name in ('Beta', 'Gamma', 'Delta'):
        open_local(name)
    show('Alpha')
    until(lambda: front('Alpha'), 'Alpha before resizing')
    window = int(prop('xdotool', 'getactivewindow'))
    x('windowsize', window, 455, 690)
    x('mousemove', *composer_position())
    until(lambda: rect(tab(long))[2] == 84, 'background tab at its minimum width')
    x('mousemove', *middle(tab(long)))
    until(lambda: close(long), 'close at minimum width')
    assert rect(tab(long))[2] == 52, rect(tab(long))
    shot('close-hover-minimum-dark', pointer=True)
    note('Minimum tab: 84 px, 52 px open button after the close appears, 24 px for the name without a mark')
    say(long, '@alice Write the fixture text.')
    until(lambda: tab(long).get_name().endswith(', working'), 'minimum tab working mark')
    shot('close-hover-minimum-mark-dark', pointer=True)
    note('Minimum tab with a mark: 8 px for the name after the gap and mark')

    click(close(long))
    keep = until(lambda: named('Keep running'), 'background local close question')
    assert named('Stop project') and prop('xdotool', 'getwindowname', window).startswith(long), active_title()
    action(keep)
    until(lambda: not tab(long), 'local tab hidden after Keep running')
    assert worker(long), 'Keep running stopped the project'
    note('Background Projects closed with Alpha in front and draft intact; background local tab asked before hiding')


def frames():
    for name in ('Alpha', 'Beta'):
        show(name)
        until(lambda: front(name), name)
        x('windowmove', int(prop('xdotool', 'getactivewindow')), 90, 62)
    say('Beta', 'This is the contrasting panel for the frame test. ' * 35)
    show('Beta')
    until(lambda: front('Beta'), 'Beta frame')
    sleep(.6)
    show('Alpha')
    until(lambda: front('Alpha'), 'Alpha reference')
    sleep(.4)
    raw, info = out / 'frames.raw', out / 'frames.log'
    with info.open('w') as log:
        camera = sp.Popen(['ffmpeg', '-hide_banner', '-y', '-copyts', '-f', 'x11grab', '-draw_mouse', '0',
                           '-framerate', '60', '-video_size', '820x460', '-i', os.environ['DISPLAY'] + '+200,164',
                           '-vf', 'scale=100:56,format=gray,showinfo', '-fps_mode', 'passthrough', '-threads', '1',
                           '-f', 'rawvideo', raw], stdin=sp.PIPE, stdout=sp.DEVNULL, stderr=log)
        try:
            until(lambda: 'showinfo' in info.read_text(), 'camera first frame')
            sleep(.45)
            marks = []
            for i in range(20):
                name = ('Beta', 'Alpha')[i % 2]
                show(name)
                until(lambda: front(name), f'{name} native title')
                marks.append((time(), name))
                sleep(.65 if i == 0 else .23)
        finally:
            camera.communicate(b'q\n', timeout=8)
    stamp = [int(t) / 1e6 for t in re.findall(r'n:\s*\d+\s+pts:\s*(\d+)', info.read_text())]
    pixels = raw.read_bytes()
    size = 5600
    assert len(stamp) * size == len(pixels), (len(stamp), len(pixels))
    assert stamp[0] < marks[0][0] < marks[-1][0] < stamp[-1], (stamp[0], marks, stamp[-1])
    image = lambda i: pixels[i * size:(i + 1) * size]
    dist = lambda a, b: sum(abs(x - y) for x, y in zip(a, b)) / size
    closest = lambda at: image(min(range(len(stamp)), key=lambda i: abs(stamp[i] - at)))
    alpha, beta = closest(marks[0][0] - .25), closest(marks[0][0] + .45)
    separation = dist(alpha, beta)
    assert separation > 2, f'reference separation too small: {separation:.2f}'
    threshold = max(1.5, separation * .35)
    previous = mixed = seen = 0
    for i, (at, name) in enumerate(marks):
        expected = alpha if name == 'Alpha' else beta
        other = beta if name == 'Alpha' else alpha
        end = marks[i + 1][0] if i + 1 < len(marks) else stamp[-1] + 1
        first_seen = False
        for j, t in enumerate(stamp):
            if not at <= t < end:
                continue
            f = image(j)
            ne, no = dist(f, expected), dist(f, other)
            if min(ne, no) > threshold:
                mixed += 1
            elif ne < no:
                first_seen = True
            elif not first_seen:
                previous += 1
        seen += first_seen
    note(f'Frames: {len(stamp)} at 60 fps, {seen}/20 target frames seen, {previous} previous-page frames after native title confirmation, '
         f'{mixed} frames matching neither reference; distance {separation:.2f}, cutoff {threshold:.2f}/255')


def interrupted(signum, _frame):
    raise SystemExit(128 + signum)


for sig in signal.SIGHUP, signal.SIGINT, signal.SIGTERM:
    signal.signal(sig, interrupted)
Atspi.init()
try:
    start(['node', here / 'responses.mjs'], 'fake.log')
    port = until(lambda: (out / 'fake.log').read_text().strip(), 'local Responses service')
    os.environ['COLLAB_OPENAI_URL'] = f'http://127.0.0.1:{port}/v1'
    desktop = start([app, projects['Alpha']], 'app.log')
    until(lambda: front('Alpha') and composer(), 'Alpha composer')
    alpha_window = active_title()
    if section not in ('foreground', 'close'):
        open_local('Beta')
    if section == 'cpu':
        open_local('Gamma')
        open_local('Alpha')
        for name in ('Alpha', 'Beta', 'Gamma'):
            until(lambda: worker(name), f'{name} worker')
        sleep(15)
        mem = sample(memory=True)
        note(f'Memory PSS MiB: {sums([(kind, pss) for kind, _, pss in mem.values()])}; processes {mem}; cores {os.sched_getaffinity(0)}')
        cpu('idle', port)
        say('Beta', '@alice Write the fixture text.')
        until(lambda: int(urlopen(f'http://127.0.0.1:{port}/words', timeout=2).read()) >= 40, 'background stream')
        cpu('background stream', port)
    elif section == 'frames':
        frames()
    elif section == 'foreground':
        address()
        order_on_return()
    elif section == 'sweep':
        address()
        method = os.environ.get('TRIAL_METHOD')
        check_cases(('Beta',) if method == 'control' else ('Alpha', 'Beta', 'Far'), method)
    elif section == 'drag':
        address()
        note('Before drag:', desktop.pid, sample())
        try:
            note('Drag:', drag())
        finally:
            note('After drag:', desktop.pid, sample())
    elif section == 'close':
        close_behind()
    else:
        remote = address()
        note('Remote paired; tabs:', [n.get_name() for n in tab_nodes()])
        show('Alpha')
        until(lambda: front('Alpha') and composer(), 'Alpha in front')
        step('light dark', lambda: [(theme(choice), shot(choice.lower())) for choice in ('Light', 'Dark')])
        step('right click', right_click)
        step('cycle', lambda: check_cases(('Alpha', 'Beta', 'Far')))
        step('maximize', lambda: window_state('maximize', ['_NET_WM_STATE_MAXIMIZED_HORZ', '_NET_WM_STATE_MAXIMIZED_VERT']))
        step('fullscreen', lambda: window_state('fullscreen', ['_NET_WM_STATE_FULLSCREEN']))
        if tabs:
            step('drag and escape', drag)
        step('reopen', reopen)
        show('Far')
        os.killpg(remote.pid, signal.SIGKILL)
        until(lambda: any(showing(n) and re.search(r'(Reconnect|connection lost|disconnected|The group has ended)', n.get_name(), re.I)
                          for n in descendants(ax(0))), 'remote disconnected notice')
        shot('connection-lost')
        note('Connection lost: remote shows a disconnected notice')
        show('Alpha')
        until(lambda: front('Alpha') and composer(), 'Alpha composer after disconnect')
        if not tabs:
            x('mousemove', *composer_position(), 'click', 1)
        x('type', 'input-after-disconnect')
        x('key', 'Return')
        until(lambda: 'input-after-disconnect' in prop('env', '-C', projects['Alpha'], cli, 'read', '-n', 5), 'keys after disconnect')
        note('wry 2006: switched from disconnected Far to Alpha; Alpha received the typed marker')
except BaseException:
    note(prop('xwininfo', '-root', '-tree'))
    note('AX:', [(n.get_role_name(), n.get_name(), showing(n), rect(n) if n.get_component_iface() else None)
                 for n in list(descendants(ax(0)))[:140]])
    shot('failed')
    raise
finally:
    for process in reversed(processes):
        try:
            os.killpg(process.pid, signal.SIGTERM)
            process.wait(timeout=3)
        except ProcessLookupError:
            pass
        except sp.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=2)
