#!/usr/bin/env python3
"""Drives the running app as a screen reader does, through AT-SPI with libatspi as Orca uses it,
and fails on the first thing it does not find. Run by tests/start.rs on Linux, on a session bus
with at-spi2-core."""

import re
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib  # noqa: E402

PID = int(sys.argv[1])
SERVER = sys.argv[2]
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


def heard_from(role, kind):
    """Whether such an event came from a node of this role that is still there."""
    for event in heard(kind):
        try:
            if event.source.get_role() == role:
                return True
        except GLib.Error:
            pass
    return False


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
# Not all changes of a state: libatspi says of each object that it is defunct while it is being freed,
# and to look at the object then can crash Python.
for kind in ("object:children-changed", "object:text-changed", "object:state-changed:focused",
             "object:state-changed:expanded", "object:state-changed:collapsed",
             "object:state-changed:checked",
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


def once(what, look, ok):
    """What a look finds, once it is right. It is this and nothing else that is to be used: while the
    page changes, another look can find something else at the same place, or nothing."""
    found = []

    def is_right():
        found[:] = look()
        return ok(found)

    wait_for(what, is_right)
    return found


def one(role):
    """The first one of this role."""
    return once(f"one {role.value_nick}", lambda: descendants(frame, role), len)[0]


def text_of(node):
    return Atspi.Text.get_text(node, 0, -1)


def wait_for(what, ok):
    """For what the app does after an action: a busy machine takes its time."""
    end = time.monotonic() + 10
    while not holds(ok):
        check(f"{what}, and the app still there", app.get_process_id() == PID)
        if time.monotonic() >= end:
            # Whether libatspi has it wrong or the app.
            seen = all_buttons()
            frame.clear_cache()
            sys.exit(f"screen reader: {what}\nbuttons as libatspi kept them: {seen}\n"
                     f"as the app says: {all_buttons()}; and so it is: {holds(ok)}")
        settle(0.05)


def all_buttons():
    try:
        return [button.get_name() for button in descendants(frame, Atspi.Role.BUTTON)]
    except GLib.Error as error:
        return error


def holds(ok):
    """Not yet, if something went away while it was looked at, or is not there."""
    try:
        return ok()
    except (GLib.Error, IndexError, ValueError):
        return False


def form():
    """The fields for signing in, once they are there."""
    return (descendants(frame, Atspi.Role.ENTRY)
            + descendants(frame, Atspi.Role.PASSWORD_TEXT))


# The form for signing in: its fields, and the buttons that show the password, sign in, and go to
# the other form.
wait_for("the form", lambda: len(form()) == 3)
fields = form()
buttons = descendants(frame, Atspi.Role.BUTTON)
check("three buttons in the form", len(buttons) == 3)
for node in fields + buttons:
    check("a name in the form", len(node.get_name()) > 0)
check("one field for a secret", len(descendants(frame, Atspi.Role.PASSWORD_TEXT)) == 1)
PASSWORD = "correct horse battery"
for field, value in zip(fields, (SERVER, "ada", PASSWORD)):
    check("a field written", Atspi.EditableText.set_text_contents(field, value))
wait_for("the address written", lambda: text_of(fields[0]) == SERVER)
check("the password not told", PASSWORD not in text_of(fields[2]))
check("nobody heard the password", not any(PASSWORD in str(e.any_data) for e in HEARD))
check("the form sent", Atspi.Action.do_action(buttons[1], 0))


def last_message():
    """The name of the newest message that is there now."""
    items = [item for found in descendants(frame, Atspi.Role.LIST)
             for item in descendants(found, Atspi.Role.LIST_ITEM)]
    return items[-1].get_name() if items else ""


wait_for("the first channel, at its end", lambda: last_message().endswith("genel 60"))
check("the author with the message", last_message().startswith("bora"))


def buttons_now():
    return descendants(frame, Atspi.Role.BUTTON)


def press(button):
    check(f"{button.get_name()} pressed", Atspi.Action.do_action(button, 0))


wait_for("nine buttons beside the messages: two channels, six pages, and the settings",
         lambda: len(buttons_now()) > 11)
genel, oyun, search, new_channel, invites, roles, bans, record, settings = buttons_now()[:9]


def here():
    """The buttons on the page, without those beside it: they end with the one for the settings."""
    buttons = buttons_now()
    names = [button.get_name() for button in buttons]
    return buttons[names.index(settings.get_name()) + 1:]


def own_call():
    """The buttons for the call that the user is in, between those for the pages and the settings."""
    buttons = buttons_now()
    names = [button.get_name() for button in buttons]
    return buttons[names.index(record.get_name()) + 1:names.index(settings.get_name())]


def press_named(what, at, part):
    """Presses the button at this place once it is called so."""
    press(once(what, lambda: [here()[at]], lambda found: part in found[0].get_name())[0])


def lists():
    return descendants(frame, Atspi.Role.COMBO_BOX)


def rows():
    return [item.get_name() for found in descendants(frame, Atspi.Role.LIST)
            for item in descendants(found, Atspi.Role.LIST_ITEM)]


check("the channels by name", (genel.get_name(), oyun.get_name()) == ("#genel", "#oyun"))
check("the other channel chosen", Atspi.Action.do_action(oyun, 0))
wait_for("the other channel", lambda: last_message().endswith("oyun 1"))
# The call of the channel, the people in it, to answer the message, react to it and delete it, and to send.
# The question has two buttons where the one that deletes was.
buttons = once("the buttons on the message", here, lambda found: len(found) == 6)
check("buttons that say to which message",
      all("oyun 1" in button.get_name() for button in buttons[2:5]))
press(buttons[4])
press(once("the question", here, lambda found: len(found) == 7)[4])
wait_for("no message", lambda: not rows() and len(here()) == 3)


def said():
    return [label.get_name() for label in descendants(frame, Atspi.Role.LABEL)]


# Who is in the call of this channel, one of them muted. The server says that it is full: then there are
# two buttons below the channels, to join again and to close that, and why it is over.
wait_for("who is in the call",
         lambda: "bora" in said() and len([one for one in said() if one.startswith("cem ")]) == 1)
before = said()


def is_below(button, other):
    top, above = (Atspi.Component.get_extents(it, Atspi.CoordType.SCREEN).y for it in (button, other))
    return top > above


press(here()[0])
# While the app joins there are two buttons too, side by side, which go away with the answer.
buttons = once("the buttons for a call that is over", own_call,
               lambda found: len(found) == 2 and is_below(found[1], found[0]))
wait_for("why there is no call", lambda: len([one for one in said() if one not in before]) == 1)
press(buttons[1])
wait_for("nothing of that any more", lambda: not own_call() and len(here()) == 3
         and len(said()) == len(before))
check("the first channel chosen", Atspi.Action.do_action(genel, 0))
wait_for("the first channel again", lambda: last_message().endswith("genel 60"))


# A message that is not among the last ones, found by its words. Then a new channel, someone in it, and an
# invite into it and one more. The first button of each page leads back to where it came from.
def write(value):
    field = one(Atspi.Role.ENTRY)
    check(f"{value} written", Atspi.EditableText.set_text_contents(field, value))
    wait_for(f"{value} read", lambda: text_of(field) == value)


def has(node, state):
    """Whether the app says so now. What libatspi keeps can stay wrong: if a state changes just while
    libatspi waits for the states, it takes the news first and then the older answer (2.56.2). That
    the app tells of changes is checked with what was heard."""
    node.clear_cache()
    return node.get_state_set().contains(state)


def is_on(box):
    return has(box, Atspi.StateType.CHECKED)


press(search)
wait_for("the page for a search",
         lambda: len(here()) == 2 and len(descendants(frame, Atspi.Role.CHECK_BOX)) == 1
         and not descendants(frame, Atspi.Role.LIST))
write("genel 7")
press(here()[1])
wait_for("what was found, with who wrote it and where",
         lambda: [bool(re.fullmatch("bora.*#genel.*genel 7", row, re.S)) for row in rows()] == [True])
press_named("a button that says what it shows", 2, "genel 7")
wait_for("the message among those around it",
         lambda: len(rows()) > 2
         and all(len([row for row in rows() if row.endswith(end)]) == 1
                 for end in ("genel 7", "genel 8")))
check("the ways back and into the channel", len(here()) == 3 and "#genel" in here()[2].get_name())
press(here()[0])
wait_for("what was found, once more", lambda: len(rows()) == 1 and len(here()) == 3)
check("what was looked for still there", text_of(one(Atspi.Role.ENTRY)) == "genel 7")
check("a new channel wanted", Atspi.Action.do_action(new_channel, 0))
wait_for("the page for a new channel",
         lambda: len(here()) == 2 and not descendants(frame, Atspi.Role.LIST))
write("yeni")
press(here()[1])
wait_for("the new channel", lambda: buttons_now()[2].get_name() == "#yeni")
wait_for("its messages", lambda: "#yeni" in one(Atspi.Role.ENTRY).get_name())
press(here()[1])
wait_for("the people in it", lambda: [row.split()[0] for row in rows()] == ["ada"])
write("cem")
press(here()[1])
wait_for("someone more in it", lambda: [row.split()[0] for row in rows()] == ["ada", "cem"])
check("a button that says whom it takes out", "cem" in buttons_now()[-1].get_name())
check("invites wanted", Atspi.Action.do_action(invites, 0))
boxes = once("the page of invites", lambda: descendants(frame, Atspi.Role.CHECK_BOX),
             lambda found: len(found) == 3)
check("the channel that was shown chosen", [is_on(box) for box in boxes] == [False, False, True])
check("another channel wanted", Atspi.Action.do_action(boxes[0], 0))
wait_for("another channel chosen", lambda: is_on(boxes[0]))
press(here()[1])
wait_for("the code", lambda: "duydas_i_1" in [
    label.get_name() for label in descendants(frame, Atspi.Role.LABEL)])

# A new role that lets someone invite, and someone who gets it. The buttons of the list are the one
# for the messages, the one for a new role, and those of each role, of which everyone's has one.
check("roles wanted", Atspi.Action.do_action(roles, 0))
wait_for("the page of roles", lambda: not descendants(frame, Atspi.Role.CHECK_BOX)
         and len(here()) == 3)
press(here()[1])
box = once("the page for a new role", lambda: descendants(frame, Atspi.Role.CHECK_BOX),
           lambda found: len(found) == 10)[5]
write("kapı")
check("a permission wanted", Atspi.Action.do_action(box, 0))
wait_for("what it allows chosen", lambda: is_on(box))
wait_for("heard as chosen",
         lambda: heard_from(Atspi.Role.CHECK_BOX, "object:state-changed:checked"))
press(here()[2])
wait_for("the new role in the list", lambda: len(here()) == 6)
press_named("a button that says whose people it shows", 3, "kapı")
wait_for("the page of those who have it", lambda: len(descendants(frame, Atspi.Role.ENTRY)) == 1
         and len(here()) == 3)
write("cem")
press(here()[2])
wait_for("someone who has it", lambda: [row.split()[0] for row in rows()] == ["cem"])
press(bans)
wait_for("the page of who is banned",
         lambda: not descendants(frame, Atspi.Role.ENTRY) and len(here()) == 1)
press(record)
wait_for("what was done", lambda: len(rows()) == 1
         and all(part in rows()[0] for part in ("bora", "#oyun")))
# The settings have a button for the messages, two for pages about the account, and the one that signs
# out. A second step for signing in: the password, the key for the user's app, and the recovery codes.
press(settings)
wait_for("the settings", lambda: len(lists()) == 11 and len(here()) == 4)
press(here()[2])
wait_for("the field for the password",
         lambda: len(descendants(frame, Atspi.Role.PASSWORD_TEXT)) == 1)
field = one(Atspi.Role.PASSWORD_TEXT)
check("the password written", Atspi.EditableText.set_text_contents(field, PASSWORD))
press(here()[1])
wait_for("the key", lambda: len(here()) == 4 and descendants(frame, Atspi.Role.ENTRY))
write("123456")
press(here()[2])
wait_for("the recovery codes", lambda: not descendants(frame, Atspi.Role.ENTRY)
         and len(here()) == 3)
press(here()[2])
wait_for("it is on", lambda: len(form()) == 2)
# Another password, which takes a code now. The page has the button for the messages, the one that
# shows the new password, and the one that changes it. Closing a page brings the settings back.
press(here()[0])
wait_for("the settings again", lambda: len(lists()) == 11 and len(here()) == 4)
press(here()[1])
wait_for("the fields for the passwords and a code", lambda: len(form()) == 3)
check("two passwords", len(descendants(frame, Atspi.Role.PASSWORD_TEXT)) == 2)
for field, typed in zip(form(), ("123456", PASSWORD, "neun Pferde im Regen")):
    check("a field written", Atspi.EditableText.set_text_contents(field, typed))
press(here()[2])
wait_for("the password changed", lambda: not form() and len(here()) == 1)
press(here()[0])
wait_for("the settings after that", lambda: len(lists()) == 11)
press(here()[0])
wait_for("the messages again", lambda: "#yeni" in one(Atspi.Role.ENTRY).get_name())
check("the first channel chosen again", Atspi.Action.do_action(genel, 0))
wait_for("the first channel once more", lambda: last_message().endswith("genel 60"))


def emoji():
    return descendants(frame, Atspi.Role.CHECK_BOX)


# An emoji under the last message, which is there until it is pressed again. All that are offered are on
# or off, and so is the one that is there.
press_named("a button that reacts to it", -3, "genel 60")
offered = once("the emoji to choose from", emoji, lambda found: len(found) == 12)
check("none of them on", not any(is_on(one) for one in offered))
thumb = offered[0].get_name()
press(offered[0])
there = once("the emoji under the message", emoji, lambda found: [is_on(one) for one in found] == [True])
check("how many put it there", there[0].get_name() == f"{thumb} 1")
press(there[0])
wait_for("no emoji any more", lambda: not emoji())
# What is written next answers the last message. The button that takes that back is above the composer.
press_named("a button that answers it", -4, "genel 60")
send = once("what is answered above the composer", here, lambda found: [
    "genel 60" in button.get_name() for button in found[-5:]] == [True] * 4 + [False])[-1]

entry = one(Atspi.Role.ENTRY)
history = one(Atspi.Role.LIST)


def in_order(nodes):
    for node in nodes:
        check(f"a name for the {node.get_role_name()}", len(node.get_name()) > 0)
        check(f"the {node.get_role_name()} in the frame", node.get_parent() is not None)


in_order((entry, send, history))

where = Atspi.Component.get_extents(send, Atspi.CoordType.SCREEN)
check("the button on screen", where.width > 0 and where.height > 0)
middle = (where.x + where.width // 2, where.y + where.height // 2)
hit = Atspi.Component.get_accessible_at_point(frame, *middle, Atspi.CoordType.SCREEN)
check("the button under its middle", hit is not None and hit.get_name() == send.get_name())

# Focus moves to a node only while the window has the keys, which a window manager gives.
check("the composer takes focus", Atspi.Component.grab_focus(entry))
settle()
active = frame.get_state_set().contains(Atspi.StateType.ACTIVE)
focused = has(entry, Atspi.StateType.FOCUSED)
check("focus on the composer while the window is active", focused == active)
if active:
    check("heard as focused", heard_from(Atspi.Role.ENTRY, "object:state-changed:focused"))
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
wait_for("the composer emptied", lambda: text_of(entry) == "")
# Until the server has it, a line below it says that it is being sent.
# One look has to find all of it: the row is replaced once the server has the message.
wait_for("the message in the history, with its author and what it answers",
         lambda: re.fullmatch(f"ada.*bora.*genel 60.*{re.escape(message)}", last_message(), re.S))
buttons = once("its own buttons", here, lambda found: "Merhaba" in found[-5].get_name())
press(buttons[-2])
if active:
    wait_for("the message that it answers", lambda: any(
        "genel 60" in button.get_name()
        and has(button, Atspi.StateType.FOCUSED) for button in here()))
check("heard as added", heard_from(Atspi.Role.LIST, "object:children-changed:add"))
press(buttons[-4])
press(once("the emoji for it", emoji, lambda found: len(found) == 12)[0])
wait_for("the emoji under it", lambda: len(emoji()) == 1)

# The microphone, the speakers, when the others hear the user, what notifications show, the language,
# the theme, whether it is light or dark, the animations, and the shape, the color and the movement of the
# logo.
old = (send.get_name(), entry.get_name())
press(settings)
microphone, speakers, talk, notices, combo, *logo = once(
    "eleven lists to choose from", lists, lambda found: len(found) == 11)
in_order((microphone, speakers, talk, notices, combo, *logo))
check("a microphone chosen", len(microphone.get_attributes().get("valuetext", "")) > 0)
check("how to talk", len(talk.get_attributes().get("valuetext", "")) > 0)
sign_out = here()[-1]
language = combo.get_attributes().get("valuetext", "")
check("the language", len(language) > 0)
label = sign_out.get_name()
shown = notices.get_attributes().get("valuetext", "")
check("what notifications show", len(shown) > 0)
looks = [it.get_attributes().get("valuetext", "") for it in logo]
check("how the app and its logo look", all(looks))
check("the menu opened", Atspi.Action.do_action(combo, 0))
settle()
check("the menu open", has(combo, Atspi.StateType.EXPANDED))
check("heard as expanded", heard_from(Atspi.Role.COMBO_BOX, "object:state-changed:expanded"))
options = descendants(combo, Atspi.Role.MENU_ITEM)
check("the languages", len(options) >= 3)
selected = [o for o in options if has(o, Atspi.StateType.SELECTED)]
check("the language selected", len(selected) == 1 and selected[0].get_name() == language)
# Not the pseudo-locale of debug builds, whose name is in brackets.
other = next(o for o in options if o.get_name() != language and not o.get_name().startswith("["))
picked = other.get_name()
menu = one(Atspi.Role.MENU)
check("the language chosen", Atspi.Selection.select_child(menu, other.get_index_in_parent()))
settle()
check("the menu closed", has(combo, Atspi.StateType.COLLAPSED))
check("the language changed", combo.get_attributes().get("valuetext") == picked)
check("heard as collapsed", heard_from(Atspi.Role.COMBO_BOX, "object:state-changed:collapsed"))
check("the button in the new language", sign_out.get_name() != label)
check("the logo in the new language", logo[-1].get_attributes().get("valuetext") != looks[-1])
check("the other list in the new language", notices.get_attributes().get("valuetext") != shown)
# The menu's options again, now with the other one chosen: none kept from before.
check("the menu opened again", Atspi.Action.do_action(combo, 0))
settle()
options = descendants(combo, Atspi.Role.MENU_ITEM)
selected = [o.get_name() for o in options if has(o, Atspi.StateType.SELECTED)]
check(f"only the new language selected, not {selected}", selected == [picked])
check("the menu closed again", Atspi.Action.do_action(combo, 0))
settle()
check("heard as renamed", heard_from(Atspi.Role.BUTTON, "object:property-change:accessible-name"))

# The messages, which were not on the screen when it changed.
press(here()[0])
wait_for("the messages in the new language",
         lambda: "#genel" in one(Atspi.Role.ENTRY).get_name()
         and one(Atspi.Role.ENTRY).get_name() != old[1])
check("the button that sends in the new language", here()[-1].get_name() != old[0])
press(settings)
wait_for("the settings once more", lambda: len(lists()) == 11)
press(here()[-1])
wait_for("the form again", lambda: len(form()) == 3)
check("nothing left in the form", text_of(form()[0]) == "")
