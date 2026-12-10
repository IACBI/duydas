#!/usr/bin/env python3
"""Drives the running app as a screen reader does, through AT-SPI with libatspi as Orca uses it,
and fails on the first thing it does not find. Run by tests/start.rs on Linux, on a session bus
with at-spi2-core."""

import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib  # noqa: E402

PID = int(sys.argv[1])
HEARD = []


def check(what, ok):
    if not ok:
        sys.exit(f"screen reader: {what}")


def settle(seconds=0.3):
    """Waits, handling the events that come meanwhile."""
    context = GLib.MainContext.default()
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        while context.iteration(False):
            pass
        time.sleep(0.01)


def heard(kind):
    return [event for event in HEARD if event.type.startswith(kind)]


def listen(event):
    try:
        if event.source.get_process_id() == PID:
            HEARD.append(event)
    except GLib.Error:
        pass


# The desktop turns accessibility on, as it does when a screen reader starts: the app joins then.
session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
session.call_sync(
    "org.a11y.Bus",
    "/org/a11y/bus",
    "org.freedesktop.DBus.Properties",
    "Set",
    GLib.Variant("(ssv)", ("org.a11y.Status", "IsEnabled", GLib.Variant("b", True))),
    None,
    Gio.DBusCallFlags.NONE,
    -1,
    None,
)
Atspi.init()
listener = Atspi.EventListener.new(listen)
for kind in ("object:children-changed", "object:text-changed", "object:state-changed",
             "object:property-change:accessible-name", "object:text-caret-moved"):
    listener.register(kind)

app = None
for _ in range(100):
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        child = desktop.get_child_at_index(i)
        try:
            if child is not None and child.get_process_id() == PID:
                app = child
        except GLib.Error:
            pass
    if app is not None:
        break
    settle(0.1)
check("the app in the desktop's tree", app is not None)
# As Orca, which runs libatspi's main loop: what libatspi caches, the app's events keep right.
app.set_cache_mask(Atspi.Cache.DEFAULT)
check("Duydas objects", app.get_toolkit_name() == "Duydas")
check("one window", app.get_child_count() == 1)
frame = app.get_child_at_index(0)
check("a frame", frame.get_role() == Atspi.Role.FRAME)
check("a name for the frame", len(frame.get_name()) > 0)


def descendants(node, role):
    found = []
    for i in range(node.get_child_count()):
        child = node.get_child_at_index(i)
        if child is None:
            continue
        if child.get_role() == role:
            found.append(child)
        found.extend(descendants(child, role))
    return found


def one(role):
    found = descendants(frame, role)
    check(f"one {role.value_nick}", len(found) >= 1)
    return found[0]


def text_of(node):
    return Atspi.Text.get_text(node, 0, -1)


entry = one(Atspi.Role.ENTRY)
buttons = descendants(frame, Atspi.Role.BUTTON)
check("one button, to send", len(buttons) == 1)
send = buttons[0]
combo = one(Atspi.Role.COMBO_BOX)
history = one(Atspi.Role.LIST)
for node in (entry, send, combo, history):
    check(f"a name for the {node.get_role_name()}", len(node.get_name()) > 0)
    check(f"the {node.get_role_name()} in the frame", node.get_parent() is not None)

