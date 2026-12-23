"""Drive the extracted package on a private X display and AT-SPI bus."""

import os
from pathlib import Path
import subprocess as sp
from time import monotonic, sleep

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib


def until(check, label):
    end = monotonic() + 15
    last = None
    while monotonic() < end:
        try:
            result = check()
            if result:
                return result
        except GLib.Error as error:
            last = error
        sleep(.025)
    raise RuntimeError(f"Did not reach {label}: {last or ''}")


def descendants(node):
    if node:
        yield node
        for index in range(node.get_child_count()):
            yield from descendants(node.get_child_at_index(index))


def shows(root, text):
    for node in descendants(root):
        if text in node.get_name():
            return True
        iface = node.get_text_iface()
        if iface and text in Atspi.Text.get_text(iface, 0, -1):
            return True
    return False


def action(button):
    iface = button.get_action_iface()
    assert iface and iface.do_action(0), button.get_name()


def visible(xid):
    return 'Map State: IsViewable' in sp.check_output(["xwininfo", "-id", str(xid)], text=True)


def request_close(xid):
    # A normal WM_DELETE_WINDOW request on the private X display.
    import ctypes as c

    class Message(c.Structure):
        _fields_ = [('type', c.c_int), ('serial', c.c_ulong), ('send_event', c.c_int),
                    ('display', c.c_void_p), ('window', c.c_ulong), ('message_type', c.c_ulong),
                    ('format', c.c_int), ('data', c.c_long * 5), ('padding', c.c_long * 12)]

    x11 = c.CDLL('libX11.so.6')
    x11.XOpenDisplay.argtypes = [c.c_char_p]
    x11.XOpenDisplay.restype = c.c_void_p
    x11.XInternAtom.argtypes = [c.c_void_p, c.c_char_p, c.c_int]
    x11.XInternAtom.restype = c.c_ulong
    x11.XSendEvent.argtypes = [c.c_void_p, c.c_ulong, c.c_int, c.c_long, c.POINTER(Message)]
    x11.XCloseDisplay.argtypes = [c.c_void_p]
    display = x11.XOpenDisplay(None)
    assert display
    try:
        event = Message(type=33, display=display, window=xid, format=32)
        event.message_type = x11.XInternAtom(display, b'WM_PROTOCOLS', 0)
        event.data[0] = x11.XInternAtom(display, b'WM_DELETE_WINDOW', 0)
        assert x11.XSendEvent(display, xid, 0, 0, c.byref(event))
    finally:
        x11.XCloseDisplay(display)


def run(command, **kwargs):
    return sp.run(command, check=True, timeout=8, **kwargs)


def seed(project):
    project.mkdir()
    run(['git', 'init', '-q', project])
    run(['git', '-C', project, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
         'commit', '--allow-empty', '-qm', 'Start'])
    hash_value = 0xcbf29ce484222325
    for byte in os.fsencode(project):
        hash_value = ((hash_value ^ byte) * 0x100000001b3) & ((1 << 64) - 1)
    data = Path(os.environ['COLLAB_HOME'], project.name, f'{hash_value >> 32:08x}')
    data.mkdir(parents=True)
    (data / 'members').write_text('alice\n')
