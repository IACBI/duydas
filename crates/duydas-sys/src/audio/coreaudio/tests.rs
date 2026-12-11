//! What the shared tests (`audio::tests`) need of CoreAudio, and tests of its own. Those that
//! change the system's audio settings run only where `DUYDAS_REQUIRE_AUDIO` says the machine is
//! there for tests, as CI runners are, and put the settings back.

use std::ffi::{CString, c_char, c_void};
use std::io::Write;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::super::tests::{Route, hear_tones, required};
use super::super::{Config, Direction, Error, OnInput, RATE, Stream, capture, devices, play};
use super::ffi::{
    AudioHardwareCreateAggregateDevice, AudioHardwareDestroyAggregateDevice,
    AudioObjectSetPropertyData, CFRelease, CfRef, DEFAULT_INPUT, DEFAULT_OUTPUT, NOMINAL_RATE,
    ObjectId, OsStatus, SCOPE_GLOBAL, SYSTEM, UTF8,
};
use super::{address, default_device, find, get};

/// AUHAL calls back only once the device runs, after `play` returns.
pub(in crate::audio) const FILLS_FIRST: bool = false;

/// Any: the device's IO buffer is its own setting, which may be a few frames.
pub(in crate::audio) const MIN_BUFFER: Duration = Duration::from_nanos(1);

/// BlackHole's two-channel device, where it is installed, as in CI: what is played into it is
/// recorded from it.
pub(in crate::audio) fn route() -> Option<Route> {
    let id = named("BlackHole 2ch")?;
    Some(Route {
        play_on: Some(id.clone()),
        hear_from: Some(id),
    })
}

/// Starts hearing what the route plays, with `config`, which names `route.hear_from`.
pub(in crate::audio) fn hear(
    _route: &Route,
    config: &Config,
    on_input: OnInput,
) -> Result<Stream, Error> {
    super::capture(config, on_input).map(|inner| Stream { inner })
}

/// The UID of the device with this name.
fn named(name: &str) -> Option<String> {
    devices(Direction::Output)
        .ok()?
        .into_iter()
        .find(|device| device.name == name)
        .map(|device| device.id)
}

fn wait_until(what: &str, done: impl FnMut() -> bool) {
    assert!(settles(done), "{what}: not within 3 s");
}

/// Sets a property of the system or a device.
fn set<T>(object: ObjectId, selector: u32, value: T) {
    let status = try_set(object, selector, value);
    assert_eq!(status, 0, "setting {:?}", selector.to_be_bytes());
}

/// The same, saying how it went.
fn try_set<T>(object: ObjectId, selector: u32, value: T) -> OsStatus {
    let address = address(selector, SCOPE_GLOBAL);
    // SAFETY: the address and the value are live for the call, which reads `size_of::<T>()`
    // bytes of the value.
    unsafe {
        AudioObjectSetPropertyData(
            object,
            &address,
            0,
            ptr::null(),
            size_of::<T>() as u32,
            ptr::from_ref(&value).cast(),
        )
    }
}

/// The system's default device one way, set for a test and put back after.
struct DefaultDevice {
    direction: Direction,
    was: ObjectId,
}

impl DefaultDevice {
    fn selector(direction: Direction) -> u32 {
        match direction {
            Direction::Input => DEFAULT_INPUT,
            Direction::Output => DEFAULT_OUTPUT,
        }
    }

    /// Sets the default, which the guard puts back even if it never changes.
    fn set(direction: Direction, device: ObjectId) -> Self {
        let guard = Self {
            direction,
            was: default_device(direction).expect("the default device, to put back"),
        };
        guard.to(device);
        guard
    }

    fn to(&self, device: ObjectId) {
        set(SYSTEM, Self::selector(self.direction), device);
        wait_until("the default changes", || {
            default_device(self.direction) == Ok(device)
        });
    }
}

impl Drop for DefaultDevice {
    fn drop(&mut self) {
        let (direction, was) = (self.direction, self.was);
        let put = try_set(SYSTEM, Self::selector(direction), was) == 0
            && settles(|| default_device(direction) == Ok(was));
        if !put {
            warn(&format!(
                "the default {direction:?} device was not put back"
            ));
        }
    }
}

/// A device's rate, set for a test and put back after.
struct NominalRate {
    device: ObjectId,
    was: f64,
}

impl NominalRate {
    /// Sets the rate, which the guard puts back even if it never changes.
    fn set(device: ObjectId, rate: f64) -> Self {
        let guard = Self {
            device,
            was: get::<f64>(device, NOMINAL_RATE, SCOPE_GLOBAL).expect("the device's rate"),
        };
        eprintln!("DIAG rate guard was {} -> {rate}", guard.was);
        guard.to(rate);
        guard
    }