where = Atspi.Component.get_extents(send, Atspi.CoordType.SCREEN)
check("the button on screen", where.width > 0 and where.height > 0)
middle = (where.x + where.width // 2, where.y + where.height // 2)
hit = Atspi.Component.get_accessible_at_point(frame, *middle, Atspi.CoordType.SCREEN)
check("the button under its middle", hit is not None and hit.get_name() == send.get_name())

# Focus moves to a node only while the window has the keys, which a window manager gives.
check("the composer takes focus", Atspi.Component.grab_focus(entry))
settle()
active = frame.get_state_set().contains(Atspi.StateType.ACTIVE)
focused = entry.get_state_set().contains(Atspi.StateType.FOCUSED)
check("focus on the composer while the window is active", focused == active)
if active:
    check("heard as focused", any(e.source.get_role() == Atspi.Role.ENTRY
                                  for e in heard("object:state-changed:focused")))
else:
    print("screen reader: the window has no keyboard focus here; focus is not checked")

message = "Merhaba dünya, 日本語"
check("the text written", Atspi.EditableText.set_text_contents(entry, message))
settle()
check("the text read", text_of(entry) == message)
check("heard as inserted", any(e.any_data == message for e in heard("object:text-changed:insert")))
word = Atspi.Text.get_string_at_offset(entry, 0, Atspi.TextGranularity.WORD)
check("the first word", (word.content, word.start_offset, word.end_offset) == ("Merhaba ", 0, 8))
word = Atspi.Text.get_string_at_offset(entry, 9, Atspi.TextGranularity.WORD)
check(f"the second word, not {word.content!r}", word.content == "dünya")
start, end = word.start_offset, word.end_offset
box = Atspi.Text.get_range_extents(entry, start, end, Atspi.CoordType.SCREEN)
check("the word on screen", box.width > 0 and box.height > 0)
check("the word selected", Atspi.Text.set_selection(entry, 0, start, end))
settle()
selection = Atspi.Text.get_selection(entry, 0)
check("the selection read", (selection.start_offset, selection.end_offset) == (start, end))

check("the button named click", Atspi.Action.get_action_name(send, 0) == "click")
check("the button pressed", Atspi.Action.do_action(send, 0))
settle()
check("the composer emptied", text_of(entry) == "")
items = descendants(history, Atspi.Role.LIST_ITEM)
check("the message in the history", len(items) == 1 and items[0].get_name() == message)
check("heard as added", any(e.source.get_role() == Atspi.Role.LIST
                            for e in heard("object:children-changed:add")))

language = combo.get_attributes().get("valuetext", "")
check("the language", len(language) > 0)
label = send.get_name()
check("the menu opened", Atspi.Action.do_action(combo, 0))
settle()
check("the menu open", combo.get_state_set().contains(Atspi.StateType.EXPANDED))
check("heard as expanded", any(e.source.get_role() == Atspi.Role.COMBO_BOX
                               for e in heard("object:state-changed:expanded")))
options = descendants(combo, Atspi.Role.MENU_ITEM)
check("the languages", len(options) >= 3)
selected = [o for o in options if o.get_state_set().contains(Atspi.StateType.SELECTED)]
check("the language selected", len(selected) == 1 and selected[0].get_name() == language)
# Not the pseudo-locale of debug builds, whose name is in brackets.
other = next(o for o in options if o.get_name() != language and not o.get_name().startswith("["))
picked = other.get_name()
menu = one(Atspi.Role.MENU)
check("the language chosen", Atspi.Selection.select_child(menu, other.get_index_in_parent()))
settle()
check("the menu closed", combo.get_state_set().contains(Atspi.StateType.COLLAPSED))
check("the language changed", combo.get_attributes().get("valuetext") == picked)
check("heard as collapsed", any(e.source.get_role() == Atspi.Role.COMBO_BOX
                                for e in heard("object:state-changed:collapsed")))
check("the button in the new language", send.get_name() != label)
# The menu's options again, now with the other one chosen: none kept from before.
check("the menu opened again", Atspi.Action.do_action(combo, 0))
settle()
options = descendants(combo, Atspi.Role.MENU_ITEM)
selected = [o.get_name() for o in options if o.get_state_set().contains(Atspi.StateType.SELECTED)]
check(f"only the new language selected, not {selected}", selected == [picked])
check("the menu closed again", Atspi.Action.do_action(combo, 0))
settle()
check("heard as renamed", any(e.source.get_role() == Atspi.Role.BUTTON
                              for e in heard("object:property-change:accessible-name")))
