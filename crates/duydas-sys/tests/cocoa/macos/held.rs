//! A key that is watched while the app does something else (ADR 0118).

use std::sync::mpsc::{Receiver, channel};

use duydas_sys::held::{self, Event as Told, Key, Watch, Why};

use super::*;

const LONG: Duration = Duration::from_secs(10);
/// The virtual key code of F18, which no keyboard of a CI machine has a use for.
const F18: u16 = 0x4F;
/// `kCGEventFlagMaskSecondaryFn`.
const FN: u64 = 0x80_0000;
/// `kCGEventFlagMaskShift`.
const SHIFT: u64 = 0x2_0000;
/// `kCGHIDEventTap`: as if a keyboard had sent it.
const HID: u32 = 0;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateKeyboardEvent(source: RawId, code: u16, down: bool) -> RawId;
    fn CGEventGetFlags(event: RawId) -> u64;
    fn CGEventSetFlags(event: RawId, flags: u64);
    fn CGEventPost(tap: u32, event: RawId);
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

fn press(down: bool, flags: u64) {
    // SAFETY: no source, and any code.
    let event = unsafe { CGEventCreateKeyboardEvent(ptr::null_mut(), F18, down) };
    // SAFETY: the function returns an event for the caller.
    let event = unsafe { Id::owned(event) }.expect("an event");
    // SAFETY: a live event, which the call only reads.
    let own = unsafe { CGEventGetFlags(event.as_ptr()) };
    // F keys carry the flag of Fn, and hot keys may be looked up with it.
    // SAFETY: a live event.
    unsafe { CGEventSetFlags(event.as_ptr(), own | FN | flags) };
    // SAFETY: a live event, which the call only reads.
    unsafe { CGEventPost(HID, event.as_ptr()) };
}

fn watch(key: Key) -> (Watch, Receiver<Told>) {
    let (say, told) = channel();
    let tell = move |event| {
        let _ = say.send(event);
    };
    (Watch::start(Some(key), "", tell), told)
}

/// The main thread takes one thing after the other. So once the same key is refused, the first has it.
fn is_ready() {
    let (_second, told) = watch(Key::F(18));
    assert_eq!(told.recv_timeout(LONG), Ok(Told::Lost(Why::Taken)));
}

/// It presses a key for the whole computer, so it runs in CI only.
pub(super) fn watched() {
    if std::env::var_os("DUYDAS_TEST_KEYBOARD").is_none() {
        return;
    }
    assert!(matches!(held::choice(), held::Choice::Keys(keys) if keys.contains(&Key::F(18))));
    let user = Rc::new(RefCell::new(None));
    let theirs = Rc::clone(&user);
    drive(options(), move |cx, event| match event {
        Event::Resized { .. } => {
            let proxy = cx.proxy();
            let play = move || {
                let (first, told) = watch(Key::F(18));
                is_ready();
                // Also if the user holds Shift by the time that they let it go.
                for flags in [0, SHIFT] {
                    press(true, 0);
                    assert_eq!(told.recv_timeout(LONG), Ok(Told::Held(true)), "{flags}");
                    press(false, flags);
                    assert_eq!(told.recv_timeout(LONG), Ok(Told::Held(false)), "{flags}");
                }
                // Also if a password is being typed by then, which other programs do not see.
                press(true, 0);
                assert_eq!(told.recv_timeout(LONG), Ok(Told::Held(true)));
                // SAFETY: no preconditions; it is turned off again below.
                assert_eq!(unsafe { EnableSecureEventInput() }, 0);
                press(false, 0);
                let up = told.recv_timeout(LONG);
                // SAFETY: turned on above.
                assert_eq!(unsafe { DisableSecureEventInput() }, 0);
                assert_eq!(up, Ok(Told::Held(false)));
                drop(first);
                // It is given back by the time that it is asked for again.
                let (_third, told) = watch(Key::F(18));
                is_ready();
                press(true, 0);
                press(false, 0);
                assert_eq!(told.recv_timeout(LONG), Ok(Told::Held(true)));
                assert_eq!(told.recv_timeout(LONG), Ok(Told::Held(false)));
            };
            *theirs.borrow_mut() = Some(std::thread::spawn(move || {
                let end = panic::catch_unwind(play);
                assert!(proxy.wake());
                end
            }));
        }
        Event::Wake => cx.exit(),
        _ => {}
    });
    let user = user.take().expect("a thread");
    if let Err(panic) = user.join().expect("it catches its own") {
        panic::resume_unwind(panic);
    }
}
