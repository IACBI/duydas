//! macOS: a hot key of Carbon's, the only way that needs no permission. Checked against
//! `CarbonEvents.h`, `CarbonEventsCore.h`, `Events.h` and `dispatch/queue.h`.
//!
//! Carbon's part of the app belongs to the main thread, so the work is given to that one. It is
//! done in the order in which it was given.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Choice, Event, Key, Tell, Why};

/// The virtual key codes of F1 to F20.
const F_KEYS: [u32; 20] = [
    0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A,
    0x40, 0x4F, 0x50, 0x5A,
];

const CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const HOT_KEY_PRESSED: u32 = 5;
const HOT_KEY_RELEASED: u32 = 6;
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
/// Whose hot keys these are.
const SIGNATURE: u32 = u32::from_be_bytes(*b"Duyd");
/// `eventHotKeyExistsErr`.
const EXISTS: i32 = -9878;
/// `kEventHotKeyExclusive`. Without it nothing tells that another program has the key for itself.
const EXCLUSIVE: u32 = 1;
/// `eventNotHandledErr`: others may want it.
const NOT_HANDLED: i32 = -9874;

type Ref = *mut c_void;

/// `EventTypeSpec`.
#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

/// `EventHotKeyID`.
#[repr(C)]
#[derive(Clone, Copy)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

type Handler = extern "C" fn(Ref, Ref, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetEventDispatcherTarget() -> Ref;
    fn InstallEventHandler(
        target: Ref,
        handler: Handler,
        count: usize,
        types: *const EventType,
        user: *mut c_void,
        installed: *mut Ref,
    ) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: HotKeyId,
        target: Ref,
        options: u32,
        registered: *mut Ref,
    ) -> i32;
    fn UnregisterEventHotKey(registered: Ref) -> i32;
    fn GetEventKind(event: Ref) -> u32;
    fn GetEventParameter(
        event: Ref,
        name: u32,
        wanted: u32,
        actual: *mut u32,
        size: usize,
        actual_size: *mut usize,
        value: *mut c_void,
    ) -> i32;
}

// In libSystem, which every program has.
unsafe extern "C" {
    /// `dispatch_get_main_queue()` is the address of this.
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

/// A key that is watched.
struct Active {
    id: u32,
    /// The hot key, by its address. Only the main thread uses it.
    registered: usize,
    tell: Tell,
}

#[derive(Default)]
struct Carbon {
    has_handler: bool,
    active: Vec<Active>,
}

static CARBON: Mutex<Carbon> = Mutex::new(Carbon {
    has_handler: false,
    active: Vec::new(),
});

fn carbon() -> MutexGuard<'static, Carbon> {
    CARBON.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
pub(super) struct Watch(u32);

impl Watch {
    pub(super) fn start(key: Option<Key>, _: &str, mut tell: Tell) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        match key.and_then(code) {
            Some(code) => on_main_thread(move || register(id, code, tell)),
            None => tell(Event::Lost(Why::NoKey)),
        }
        Self(id)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let id = self.0;
        on_main_thread(move || {
            let mut carbon = carbon();
            let Some(at) = carbon.active.iter().position(|it| it.id == id) else {
                return;
            };
            let active = carbon.active.swap_remove(at);
            // SAFETY: registered below, not given back before, and this is the main thread.
            unsafe { UnregisterEventHotKey(active.registered as Ref) };
        });
    }
}

pub(super) fn choice() -> Choice {
    Choice::Keys((1..=20).map(Key::F).collect())
}

fn code(key: Key) -> Option<u32> {
    let Key::F(number) = key else {
        return None;
    };
    F_KEYS.get(usize::from(number).checked_sub(1)?).copied()
}

type Work = Box<dyn FnOnce() + Send>;

fn on_main_thread(work: impl FnOnce() + Send + 'static) {
    extern "C" fn run(work: *mut c_void) {
        // SAFETY: the box that was given to this call, which comes once.
        let work = unsafe { Box::from_raw(work.cast::<Work>()) };
        work();
    }
    let work: Box<Work> = Box::new(Box::new(work));
    let queue = &raw const _dispatch_main_q;
    // SAFETY: the main queue lives as long as the process, and `run` takes the box back.
    unsafe { dispatch_async_f(queue, Box::into_raw(work).cast(), run) };
}

fn register(id: u32, code: u32, mut tell: Tell) {
    let mut carbon = carbon();
    // SAFETY: this is the main thread, and there are no other preconditions.
    let target = unsafe { GetEventDispatcherTarget() };
    if !carbon.has_handler {
        let kinds = [HOT_KEY_PRESSED, HOT_KEY_RELEASED].map(|kind| EventType {
            class: CLASS_KEYBOARD,
            kind,
        });
        // SAFETY: a live target, as many types as it says, and a handler that lives as long as the
        // process and is given nothing.
        let status = unsafe {
            InstallEventHandler(
                target,
                hear,
                kinds.len(),
                kinds.as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if status != 0 {
            return tell(Event::Lost(Why::Unsupported));
        }
        carbon.has_handler = true;
    }
    let mut registered = ptr::null_mut();
    let hot_key = HotKeyId {
        signature: SIGNATURE,
        id,
    };
    // SAFETY: a live target on the main thread, and room for the reference.
    let status =
        unsafe { RegisterEventHotKey(code, 0, hot_key, target, EXCLUSIVE, &raw mut registered) };
    if status != 0 || registered.is_null() {
        let is_taken = status == EXISTS;
        return tell(Event::Lost(if is_taken {
            Why::Taken
        } else {
            Why::Unsupported
        }));
    }
    carbon.active.push(Active {
        id,
        registered: registered as usize,
        tell,
    });
}

extern "C" fn hear(_: Ref, event: Ref, _: *mut c_void) -> i32 {
    let mut hot_key = HotKeyId {
        signature: 0,
        id: 0,
    };
    // SAFETY: the live event that this was called for, and room for the type that is asked for.
    let status = unsafe {
        GetEventParameter(
            event,
            DIRECT_OBJECT,
            TYPE_HOT_KEY_ID,
            ptr::null_mut(),
            size_of::<HotKeyId>(),
            ptr::null_mut(),
            (&raw mut hot_key).cast(),
        )
    };
    if status != 0 || hot_key.signature != SIGNATURE {
        return NOT_HANDLED;
    }
    // SAFETY: a live event, as above.
    let is_down = unsafe { GetEventKind(event) } == HOT_KEY_PRESSED;
    let mut carbon = carbon();
    let Some(active) = carbon.active.iter_mut().find(|it| it.id == hot_key.id) else {
        return NOT_HANDLED;
    };
    (active.tell)(Event::Held(is_down));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_key_has_its_code() {
        let Choice::Keys(keys) = choice() else {
            panic!("the app decides");
        };
        assert_eq!(keys.len(), 20);
        assert!(keys.iter().all(|&key| code(key).is_some()));
        assert_eq!(code(Key::F(8)), Some(0x64));
        for key in [Key::F(0), Key::F(21), Key::RightControl, Key::ScrollLock] {
            assert_eq!(code(key), None);
        }
    }
}
