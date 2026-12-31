//! The seat: keyboard (keymap, keys, repeats, Compose) and pointer (buttons, scrolling, the
//! cursor).

use std::collections::HashMap;
use std::ffi::c_ulong;
use std::fs::File;
use std::io::Read as _;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use super::super::x11::keys::{self, ModifierKey};
use super::super::{Cursor, Event, Key, KeyEvent, Modifiers, PointerButton, TouchPhase};
use super::Inner;
use super::protocol::*;
use super::wire::{self, Arg};
use super::xkb::{self, Compose, EVDEV_OFFSET};

/// Repeat rate and delay before `wl_keyboard` version 4 reports them, as Weston uses.
const DEFAULT_RATE: i32 = 40;
const DEFAULT_DELAY: i32 = 400;
/// The most keymap text read.
const KEYMAP_LIMIT: u32 = 16 << 20;
/// Continuous scrolling counts this many logical pixels as one wheel notch, as libinput
/// reports a wheel click.
const PIXELS_PER_NOTCH: f64 = 10.0;

/// A key being repeated by the client, as Wayland compositors leave repeating to clients.
#[derive(Debug, Clone, Copy)]
struct Repeat {
    key: u32,
    next: Instant,
}

#[derive(Debug)]
pub(super) struct Keyboard {
    id: u32,
    keymap: Option<xkb::Keymap>,
    state: Option<xkb::State>,
    compose: Option<xkb::ComposeState>,
    compose_tried: bool,
    focused: bool,
    /// Held keys by evdev code: the modifier class and the key each was pressed as.
    held: HashMap<u32, (Option<ModifierKey>, Key)>,
    /// Modifier keys that were down when focus came, by evdev code.
    elsewhere: HashMap<u32, ModifierKey>,
    /// The serial of the latest key or focus event, for requests that need one.
    pub(super) serial: u32,
    repeat: Option<Repeat>,
    rate: i32,
    delay: i32,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            id: 0,
            keymap: None,
            state: None,
            compose: None,
            compose_tried: false,
            focused: false,
            held: HashMap::new(),
            elsewhere: HashMap::new(),
            serial: 0,
            repeat: None,
            rate: DEFAULT_RATE,
            delay: DEFAULT_DELAY,
        }
    }
}

impl Keyboard {
    /// When the held key repeats next.
    pub(super) fn repeat_deadline(&self) -> Option<Instant> {
        self.repeat.map(|r| r.next)
    }

    fn modifiers(&self) -> Modifiers {
        let Some(state) = &self.state else {
            return Modifiers::default();
        };
        Modifiers {
            shift: state.active(c"Shift"),
            control: state.active(c"Control"),
            alt: state.active(c"Mod1"),
            logo: state.active(c"Mod4"),
        }
    }

    /// The key a press is named as: the keysym of its layout at level 0, or a Latin letter
    /// from another layout when that is not a letter or digit, as on X11.
    fn name(&self, key: u32) -> (Option<ModifierKey>, Key) {
        let (Some(keymap), Some(state)) = (&self.keymap, &self.state) else {
            return (None, Key::Other(key));
        };
        let layout = state.layout(key);
        let mut base = keymap.keysym(key, layout, 0).unwrap_or(0);
        if !char::from_u32(base).is_some_and(|c| c.is_ascii_alphanumeric()) {
            let latin = (0..keymap.layouts(key))
                .filter_map(|l| keymap.keysym(key, l, 0))
                .find(|&k| char::from_u32(k).is_some_and(|c| c.is_ascii_alphabetic()));
            if let Some(latin) = latin {
                base = latin;
            }
        }
        let actual = state.keysym(key);
        let (base, actual) = (c_ulong::from(base), c_ulong::from(actual));
        let class = keys::modifier_key(actual).or_else(|| keys::modifier_key(base));
        (class, keys::key(base, actual))
    }