    fn to(&self, rate: f64) {
        set(self.device, NOMINAL_RATE, rate);
        wait_until("the rate changes", || {
            get::<f64>(self.device, NOMINAL_RATE, SCOPE_GLOBAL) == Ok(rate)
        });
    }
}

impl Drop for NominalRate {
    fn drop(&mut self) {
        let (device, was) = (self.device, self.was);
        let put = try_set(device, NOMINAL_RATE, was) == 0
            && settles(|| get::<f64>(device, NOMINAL_RATE, SCOPE_GLOBAL) == Ok(was));
        if !put {
            warn("the device's rate was not put back");
        }
    }
}

/// Whether a setting the HAL applies on its own time took within 3 s. Guards wait for it, so
/// that the next test does not take a setting of this one's for the machine's.
fn settles(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Says something on stderr from a guard, which may run while a panic unwinds: `eprintln!`
/// would panic again if stderr failed.
fn warn(what: &str) {
    let _ = writeln!(std::io::stderr(), "{what}");
}

/// A stream that counts its calls.
fn counting(
    direction: Direction,
    device: Option<String>,
) -> (super::super::Stream, Arc<AtomicU64>) {
    let calls = Arc::new(AtomicU64::new(0));
    let config = Config {
        device,
        channels: 2,
    };
    let counter = Arc::clone(&calls);
    let stream = match direction {
        Direction::Input => capture(&config, move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
        Direction::Output => play(&config, move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    };
    (stream.expect("a stream"), calls)
}

/// A stream on the default device moves with it, and keeps running there; a change of the other
/// way's default leaves it where it is.
#[test]
fn a_stream_on_the_default_device_follows_it() {
    if !required() {
        return eprintln!("skipped: changes the default devices, which only CI may");
    }
    let (Some(first), Some(second)) = (named("BlackHole 2ch"), named("BlackHole 16ch")) else {
        panic!("BlackHole 2ch and 16ch");
    };
    for (direction, other) in [
        (Direction::Output, Direction::Input),
        (Direction::Input, Direction::Output),
    ] {
        let first = find(&first, direction).expect("BlackHole 2ch");
        let second = find(&second, direction).expect("BlackHole 16ch");
        let default = DefaultDevice::set(direction, first);
        let other_default = DefaultDevice::set(other, first);
        let (stream, calls) = counting(direction, None);
        let shared = Arc::clone(&stream.inner.shared);
        wait_until("calls", || calls.load(Ordering::SeqCst) > 0);
        assert_eq!(shared.device.load(Ordering::SeqCst), first);
        let from = Instant::now();
        default.to(second);
        wait_until("a move", || {
            stream.stats().moves == 1 && shared.device.load(Ordering::SeqCst) == second
        });
        eprintln!("{direction:?}: moved in {:?}", from.elapsed());
        let at = calls.load(Ordering::SeqCst);
        wait_until("calls on the new default", || {
            calls.load(Ordering::SeqCst) > at + 10
        });
        // Wakes the stream's thread, which finds its device still the default.
        other_default.to(second);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(stream.stats().moves, 1, "{direction:?}");
        assert_eq!(shared.device.load(Ordering::SeqCst), second);
        assert_eq!(stream.failed(), None);
    }
}

/// A CoreFoundation object this value owns.
struct Owned(CfRef);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: gives back the reference this value owns.
        unsafe { CFRelease(self.0) };
    }
}

/// CoreFoundation's callbacks for collections of objects, which only their address matters of.
#[repr(C)]
struct Callbacks {
    _opaque: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: Callbacks;
    static kCFTypeDictionaryValueCallBacks: Callbacks;
    static kCFTypeArrayCallBacks: Callbacks;
    fn CFStringCreateWithCString(allocator: CfRef, text: *const c_char, encoding: u32) -> CfRef;
    fn CFNumberCreate(allocator: CfRef, kind: isize, value: *const c_void) -> CfRef;
    fn CFArrayCreate(
        allocator: CfRef,
        values: *const CfRef,
        count: isize,
        callbacks: *const Callbacks,
    ) -> CfRef;
    fn CFDictionaryCreate(
        allocator: CfRef,
        keys: *const CfRef,
        values: *const CfRef,
        count: isize,
        key_callbacks: *const Callbacks,
        value_callbacks: *const Callbacks,
    ) -> CfRef;
}

fn owned(raw: CfRef) -> Owned {
    assert!(!raw.is_null(), "CoreFoundation made nothing");
    Owned(raw)
}

fn string(text: &str) -> Owned {
    let text = CString::new(text).expect("no NUL");
    // SAFETY: a C string; the result is a new CFString or null.
    owned(unsafe { CFStringCreateWithCString(ptr::null(), text.as_ptr(), UTF8) })
}

fn number(value: i32) -> Owned {
    // kCFNumberSInt32Type.
    const SINT32: isize = 3;
    // SAFETY: an i32 for the type named; the result is a new CFNumber or null.
    owned(unsafe { CFNumberCreate(ptr::null(), SINT32, ptr::from_ref(&value).cast()) })
}

fn array(values: &[&Owned]) -> Owned {
    let raw: Vec<CfRef> = values.iter().map(|value| value.0).collect();
    // SAFETY: `raw` holds live objects, which the array retains.
    owned(unsafe {
        CFArrayCreate(
            ptr::null(),
            raw.as_ptr(),
            raw.len() as isize,
            &raw const kCFTypeArrayCallBacks,
        )
    })
}

fn dictionary(pairs: &[(&str, &Owned)]) -> Owned {
    let keys: Vec<Owned> = pairs.iter().map(|(key, _)| string(key)).collect();
    let raw_keys: Vec<CfRef> = keys.iter().map(|key| key.0).collect();
    let values: Vec<CfRef> = pairs.iter().map(|(_, value)| value.0).collect();
    // SAFETY: as many live keys as values, which the dictionary retains.
    owned(unsafe {
        CFDictionaryCreate(
            ptr::null(),
            raw_keys.as_ptr(),
            values.as_ptr(),
            values.len() as isize,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    })
}

/// A private aggregate device over another: only this process sees it, and it goes when
/// destroyed, as a device that is unplugged.
struct Aggregate {
    device: ObjectId,
    uid: String,
}

impl Aggregate {
    fn over(device: &str) -> Self {
        let uid = format!("duydas-test-{}", std::process::id());
        let sub_device = dictionary(&[("uid", &string(device))]);
        let description = dictionary(&[
            ("uid", &string(&uid)),
            ("name", &string("Duydas test")),
            ("private", &number(1)),
            ("subdevices", &array(&[&sub_device])),
        ]);
        let mut aggregate = 0;
        // SAFETY: a live dictionary; `aggregate` receives the device.
        let status = unsafe { AudioHardwareCreateAggregateDevice(description.0, &mut aggregate) };
        assert_eq!(status, 0, "AudioHardwareCreateAggregateDevice");
        wait_until("the aggregate device", || {
            find(&uid, Direction::Output).is_ok()
        });
        Self {
            device: aggregate,
            uid,
        }
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        // SAFETY: an aggregate device this value made.
        unsafe { AudioHardwareDestroyAggregateDevice(self.device) };
    }
}

/// A stream on a device named by its id that goes stops, and says it lost the device.
#[test]
fn a_named_device_that_goes_is_lost() {
    let Some(blackhole) = named("BlackHole 2ch") else {
        assert!(!required(), "no BlackHole 2ch");
        return eprintln!("skipped: no BlackHole 2ch on this machine");
    };
    let aggregate = Aggregate::over(&blackhole);
    let (stream, calls) = counting(Direction::Output, Some(aggregate.uid.clone()));
    wait_until("calls", || calls.load(Ordering::SeqCst) > 0);
    drop(aggregate);
    wait_until("the stream to say", || stream.failed() == Some(Error::Lost));
    let at = calls.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        at,
        "called after the device went"
    );
    assert_eq!(stream.stats().moves, 0);
}

/// A device at 44.1 kHz still gives 48 kHz both ways, and a capture stream opened at 48 kHz
/// follows the device when its rate changes.
#[test]
fn a_device_at_another_rate_is_converted() {
    if !required() {
        return eprintln!("skipped: changes a device's rate, which only CI may");
    }
    let route = route().expect("BlackHole 2ch");
    let id = route.hear_from.clone().expect("BlackHole 2ch");
    let device = find(&id, Direction::Input).expect("BlackHole 2ch");
    // Opened at 48 kHz, so that it has to follow the change.
    let rate = NominalRate::set(device, f64::from(RATE));
    let (stream, calls) = counting(Direction::Input, Some(id));
    wait_until("calls", || calls.load(Ordering::SeqCst) > 0);
    rate.to(44_100.0);
    // Time for a stream that heard nothing of the change to look.
    std::thread::sleep(Duration::from_millis(1_500));
    let (first, from) = (stream.stats().frames, Instant::now());
    std::thread::sleep(Duration::from_millis(1_000));
    let frames = (stream.stats().frames - first) as f64 / from.elapsed().as_secs_f64();
    assert!(
        (frames - f64::from(RATE)).abs() < f64::from(RATE) / 20.0,
        "{frames:.0} frames a second after the change, {:?}",
        stream.stats()
    );
    assert_eq!(stream.failed(), None);
    drop(stream);
    hear_tones(&route);
    drop(rate);
}
