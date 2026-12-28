# 0118. Push-to-talk

- Status: Accepted
- Date: 2026-12-28

## Context

In a call the microphone is on until the user mutes themselves (ADR 0117). Many want the opposite: the others hear them only while they hold a key. They do that while another program has the keyboard, such as a game, so the app has to know about a key that is not pressed in its window. Each system has several ways for that. Some of them let a program read everything that is typed anywhere, which this app is not to be able to do.

## Decision

**The user chooses in one list how they talk.** Its first entry leaves the microphone on, as before. Each of the others is a key to hold. What was chosen is kept with the other settings.

### Which keys

**Only keys that write nothing can be chosen:** F1 to F24, the right Ctrl key and Scroll Lock, on X11 without F20 to F23, and on macOS F1 to F20. Many layouts on X11 have the microphone's key and those of the touchpad on F20 to F23, and the desktop acts on them. The key still does what it does elsewhere, as the app only looks at it. With a letter, each message and each password that has it would open the microphone. A closed list also needs no part of the interface that catches keys, and works with a screen reader as any other list. Mice and keyboards with more buttons can be set to send F13 to F19, or F24. On Wayland the user chooses the key in the desktop's own dialog, which may let them take any.

### How the app knows

`duydas_sys::held::Watch` tells whether one key is held, and nothing else.

| System | How | Why |
|---|---|---|
| Windows | `GetAsyncKeyState` for this key, 100 times a second | It is asked about one key. `RegisterHotKey` says when a key goes down but not when it comes up, takes it away from all other programs, and does not count it while Shift is held. |
| X11 | `XQueryKeymap`, as often | `XGrabKey` gives this program all other keys too while the key is held, so nobody could play and talk. |
| macOS | `RegisterEventHotKey` | It tells of both, and needs no permission. The ways to look at keys need the one for reading the whole keyboard. |
| Wayland | The portal `org.freedesktop.portal.GlobalShortcuts` | There is no other. The desktop asks the user for the key and tells the app what it is called. |

**No system gives the app what is typed.** There is no keyboard hook, no event tap, no raw input and no X11 record extension. X11 answers with the state of all keys, of which the app looks at one. It has no way to ask for less.

**The key is only looked at while the user is in a call or on the way into one.** Looking 100 times a second costs little beside the voice, which wakes as often. Outside of a call there is nothing that wakes.

**The list has one entry in place of the keys on Wayland,** as the desktop knows the key. It asks when the user joins a call for the first time, and KDE only then. Whether another asks again is up to it. A window over XWayland does the same, since X11 does not see keys there that go to other windows.

### From the key to the voice

**The key does not mute.** Muting is told to the server, at most every 0.6 seconds, and the others see it. The key only decides on this machine whether the voice is sent. So the first word is never late, the server does not hear when somebody presses a key beyond the voice itself, and names do not flicker between muted and not. Whoever is muted stays that while they hold the key.

**The voice goes on for 200 ms after the key comes up,** because many let go with the last syllable. Muting still counts at once.

**When in doubt, the microphone is closed.** Nothing is sent before the key was seen down. If the key cannot be looked at any more, that counts as if it came up. On Wayland the desktop may fail to say that the key came up, so a press counts for a minute after the desktop's last word of it, and the user then has to press again. If the settings have a key that this version or this system does not know, there is no key, and the app says so. It never goes over to the open microphone by itself.

**The app says how to talk** where the user's call is, and there it also says when the others can hear them. A screen reader hears the first and not the second: it would talk over them each time.

**If there is no key,** the call goes on and the user can listen. It says what is wrong: no key was chosen, another program has it, or the system does not let the app know of it.

## Alternatives

- **A low-level keyboard hook on Windows.** It sees every key before the program that it is for, slows all of them down when this app is busy, and is what keyloggers use.
- **Raw input on Windows, `XInput2` raw events on X11, and an event tap on macOS.** They tell at once and not within 10 ms, but tell of all keys.
- **Any key, with a warning.** Those who most need the warning do not read it, and the others hear what they say.
- **A key that turns the microphone on and off.** The app has a button for that. As a key it needs some sign that is seen or heard outside of the app's window, or people forget that they are on.
- **Only while the app's window has the keys.** That works everywhere, but not for what people want it for.

## Limits

- **On Wayland** it needs a desktop with that portal, such as KDE Plasma or GNOME 48. Newer portals also want to know which app asks, for which `duydas.desktop` has to be installed. There is no package yet that does that.
- **On GNOME** the desktop does not say that the key came up if another modifier is held by then than when it went down, such as Shift. The others hear the user until the minute is over, or until the key is pressed and let go once more. If the user turned down the dialog on KDE, it does not come back, and the key has to be set in the system's settings.
- **On Windows** the key does not count while a program with more rights has the keyboard, such as one that runs as administrator. The system answers then that it is up.
- **With Shift or another modifier** held, the key does not count when it goes down on GNOME, and probably on macOS too.
- **On macOS** the key belongs to the app during the call, and other programs do not get it. Laptops there need Fn for F keys unless the user changed that. It was tested on CI's Macs, but never by hand.
- **Buttons of the mouse** cannot be chosen, except by what their maker's program can do.
- **Whoever joins anew** while they hold the key, such as with another microphone, has to press it again on Wayland and macOS.
- **An app from before this** drops the setting when it saves the others, and the microphone stays on in the next one.
- **There is no sound** when the microphone opens or closes.

## Testing

- **The place in a call,** with a key that a test presses: nothing is sent before, 200 ms after, muting while it is held, another choice during a call, a key that gets lost, a call that comes back, and that nothing looks at a key outside of a call.
- **Each system's part** with real keys: Windows (`SendInput`) and X11 (XTest) in CI and locally as far as that bothers nobody, macOS in CI.
- **The portal** played on a real bus: the session, the question, each refusal, a portal that ends, a key that never comes up.
- **The interface:** the list, what is said in each case, and what a screen reader hears.
- **Not tested:** a real desktop's portal, and games.