    /// The text a pressed key types, after Compose. Control or Alt with a key types nothing,
    /// as on Windows; AltGr is neither.
    fn text(&self, key: u32) -> String {
        let Some(state) = &self.state else {
            return String::new();
        };
        let text = match self.compose.as_ref().map(|c| c.feed(state.keysym(key))) {
            Some(Compose::Composing | Compose::Cancelled) => return String::new(),
            Some(Compose::Composed) => self
                .compose
                .as_ref()
                .map(xkb::ComposeState::text)
                .unwrap_or_default(),
            Some(Compose::Nothing) | None => state.text(key),
        };
        let modifiers = self.modifiers();
        if modifiers.control || modifiers.alt {
            return String::new();
        }
        text.chars().filter(|&c| keys::is_text(c)).collect()
    }
}

/// The XKB keycode of an evdev one.
fn xkb_key(code: u32) -> u32 {
    code.wrapping_add(EVDEV_OFFSET)
}

/// Sets the flag of one modifier class.
fn set_modifier(modifiers: &mut Modifiers, class: ModifierKey, held: bool) {
    match class {
        ModifierKey::Shift => modifiers.shift = held,
        ModifierKey::Control => modifiers.control = held,
        ModifierKey::Alt => modifiers.alt = held,
        ModifierKey::Logo => modifiers.logo = held,
    }
}

/// Scrolling gathered within one `wl_pointer.frame`.
#[derive(Debug, Default, Clone, Copy)]
struct Axes {
    /// Per axis (vertical, horizontal): 1/120 notches, notches, and logical pixels.
    value120: [i32; 2],
    discrete: [i32; 2],
    value: [f64; 2],
    has120: [bool; 2],
    has_discrete: [bool; 2],
}

impl Axes {
    /// Notches on one axis, from the most precise report the frame had of it.
    fn notches(&self, axis: usize) -> f32 {
        if self.has120[axis] {
            self.value120[axis] as f32 / 120.0
        } else if self.has_discrete[axis] {
            self.discrete[axis] as f32
        } else {
            (self.value[axis] / PIXELS_PER_NOTCH) as f32
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Pointer {
    pub(super) id: u32,
    pub(super) shape_device: u32,
    /// Over the window's own surface.
    inside: bool,
    pub(super) enter_serial: u32,
    /// The decoration surface under the pointer, or 0, and the position on it.
    decor: u32,
    decor_position: (f64, f64),
    /// The cursor last shown: for which enter, its shape and its scale.
    pub(super) shown_cursor: Option<(u32, u32, i32)>,
    /// The serial of the latest button press, for moving and resizing the window.
    pub(super) button_serial: u32,
    /// Surface-local logical position.
    position: (f64, f64),
    /// Held buttons, by their bit.
    buttons: u32,
    motion: bool,
    axes: Axes,
}

/// The first finger on the window or its decorations. Others do nothing until it is lifted.
#[derive(Debug, Default)]
pub(super) struct Touch {
    pub(super) id: u32,
    /// The finger's id, and the surface it is on.
    finger: Option<(i32, u32)>,
    /// Surface-local logical position.
    position: (f64, f64),
}

fn button(code: u32) -> Option<(PointerButton, u32)> {
    // linux/input-event-codes.h: BTN_LEFT is 0x110.
    match code {
        0x110 => Some((PointerButton::Left, 1)),
        0x111 => Some((PointerButton::Right, 2)),
        0x112 => Some((PointerButton::Middle, 4)),
        0x113 => Some((PointerButton::Back, 8)),
        0x114 => Some((PointerButton::Forward, 16)),
        _ => None,
    }
}

impl Inner {
    pub(super) fn seat_event(&self, event: &wire::Event) {
        if event.object != self.globals.get().seat {
            return;
        }
        if event.opcode == wl_seat::event::CAPABILITIES {
            self.seat_capabilities(event.uint(0));
        }
    }

    /// Takes the seat's keyboard and pointer as they come, and lets them go as they leave.
    pub(super) fn seat_capabilities(&self, capabilities: u32) {
        let seat = self.globals.get().seat;
        let keyboard = self.keyboard.borrow().id;
        if capabilities & wl_seat::CAPABILITY_KEYBOARD != 0 && keyboard == 0 && seat != 0 {
            let id = self.request(seat, wl_seat::GET_KEYBOARD, [Arg::New]);
            self.keyboard.borrow_mut().id = id;
        } else if capabilities & wl_seat::CAPABILITY_KEYBOARD == 0 && keyboard != 0 {
            self.release_keyboard();
        }
        let pointer = self.pointer.borrow().id;
        if capabilities & wl_seat::CAPABILITY_POINTER != 0 && pointer == 0 && seat != 0 {
            let id = self.request(seat, wl_seat::GET_POINTER, [Arg::New]);
            let manager = self.globals.get().cursor_shape_manager;
            let shape_device = if manager == 0 {
                0
            } else {
                self.request(
                    manager,
                    wp_cursor_shape_manager_v1::GET_POINTER,
                    [Arg::New, Arg::Object(id)],
                )
            };
            let mut state = self.pointer.borrow_mut();
            state.id = id;
            state.shape_device = shape_device;
        } else if capabilities & wl_seat::CAPABILITY_POINTER == 0 && pointer != 0 {
            self.release_pointer();
        }
        let touch = self.touch.borrow().id;
        if capabilities & wl_seat::CAPABILITY_TOUCH != 0 && touch == 0 && seat != 0 {
            let id = self.request(seat, wl_seat::GET_TOUCH, [Arg::New]);
            self.touch.borrow_mut().id = id;
        } else if capabilities & wl_seat::CAPABILITY_TOUCH == 0 && touch != 0 {
            self.release_touch();
        }
    }

    fn release_touch(&self) {
        self.touch_cancelled();
        let id = std::mem::take(&mut self.touch.borrow_mut().id);
        if id != 0 && self.conn.borrow().version(id).is_some_and(|v| v >= 3) {
            self.request(id, wl_touch::RELEASE, []);
        }
    }

    /// The compositor took the finger, or there is no touch screen any more.
    pub(super) fn touch_cancelled(&self) {
        let (finger, position) = {
            let mut touch = self.touch.borrow_mut();
            (touch.finger.take(), touch.position)
        };
        match finger {
            Some((_, surface)) if surface == self.surface => {
                self.push_touch(TouchPhase::Cancelled, position, 0);
            }
            Some(_) => self.decor_leave(),
            None => {}
        }
    }

    fn push_touch(&self, phase: TouchPhase, position: (f64, f64), time: u32) {
        let (x, y) = self.physical_position(position);
        self.push(Event::Touch { phase, x, y, time });
    }

    pub(super) fn touch_event(&self, event: &wire::Event) {
        // linux/input-event-codes.h
        const LEFT: u32 = 0x110;
        let mut touch = self.touch.borrow_mut();
        if event.object != touch.id {
            return;
        }
        match event.opcode {
            wl_touch::event::DOWN => {
                let (serial, surface, id) = (event.uint(0), event.uint(2), event.int(3));
                let is_ours = surface == self.surface || self.is_decor(surface);
                if touch.finger.is_some() || !is_ours {
                    return;
                }
                let position = (event.fixed(4), event.fixed(5));
                touch.finger = Some((id, surface));
                touch.position = position;
                drop(touch);
                self.input_serial.set(serial);
                if surface == self.surface {
                    self.push_touch(TouchPhase::Down, position, event.uint(1));
                } else {
                    self.decor_button(surface, position, LEFT, true, serial);
                }
            }
            wl_touch::event::MOTION => {
                let Some((id, surface)) = touch.finger else {
                    return;
                };
                if id != event.int(1) {
                    return;
                }
                let position = (event.fixed(2), event.fixed(3));
                touch.position = position;
                drop(touch);
                if surface == self.surface {
                    self.push_touch(TouchPhase::Moved, position, event.uint(0));
                }
            }
            wl_touch::event::UP => {
                let Some((id, surface)) = touch.finger else {
                    return;
                };
                if id != event.int(2) {
                    return;
                }
                touch.finger = None;
                let position = touch.position;
                drop(touch);
                if surface == self.surface {
                    self.push_touch(TouchPhase::Up, position, event.uint(1));
                } else {
                    self.decor_button(surface, position, LEFT, false, event.uint(0));
                    self.decor_leave();
                }
            }
            wl_touch::event::CANCEL => {
                drop(touch);
                self.touch_cancelled();
            }
            _ => {}
        }
    }

    fn release_keyboard(&self) {
        let id = std::mem::take(&mut self.keyboard.borrow_mut().id);
        if id != 0 && self.conn.borrow().version(id).is_some_and(|v| v >= 3) {
            self.request(id, wl_keyboard::RELEASE, []);
        }
        self.focus_lost();
    }

    fn release_pointer(&self) {
        self.pointer_gone();
        let (id, shape_device) = {
            let mut pointer = self.pointer.borrow_mut();
            (
                std::mem::take(&mut pointer.id),
                std::mem::take(&mut pointer.shape_device),
            )
        };
        if shape_device != 0 {
            self.request(shape_device, wp_cursor_shape_device_v1::DESTROY, []);
        }
        if id != 0 && self.conn.borrow().version(id).is_some_and(|v| v >= 3) {
            self.request(id, wl_pointer::RELEASE, []);
        }
    }

    pub(super) fn keyboard_teardown(&self) {
        self.release_keyboard();
        self.release_pointer();
        self.release_touch();
    }

    pub(super) fn keyboard_event(&self, event: &mut wire::Event) {
        if event.object != self.keyboard.borrow().id {
            return;
        }
        match event.opcode {
            wl_keyboard::event::KEYMAP => {
                let format = event.uint(0);
                let size = event.uint(2);
                let fd = event.take_fd(1);
                // The last keymap no longer applies, even if this one cannot be used.
                let mut keyboard = self.keyboard.borrow_mut();
                keyboard.state = None;
                keyboard.keymap = None;
                keyboard.repeat = None;
                if let Some(compose) = &keyboard.compose {
                    compose.reset();
                }
                drop(keyboard);
                if format == wl_keyboard::KEYMAP_FORMAT_XKB_V1
                    && let Some(fd) = fd
                {
                    self.load_keymap(File::from(fd), size);
                }
            }
            wl_keyboard::event::ENTER => {
                if event.uint(1) != self.surface {
                    return;
                }
                self.input_serial.set(event.uint(0));
                let mut keyboard = self.keyboard.borrow_mut();
                keyboard.serial = event.uint(0);
                if let Some(compose) = &keyboard.compose {
                    compose.reset();
                }
                // Keys already down when focus came were pressed elsewhere: their releases
                // are dropped, as on X11, but modifiers among them are held.
                let down = event.array(2).as_chunks::<4>().0.iter();
                keyboard.elsewhere = down
                    .map(|code| u32::from_ne_bytes(*code))
                    .filter_map(|code| Some((code, keyboard.name(xkb_key(code)).0?)))
                    .collect();
                if !std::mem::replace(&mut keyboard.focused, true) {
                    drop(keyboard);
                    self.push(Event::Focused(true));
                }
            }
            wl_keyboard::event::LEAVE => {
                if event.uint(1) == self.surface {
                    self.focus_lost();
                }
            }
            wl_keyboard::event::KEY => {
                self.keyboard.borrow_mut().serial = event.uint(0);
                self.input_serial.set(event.uint(0));
                let pressed = event.uint(3) == wl_keyboard::KEY_STATE_PRESSED;
                self.key(event.uint(2), pressed);
            }
            wl_keyboard::event::MODIFIERS => {
                let keyboard = self.keyboard.borrow();
                if let Some(state) = &keyboard.state {
                    state.update(event.uint(1), event.uint(2), event.uint(3), event.uint(4));
                }
            }
            wl_keyboard::event::REPEAT_INFO => {
                let mut keyboard = self.keyboard.borrow_mut();
                keyboard.rate = event.int(0).max(0);
                keyboard.delay = event.int(1).max(0);
                if keyboard.rate == 0 {
                    keyboard.repeat = None;
                }
            }
            _ => {}
        }
    }

    fn load_keymap(&self, mut file: File, size: u32) {
        if size == 0 || size > KEYMAP_LIMIT {
            return;
        }
        let mut text = vec![0_u8; usize::try_from(size).unwrap_or(0)];
        // A memory file, as compositors send; read in order if it cannot be read at an offset.
        if file.read_exact_at(&mut text, 0).is_err() {
            text.clear();
            if file.read_to_end(&mut text).is_err() {
                return;
            }
        }
        let Some(keymap) = self.xkb.keymap(&text) else {
            return;
        };
        let Some(state) = keymap.state() else {
            return;
        };
        let mut keyboard = self.keyboard.borrow_mut();
        if !keyboard.compose_tried {
            keyboard.compose_tried = true;
            keyboard.compose = self.xkb.compose(&compose_locale());
        }
        keyboard.keymap = Some(keymap);
        keyboard.state = Some(state);
        keyboard.repeat = None;
    }

    fn focus_lost(&self) {
        let mut keyboard = self.keyboard.borrow_mut();
        // Keys released in another window never reach this one.
        keyboard.held.clear();
        keyboard.elsewhere.clear();
        keyboard.repeat = None;
        if let Some(compose) = &keyboard.compose {
            compose.reset();
        }
        if std::mem::replace(&mut keyboard.focused, false) {
            drop(keyboard);
            self.push(Event::Focused(false));
        }
    }

    /// Reports a key going down or up. Modifiers are as they are after the key, as on
    /// Windows: the compositor's state, with the key's own class set or cleared.
    fn key(&self, code: u32, pressed: bool) {
        let mut keyboard = self.keyboard.borrow_mut();
        if !keyboard.focused {
            return;
        }
        let key = xkb_key(code);
        let scancode = keys::scancode(code);
        let mut modifiers = keyboard.modifiers();
        if pressed {
            let named = keyboard.name(key);
            let (class, name) = *keyboard.held.entry(code).or_insert(named);
            if let Some(class) = class {
                set_modifier(&mut modifiers, class, true);
            }
            let text = keyboard.text(key);
            let repeats =
                keyboard.rate > 0 && keyboard.keymap.as_ref().is_some_and(|k| k.repeats(key));
            // A key that does not repeat, a modifier for instance, leaves another repeating.
            if repeats {
                let delay = Duration::from_millis(u64::try_from(keyboard.delay).unwrap_or(0));
                keyboard.repeat = Some(Repeat {
                    key: code,
                    next: Instant::now() + delay,
                });
            }
            drop(keyboard);
            self.push(Event::Key(KeyEvent {
                key: name,
                scancode,
                pressed: true,
                repeat: false,
                modifiers,
            }));
            for c in text.chars() {
                self.push(Event::Char(c));
            }
        } else {
            let Some((class, name)) = keyboard.held.remove(&code) else {
                keyboard.elsewhere.remove(&code);
                return;
            };
            if let Some(class) = class {
                let held = keyboard.held.values().any(|&(c, _)| c == Some(class))
                    || keyboard.elsewhere.values().any(|&c| c == class);
                set_modifier(&mut modifiers, class, held);
            }
            if keyboard.repeat.is_some_and(|r| r.key == code) {
                keyboard.repeat = None;
            }
            drop(keyboard);
            self.push(Event::Key(KeyEvent {
                key: name,
                scancode,
                pressed: false,
                repeat: false,
                modifiers,
            }));
        }
    }

    pub(super) fn repeat_due(&self) -> bool {
        let deadline = self.keyboard.borrow().repeat_deadline();
        deadline.is_some_and(|at| at <= Instant::now())
    }

    /// Repeats the held key once its time has come.
    pub(super) fn repeat_keys(&self) {
        let mut keyboard = self.keyboard.borrow_mut();
        let Some(repeat) = keyboard.repeat else {
            return;
        };
        let now = Instant::now();
        if now < repeat.next {
            return;
        }
        let Some(&(_, name)) = keyboard.held.get(&repeat.key) else {
            keyboard.repeat = None;
            return;
        };
        let interval = Duration::from_secs(1) / u32::try_from(keyboard.rate.max(1)).unwrap_or(1);
        let next = repeat.next + interval;
        // A loop that fell behind does not burst to catch up.
        keyboard.repeat = Some(Repeat {
            key: repeat.key,
            next: if next < now { now + interval } else { next },
        });
        let key = xkb_key(repeat.key);
        let modifiers = keyboard.modifiers();
        let text = keyboard.text(key);
        drop(keyboard);
        self.push(Event::Key(KeyEvent {
            key: name,
            scancode: keys::scancode(repeat.key),
            pressed: true,
            repeat: true,
            modifiers,
        }));
        for c in text.chars() {
            self.push(Event::Char(c));
        }
    }

    pub(super) fn pointer_event(&self, event: &wire::Event) {
        let mut pointer = self.pointer.borrow_mut();
        if event.object != pointer.id {
            return;
        }
        let version = self.conn.borrow().version(pointer.id).unwrap_or(1);
        match event.opcode {
            wl_pointer::event::ENTER => {
                let surface = event.uint(1);
                if surface != self.surface {
                    if self.is_decor(surface) {
                        pointer.enter_serial = event.uint(0);
                        pointer.decor = surface;
                        pointer.decor_position = (event.fixed(2), event.fixed(3));
                        drop(pointer);
                        self.decor_motion(surface, (event.fixed(2), event.fixed(3)));
                    }
                    return;
                }
                pointer.inside = true;
                pointer.enter_serial = event.uint(0);
                pointer.position = (event.fixed(2), event.fixed(3));
                pointer.motion = false;
                let (x, y) = self.physical_position(pointer.position);
                drop(pointer);
                // The pointer may rest where it entered: no motion need follow.
                self.push(Event::PointerMoved { x, y });
                self.apply_cursor();
            }
            wl_pointer::event::LEAVE => {
                if event.uint(1) != self.surface {
                    if pointer.decor != 0 && pointer.decor == event.uint(1) {
                        pointer.decor = 0;
                        drop(pointer);
                        self.decor_leave();
                    }
                    return;
                }
                self.flush_motion(&mut pointer);
                self.flush_axes(&mut pointer);
                pointer.inside = false;
                let captured = std::mem::take(&mut pointer.buttons) != 0;
                drop(pointer);
                if captured {
                    // The compositor keeps the pointer on a window while a button is held: a
                    // leave then means something took it, a compositor grab for instance.
                    self.push(Event::PointerCaptureLost);
                }
                self.push(Event::PointerLeft);
            }
            wl_pointer::event::MOTION => {
                if pointer.decor != 0 {
                    pointer.decor_position = (event.fixed(1), event.fixed(2));
                    let surface = pointer.decor;
                    drop(pointer);
                    self.decor_motion(surface, (event.fixed(1), event.fixed(2)));
                    return;
                }
                if !pointer.inside {
                    return;
                }
                pointer.position = (event.fixed(1), event.fixed(2));
                pointer.motion = true;
                if version < 5 {
                    self.flush_motion(&mut pointer);
                }
            }
            wl_pointer::event::BUTTON => {
                if pointer.decor != 0 {
                    let (surface, position) = (pointer.decor, pointer.decor_position);
                    let serial = event.uint(0);
                    pointer.button_serial = serial;
                    self.input_serial.set(serial);
                    drop(pointer);
                    let pressed = event.uint(3) == wl_pointer::BUTTON_STATE_PRESSED;
                    self.decor_button(surface, position, event.uint(2), pressed, serial);
                    return;
                }
                if !pointer.inside {
                    return;
                }
                self.flush_motion(&mut pointer);
                let Some((button, bit)) = button(event.uint(2)) else {
                    return;
                };
                let pressed = event.uint(3) == wl_pointer::BUTTON_STATE_PRESSED;
                if pressed {
                    pointer.buttons |= bit;
                    pointer.button_serial = event.uint(0);
                    self.input_serial.set(event.uint(0));
                } else {
                    pointer.buttons &= !bit;
                }
                let (x, y) = self.physical_position(pointer.position);
                drop(pointer);
                self.push(Event::PointerButton {
                    button,
                    pressed,
                    x,
                    y,
                });
            }
            wl_pointer::event::AXIS => {
                if !pointer.inside {
                    return;
                }
                let axis = usize::from(event.uint(1) == wl_pointer::AXIS_HORIZONTAL_SCROLL);
                pointer.axes.value[axis] += event.fixed(2);
                if version < 5 {
                    // No frames: each event is a scroll of its own.
                    self.flush_axes(&mut pointer);
                }
            }
            wl_pointer::event::AXIS_DISCRETE if pointer.inside => {
                let axis = usize::from(event.uint(0) == wl_pointer::AXIS_HORIZONTAL_SCROLL);
                pointer.axes.discrete[axis] += event.int(1);
                pointer.axes.has_discrete[axis] = true;
            }
            wl_pointer::event::AXIS_VALUE120 if pointer.inside => {
                let axis = usize::from(event.uint(0) == wl_pointer::AXIS_HORIZONTAL_SCROLL);
                pointer.axes.value120[axis] += event.int(1);
                pointer.axes.has120[axis] = true;
            }
            wl_pointer::event::FRAME => {
                self.flush_motion(&mut pointer);
                self.flush_axes(&mut pointer);
            }
            _ => {}
        }
    }

    /// Reports the latest position, once per frame.
    fn flush_motion(&self, pointer: &mut Pointer) {
        if std::mem::take(&mut pointer.motion) && pointer.inside {
            let (x, y) = self.physical_position(pointer.position);
            self.push(Event::PointerMoved { x, y });
        }
    }

    /// Reports a frame's scrolling. Wayland's positive vertical axis scrolls down, the API's
    /// positive `dy` scrolls up.
    fn flush_axes(&self, pointer: &mut Pointer) {
        let axes = std::mem::take(&mut pointer.axes);
        if !pointer.inside {
            return;
        }
        let dy = -axes.notches(0);
        let dx = axes.notches(1);
        if dx != 0.0 || dy != 0.0 {
            let (x, y) = self.physical_position(pointer.position);
            self.push(Event::Wheel { dx, dy, x, y });
        }
    }

    fn physical_position(&self, (x, y): (f64, f64)) -> (i32, i32) {
        let scale = f64::from(self.scale.get());
        #[allow(
            clippy::cast_possible_truncation,
            reason = "positions are small; floor picks the pixel"
        )]
        ((x * scale).floor() as i32, (y * scale).floor() as i32)
    }

    /// The window was hidden or the pointer went away mid-drag: the drag is over.
    pub(super) fn pointer_gone(&self) {
        let mut pointer = self.pointer.borrow_mut();
        pointer.inside = false;
        pointer.decor = 0;
        let captured = std::mem::take(&mut pointer.buttons) != 0;
        drop(pointer);
        if captured {
            self.push(Event::PointerCaptureLost);
        }
        self.decor_leave();
    }

    /// Shows the cursor the app asked for, while the pointer is over the window.
    pub(super) fn apply_cursor(&self) {
        if !self.pointer.borrow().inside {
            return;
        }
        let shape = match self.cursor.get() {
            Cursor::Text => wp_cursor_shape_device_v1::SHAPE_TEXT,
            Cursor::Pointer => wp_cursor_shape_device_v1::SHAPE_POINTER,
            Cursor::ResizeHorizontal => wp_cursor_shape_device_v1::SHAPE_EW_RESIZE,
            Cursor::ResizeVertical => wp_cursor_shape_device_v1::SHAPE_NS_RESIZE,
            Cursor::NotAllowed => wp_cursor_shape_device_v1::SHAPE_NOT_ALLOWED,
            Cursor::Wait => wp_cursor_shape_device_v1::SHAPE_WAIT,
            Cursor::Default => wp_cursor_shape_device_v1::SHAPE_DEFAULT,
        };
        self.show_cursor(shape);
    }
}

/// The locale Compose sequences come from: the first of `LC_ALL`, `LC_CTYPE` and `LANG`
/// that is set, as the C library would choose, else `C`.
fn compose_locale() -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "C".to_owned())
}
