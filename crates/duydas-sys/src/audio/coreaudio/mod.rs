//! CoreAudio: an AUHAL unit per stream, which calls back on the HAL's own IO thread (ADR 0043).
//!
//! A thread of the stream's own opens the unit and watches it: it moves a stream on the default
//! device when the default changes, and reopens a unit that stopped working.

mod ffi;
#[cfg(test)]
pub(super) mod tests;

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::mem::{self, MaybeUninit};
use std::panic::{self, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use self::ffi::{
    ALIVE, APPLE, Address, AudioComponentFindNext, AudioComponentInstanceDispose,
    AudioComponentInstanceNew, AudioConverterDispose, AudioConverterFillComplexBuffer,
    AudioConverterNew, AudioObjectAddPropertyListener, AudioObjectAddPropertyListenerBlock,
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectRemovePropertyListener,
    AudioOutputUnitStart, AudioOutputUnitStop, AudioUnitGetProperty, AudioUnitInitialize,
    AudioUnitRender, AudioUnitSetProperty, AudioUnitUninitialize, BAD_DEVICE, BAD_OBJECT,
    BUFFER_FRAMES, Buffer, BufferList, CFRelease, CFStringCreateWithBytes, CFStringGetCString,
    CFStringGetLength, CFStringGetMaximumSizeForEncoding, CHANNEL_MAP, CURRENT_DEVICE, CfRef,
    ComponentDescription, DEFAULT_INPUT, DEFAULT_OUTPUT, DEVICES, ELEMENT_MAIN, ENABLE_IO, FLOAT,
    GlobalBlock, HIDDEN, HOGGED, INPUT_BUS, LINEAR_PCM, ListenerBlockFn, MAX_FRAMES, NAME,
    NOMINAL_RATE, NOT_RUNNING, OUTPUT_BUS, OVERLOAD, ObjectId, OsStatus, PACKED, RTLD_LAZY,
    RTLD_LOCAL, RawConverter, RenderCallback, SAFETY_OFFSET, SCOPE_GLOBAL, SCOPE_INPUT,
    SCOPE_OUTPUT, SET_INPUT_CALLBACK, SET_RENDER_CALLBACK, STEREO_PAIR, STREAM_FORMAT, STREAMS,
    SYSTEM, StreamFormat, TRANSLATE_UID, TimeStamp, UID, UNIT_HAL, UNIT_OUTPUT, UNIT_SCOPE_GLOBAL,
    UNIT_SCOPE_INPUT, UNIT_SCOPE_OUTPUT, UNKNOWN, UTF8, dispatch_get_global_queue, dlopen, dlsym,
};
use super::{Config, Device, Direction, Error, OnInput, OnOutput, RATE, Status};
use crate::objc::{Id, Object, Pool, RawId, Selector, class, classes, sel, send};

/// How long a stream may go without a call before its thread looks at the device.
const IDLE: Duration = Duration::from_secs(1);

/// How soon a unit that opened stale is tried again: a device whose rate just changed can still
/// show a new unit the old format for a moment.
const SETTLE: Duration = Duration::from_millis(20);

/// How many times in a row, before the stream goes back to looking every `IDLE`.
const SETTLE_TRIES: u32 = 50;
/// What the converter's supplier returns once it has given all it has.
const DRY: OsStatus = i32::from_be_bytes(*b"dry!");
/// What the backend asks of a property whose value did not fit.
const BAD_SIZE: OsStatus = i32::from_be_bytes(*b"!siz");
/// The fewest frames a call is ready for, whatever the unit says.
const MIN_FRAMES: u32 = 4_096;

fn error(call: &'static str, status: OsStatus) -> Error {
    match status {
        BAD_DEVICE | BAD_OBJECT => Error::Lost,
        NOT_RUNNING => Error::NoDevice,
        HOGGED => Error::Busy,
        code => Error::Os { call, code },
    }
}

fn check(call: &'static str, status: OsStatus) -> Result<(), Error> {
    match status {
        0 => Ok(()),
        status => Err(error(call, status)),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Types any bytes of their size make, which properties can hold.
trait Plain: Copy {}
impl Plain for u32 {}
impl Plain for f64 {}
impl Plain for [u32; 2] {}
impl Plain for CfRef {}

fn address(selector: u32, scope: u32) -> Address {
    Address {
        selector,
        scope,
        element: ELEMENT_MAIN,
    }
}

/// A property of a fixed size.
fn get<T: Plain>(object: ObjectId, selector: u32, scope: u32) -> Result<T, OsStatus> {
    let address = address(selector, scope);
    let mut value = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    // SAFETY: the address is live, and `value` has room for `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            ptr::null(),
            &mut size,
            value.as_mut_ptr().cast(),
        )
    };
    match status {
        0 if size as usize == size_of::<T>() => {
            // SAFETY: zeroed, then filled; any bytes of its size make a `T`.
            Ok(unsafe { value.assume_init() })
        }
        0 => Err(BAD_SIZE),
        status => Err(status),
    }
}

/// How many bytes a property holds.
fn size_of_property(object: ObjectId, selector: u32, scope: u32) -> Result<u32, OsStatus> {
    let address = address(selector, scope);
    let mut size = 0;
    // SAFETY: the address is live, and `size` receives a number.
    let status =
        unsafe { AudioObjectGetPropertyDataSize(object, &address, 0, ptr::null(), &mut size) };
    if status == 0 { Ok(size) } else { Err(status) }
}

/// A property that holds a list of objects.
fn get_objects(object: ObjectId, selector: u32, scope: u32) -> Result<Vec<ObjectId>, OsStatus> {
    let size = size_of_property(object, selector, scope)?;
    let mut objects = vec![UNKNOWN; size as usize / size_of::<ObjectId>()];
    let address = address(selector, scope);
    let mut size = (objects.len() * size_of::<ObjectId>()) as u32;
    // SAFETY: the address is live, and `objects` has room for `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            ptr::null(),
            &mut size,
            objects.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return Err(status);
    }
    // The list may have shrunk since its size was asked.
    objects.truncate(size as usize / size_of::<ObjectId>());
    Ok(objects)
}

/// A CFString this value owns a reference to.
struct CfString(NonNull<c_void>);

impl CfString {
    fn new(text: &str) -> Result<Self, Error> {
        let length = isize::try_from(text.len()).map_err(|_| Error::NoDevice)?;
        // SAFETY: `length` bytes of UTF-8; the result is a new CFString or null.
        let raw = unsafe { CFStringCreateWithBytes(ptr::null(), text.as_ptr(), length, UTF8, 0) };
        // SAFETY: a new CFString, whose reference the caller owns.
        unsafe { Self::owned(raw) }.ok_or(Error::Os {
            call: "CFStringCreateWithBytes",
            code: 0,
        })
    }

    /// # Safety
    /// `raw` is null or a CFString the caller owns a reference to.
    unsafe fn owned(raw: CfRef) -> Option<Self> {
        NonNull::new(raw.cast_mut()).map(Self)
    }

    fn text(&self) -> String {
        let raw = self.0.as_ptr().cast_const();
        // SAFETY: a live CFString.
        let length = unsafe { CFStringGetLength(raw) };
        // SAFETY: no preconditions.
        let most = unsafe { CFStringGetMaximumSizeForEncoding(length, UTF8) };
        let mut buffer = vec![0u8; usize::try_from(most).unwrap_or(0) + 1];
        let size = isize::try_from(buffer.len()).unwrap_or(isize::MAX);
        // SAFETY: a live CFString, and a buffer of `size` bytes.
        let done =
            unsafe { CFStringGetCString(raw, buffer.as_mut_ptr().cast::<c_char>(), size, UTF8) };
        if done == 0 {
            return String::new();
        }
        CStr::from_bytes_until_nul(&buffer)
            .map(|text| text.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

impl Drop for CfString {
    fn drop(&mut self) {
        // SAFETY: gives back the reference this value owns.
        unsafe { CFRelease(self.0.as_ptr().cast_const()) };
    }
}

/// A property that holds a CFString, which the caller is given a reference to.
fn get_string(object: ObjectId, selector: u32) -> Result<String, OsStatus> {
    let raw: CfRef = get(object, selector, SCOPE_GLOBAL)?;
    // SAFETY: the HAL gives the caller a reference to the strings it returns (AudioHardwareBase.h).
    let string = unsafe { CfString::owned(raw) }.ok_or(BAD_SIZE)?;
    Ok(string.text())
}

fn scope(direction: Direction) -> u32 {
    match direction {
        Direction::Input => SCOPE_INPUT,
        Direction::Output => SCOPE_OUTPUT,
    }
}

/// The default device this way: macOS has one default for each, which calls use too.
fn default_device(direction: Direction) -> Result<ObjectId, Error> {
    let selector = match direction {
        Direction::Input => DEFAULT_INPUT,
        Direction::Output => DEFAULT_OUTPUT,
    };
    match get::<u32>(SYSTEM, selector, SCOPE_GLOBAL) {
        Ok(UNKNOWN) => Err(Error::NoDevice),
        Ok(device) => Ok(device),
        Err(status) => Err(error("AudioObjectGetPropertyData", status)),
    }
}

/// The devices that go this way and that the user can see.
fn all(direction: Direction) -> Result<Vec<ObjectId>, Error> {
    let devices = get_objects(SYSTEM, DEVICES, SCOPE_GLOBAL)
        .map_err(|status| error("AudioObjectGetPropertyData", status))?;
    Ok(devices
        .into_iter()
        .filter(|&device| {
            size_of_property(device, STREAMS, scope(direction)).is_ok_and(|size| size > 0)
                && get::<u32>(device, HIDDEN, SCOPE_GLOBAL) != Ok(1)
        })
        .collect())
}

pub(super) fn devices(direction: Direction) -> Result<Vec<Device>, Error> {
    let default = default_device(direction).ok();
    Ok(all(direction)?
        .into_iter()
        // A device that goes while it is asked about is left out.
        .filter_map(|device| {
            Some(Device {
                id: get_string(device, UID).ok()?,
                name: get_string(device, NAME).ok()?,
                default: Some(device) == default,
            })
        })
        .collect())
}

/// The device with this UID, if there is one that goes this way. An error says the HAL did not
/// answer, not that the device is gone.
fn locate(uid: &str, direction: Direction) -> Result<Option<ObjectId>, Error> {
    let uid = CfString::new(uid)?;
    let qualifier = uid.0.as_ptr().cast_const();
    let address = address(TRANSLATE_UID, SCOPE_GLOBAL);
    let mut device = UNKNOWN;
    let mut size = size_of::<ObjectId>() as u32;
    // SAFETY: the address is live; the qualifier is the CFStringRef the property asks for, which
    // outlives the call; `device` has room for `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            &address,
            size_of::<CfRef>() as u32,
            ptr::from_ref(&qualifier).cast(),
            &mut size,
            ptr::from_mut(&mut device).cast(),
        )
    };
    check("AudioObjectGetPropertyData", status)?;
    if device == UNKNOWN {
        return Ok(None);
    }
    let streams = size_of_property(device, STREAMS, scope(direction))
        .map_err(|status| error("AudioObjectGetPropertyDataSize", status))?;
    Ok((streams > 0).then_some(device))
}

/// The device with this UID, to open.
fn find(uid: &str, direction: Direction) -> Result<ObjectId, Error> {
    locate(uid, direction)?.ok_or(Error::NoDevice)
}

/// Whether the HAL says the device is gone; not knowing is not gone.
fn gone(device: ObjectId) -> bool {
    get::<u32>(device, ALIVE, SCOPE_GLOBAL) == Ok(0)
}

classes! {
    CaptureDevice = c"AVCaptureDevice";
}

/// Whether the system's privacy settings keep this process from the microphone. Asked of
/// AVFoundation, which is loaded the first time: linking it would load it, and much under it,
/// into every launch of the app.
fn microphone_denied() -> bool {
    // AVMediaTypeAudio, which lives as long as the process; zero if AVFoundation is not there.
    static AUDIO: OnceLock<usize> = OnceLock::new();
    let audio = *AUDIO.get_or_init(|| {
        let path = c"/System/Library/Frameworks/AVFoundation.framework/AVFoundation";
        // SAFETY: a C string; a system framework, whose initializers are the system's.
        let library = unsafe { dlopen(path.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
        if library.is_null() {
            return 0;
        }
        // SAFETY: a library handle and a C string; the result is the constant's address.
        let symbol = unsafe { dlsym(library, c"AVMediaTypeAudio".as_ptr()) };
        let Some(symbol) = NonNull::new(symbol.cast::<RawId>()) else {
            return 0;
        };
        // SAFETY: the address of an `NSString *const` the framework set when it loaded.
        unsafe { symbol.read() as usize }
    });
    if audio == 0 {
        return false;
    }
    let _pool = Pool::new();
    // SAFETY: the class method takes a media type and returns an AVAuthorizationStatus
    // (NSInteger); the class is there once AVFoundation is.
    let status: isize = unsafe {
        send(
            class::<CaptureDevice>(),
            sel!(c"authorizationStatusForMediaType:"),
            (audio as RawId,),
        )
    };
    // AVAuthorizationStatusRestricted and AVAuthorizationStatusDenied; until the user is asked,
    // opening the microphone asks.
    matches!(status, 1 | 2)
}

/// Streams that hear of changes to the devices.
static LISTENING: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// Tells every stream that the defaults or the devices changed.
static CHANGED: GlobalBlock<ListenerBlockFn> = GlobalBlock::new(changed as ListenerBlockFn);

unsafe extern "C" fn changed(_block: *const c_void, _count: u32, _addresses: *const Address) {
    let streams: Vec<Arc<Shared>> = lock(&LISTENING).iter().filter_map(Weak::upgrade).collect();
    for shared in streams {
        shared.wake(&shared.changed);
    }
}

/// Signs a stream up for changes; the listener is installed once, for the process.
fn watch(shared: &Arc<Shared>) {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        // SAFETY: no preconditions; a global queue lives as long as the process.
        let queue = unsafe { dispatch_get_global_queue(0, 0) };
        for selector in [DEFAULT_INPUT, DEFAULT_OUTPUT, DEVICES] {
            let address = address(selector, SCOPE_GLOBAL);
            // SAFETY: the address is live; the block is a global one, which lives as long as
            // the process. A stream that hears nothing still sees changes within `IDLE`.
            unsafe {
                AudioObjectAddPropertyListenerBlock(
                    SYSTEM,
                    &address,
                    queue,
                    (&raw const CHANGED).cast(),
                )
            };
        }
    });
    let mut streams = lock(&LISTENING);
    streams.retain(|stream| stream.strong_count() > 0);
    streams.push(Arc::downgrade(shared));
}

/// Devices with listeners of ours, and how many units on each want them.
static WATCHED: Mutex<Vec<(ObjectId, usize)>> = Mutex::new(Vec::new());

/// What a device is watched for: its IO running past its deadline, and its rate.
const DEVICE_CHANGES: [u32; 2] = [OVERLOAD, NOMINAL_RATE];

/// Counts a gap for every stream on a device whose IO ran past its deadline, and wakes the
/// streams on a device whose rate changed.
unsafe extern "C" fn device_changed(
    device: ObjectId,
    count: u32,
    addresses: *const Address,
    _client: *mut c_void,
) -> OsStatus {
    let Some(addresses) = NonNull::new(addresses.cast_mut()) else {
        return 0;
    };
    // SAFETY: the HAL passes `count` addresses, live for the call.
    let addresses = unsafe { slice::from_raw_parts(addresses.as_ptr(), count as usize) };
    let overload = addresses.iter().any(|address| address.selector == OVERLOAD);
    let rate = addresses
        .iter()
        .any(|address| address.selector == NOMINAL_RATE);
    // Overloads come on the device's IO thread, which must not wait for the lock. A stream that
    // misses a change of rate this way sees it within `IDLE`.
    let Ok(streams) = LISTENING.try_lock() else {
        return 0;
    };
    for stream in streams.iter().filter_map(Weak::upgrade) {
        if stream.device.load(Ordering::Relaxed) == device {
            if overload {
                eprintln!("DIAG overload on {device}");
                stream.status.add_gap();
            }
            if rate {
                stream.wake(&stream.changed);
            }
        }
    }
    0
}

/// Listens to a device while a unit runs on it. The listener holds no data, so a call that
/// comes after it is removed finds nothing to do.
struct Watched(ObjectId);

impl Watched {
    fn new(device: ObjectId) -> Self {
        let mut devices = lock(&WATCHED);
        match devices.iter_mut().find(|(watched, _)| *watched == device) {
            Some((_, units)) => *units += 1,
            None => {
                for selector in DEVICE_CHANGES {
                    let address = address(selector, SCOPE_GLOBAL);
                    // SAFETY: the address is live; the listener is a plain function.
                    unsafe {
                        AudioObjectAddPropertyListener(
                            device,
                            &address,
                            device_changed,
                            ptr::null_mut(),
                        )
                    };
                }
                devices.push((device, 1));
            }
        }
        Self(device)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        let mut devices = lock(&WATCHED);
        let Some(index) = devices.iter().position(|(watched, _)| *watched == self.0) else {
            return;
        };
        devices[index].1 -= 1;
        if devices[index].1 == 0 {
            devices.swap_remove(index);
            for selector in DEVICE_CHANGES {
                let address = address(selector, SCOPE_GLOBAL);
                // SAFETY: the address is live; the same listener as added.
                unsafe {
                    AudioObjectRemovePropertyListener(
                        self.0,
                        &address,
                        device_changed,
                        ptr::null_mut(),
                    )
                };
            }
        }
    }
}

/// What a stream's thread found when it woke.
#[derive(Debug, Clone, Copy)]
struct Woke {
    stop: bool,
    /// The unit failed, or the callback panicked.
    broken: bool,
    /// Nothing happened for `IDLE`.
    idle: bool,
}

/// What a stream's thread, its unit's calls and the stream share. Whatever wakes the thread
/// sets a flag and unparks it, which takes no lock, so the IO thread may do it too.
#[derive(Debug, Default)]
struct Shared {
    status: Status,
    /// The device the stream runs on now, or `UNKNOWN`.
    device: AtomicU32,
    /// Set by the drop: no call comes after it.
    stop: AtomicBool,
    /// Set once the callback panicked: it is not called again.
    dead: AtomicBool,
    /// The defaults or the devices changed.
    changed: AtomicBool,
    /// The unit failed, or the callback panicked.
    broken: AtomicBool,
    /// The most frames a unit asked for at once, which the next one is made to take.
    most_frames: AtomicU32,
    /// The stream's thread, once it runs.
    thread: OnceLock<Thread>,
    /// The stream's thread, for a drop to join.
    handle: Mutex<Option<JoinHandle<()>>>,
    /// Set by a drop in a callback, which does not join: the thread then detaches itself, as
    /// detaching takes a lock the IO thread must not wait for.
    abandoned: AtomicBool,
}

impl Shared {
    /// Wakes the thread. An unpark before the thread parks is kept, so no wake is lost.
    fn wake(&self, flag: &AtomicBool) {
        flag.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }

    fn alarm(&self) {
        self.wake(&self.broken);
    }

    /// Waits for something to wake the thread, for `timeout` at most, and says what.
    fn wait(&self, timeout: Duration) -> Woke {
        let deadline = Instant::now() + timeout;
        let mut idle = false;
        loop {
            if self.stop.load(Ordering::SeqCst)
                || self.changed.load(Ordering::SeqCst)
                || self.broken.load(Ordering::SeqCst)
            {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                idle = true;
                break;
            }
            thread::park_timeout(deadline - now);
        }
        // Whatever changed, the thread looks at all of it; stop stays set.
        self.changed.store(false, Ordering::SeqCst);
        Woke {
            stop: self.stop.load(Ordering::SeqCst),
            broken: self.broken.swap(false, Ordering::SeqCst),
            idle,
        }
    }
}

thread_local! {
    /// Whether this thread is in a stream's callback now.
    static CALLING: Cell<bool> = const { Cell::new(false) };
}

enum Callback {
    Input(OnInput),
    Output(OnOutput),
}

/// A running stream: what it shares with its thread.
#[derive(Debug)]
pub(super) struct Stream {
    shared: Arc<Shared>,
}

impl Stream {
    pub(super) fn status(&self) -> &Status {
        &self.shared.status
    }

    /// Whether the stream was told to stop.
    #[cfg(test)]
    pub(super) fn stop_signal(&self) -> impl Fn() -> bool + Send + 'static {
        let shared = Arc::clone(&self.shared);
        move || shared.stop.load(Ordering::SeqCst)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // A callback runs on the device's IO thread, which the stream's thread waits for as it
        // stops the unit, and streams on one device share that thread: a callback that waited
        // here could wait for itself. The stream's thread stops it on its own then.
        let calling = CALLING.get();
        if calling {
            self.shared.abandoned.store(true, Ordering::SeqCst);
        }
        self.shared.wake(&self.shared.stop);
        if calling {
            return;
        }
        if let Some(thread) = lock(&self.shared.handle).take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn capture(config: &Config, on_input: OnInput) -> Result<Stream, Error> {
    if microphone_denied() {
        return Err(Error::Denied);
    }
    start(config, Direction::Input, Callback::Input(on_input))
}

pub(super) fn play(config: &Config, on_output: OnOutput) -> Result<Stream, Error> {
    start(config, Direction::Output, Callback::Output(on_output))
}

fn start(config: &Config, direction: Direction, callback: Callback) -> Result<Stream, Error> {
    let shared = Arc::new(Shared::default());
    let (started, result) = sync_channel(1);
    let thread = thread::Builder::new()
        .name("duydas-audio".into())
        .spawn({
            let (config, shared) = (config.clone(), Arc::clone(&shared));
            move || run(&config, direction, callback, &shared, &started)
        })
        .map_err(|_| Error::Os {
            call: "pthread_create",
            code: 0,
        })?;
    *lock(&shared.handle) = Some(thread);
    let stream = Stream { shared };
    // A thread that ended without a word panicked.
    result.recv().unwrap_or(Err(Error::Panicked))?;
    Ok(stream)
}

/// The device a stream is for, as it is now.
fn target(config: &Config, direction: Direction) -> Result<ObjectId, Error> {
    match &config.device {
        Some(uid) => find(uid, direction),
        None => default_device(direction),
    }
}

/// The stream's thread: opens the unit, tells `started` how that went, then keeps it running
/// until the stream stops.
fn run(
    config: &Config,
    direction: Direction,
    callback: Callback,
    shared: &Arc<Shared>,
    started: &SyncSender<Result<(), Error>>,
) {
    // The first wait sets up what an unpark signals, which may allocate: done here, before
    // anything can unpark this thread, it is never an IO thread that does it.
    thread::park_timeout(Duration::from_nanos(1));
    let _ = shared.thread.set(thread::current());
    watch(shared);
    let mut callback = Some(callback);
    let opened = target(config, direction)
        .and_then(|device| Unit::open(device, direction, config.channels, shared, &mut callback));
    let unit = match opened {
        Ok(unit) => unit,
        Err(error) => {
            let _ = started.send(Err(error));
            return;
        }
    };
    let _ = started.send(Ok(()));
    let mut on = unit.device;
    let mut unit = Some(unit);
    // Calls seen when the thread last looked.
    let mut seen = 0;
    // A named device that went, or a callback that panicked, leaves the stream stopped.
    let mut over = false;
    // A unit that failed is opened again, even when that waits for a round the HAL answers.
    let mut redo = false;
    // Units in a row that opened stale.
    let mut settling = 0;
    loop {
        let woke = shared.wait(if redo && settling > 0 { SETTLE } else { IDLE });
        if woke.broken || woke.idle {
            eprintln!("DIAG woke {woke:?}");
        }
        redo |= woke.broken;
        if woke.stop {
            break;
        }
        if over {
            continue;
        }
        // Before anything else: a panic stops the stream, whatever else happened.
        if shared.dead.load(Ordering::SeqCst) {
            close(&mut unit, &mut callback);
            shared.status.set_failed(Some(Error::Panicked));
            over = true;
            continue;
        }
        let want = match &config.device {
            Some(uid) => match locate(uid, direction) {
                Ok(Some(device)) if !gone(device) => Ok(device),
                Ok(_) => {
                    close(&mut unit, &mut callback);
                    // A callback that panicked as the unit closed says so first.
                    let failure = if shared.dead.load(Ordering::SeqCst) {
                        Error::Panicked
                    } else {
                        Error::Lost
                    };
                    shared.status.set_failed(Some(failure));
                    over = true;
                    continue;
                }
                // The HAL did not answer; the thread looks again at the next wake.
                Err(_) => continue,
            },
            None => default_device(direction),
        };
        let runs = unit.as_ref().is_some_and(|unit| {
            !redo && unit.current() && (!woke.idle || unit.called_since(&mut seen))
        });
        if runs && want.as_ref().ok() == unit.as_ref().map(|unit| &unit.device) {
            continue;
        }
        redo = false;
        close(&mut unit, &mut callback);
        // A drop that came meanwhile must not see the unit open again.
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        // A callback that panicked as the unit closed stops the stream, rather than reopening.
        if shared.dead.load(Ordering::SeqCst) {
            shared.status.set_failed(Some(Error::Panicked));
            over = true;
            continue;
        }
        // Whatever the old unit's calls reported is over with it.
        shared.broken.store(false, Ordering::SeqCst);
        let opened = want.and_then(|device| {
            Unit::open(device, direction, config.channels, shared, &mut callback)
        });
        match opened {
            Ok(opened) => {
                eprintln!(
                    "DIAG open {:?} device {} unit rate {:?} nominal {:?} format {:?} current {} settling {}",
                    direction,
                    opened.device,
                    opened.rate,
                    get::<f64>(opened.device, NOMINAL_RATE, SCOPE_GLOBAL),
                    opened.get_format(UNIT_SCOPE_INPUT, INPUT_BUS).map(|f| f.rate),
                    opened.current(),
                    settling
                );
                // Past the tries, the stream goes on as it is and looks every `IDLE`.
                if opened.current() {
                    settling = 0;
                } else if settling < SETTLE_TRIES {
                    settling += 1;
                    redo = true;
                }
                if opened.device != on {
                    shared.status.add_move();
                    on = opened.device;
                }
                seen = 0;
                // A callback that already panicked on it is seen at the next wake.
                if !shared.dead.load(Ordering::SeqCst) {
                    shared.status.set_failed(None);
                }
                unit = Some(opened);
            }
            Err(error) => shared.status.set_failed(Some(error)),
        }
    }
    close(&mut unit, &mut callback);
    if shared.abandoned.load(Ordering::SeqCst) {
        // Its own handle, which no one joins: dropping it detaches this thread.
        drop(lock(&shared.handle).take());
    }
}

/// Closes the unit, if one is open, and takes the callback back from it.
fn close(unit: &mut Option<Unit>, callback: &mut Option<Callback>) {
    if let Some(back) = unit.take().and_then(Unit::close) {
        *callback = Some(back);
    }
}

/// What a unit's calls work with. Shared between the stream's thread and the IO thread, so
/// everything in it is atomic or behind the lock.
struct Io {
    shared: Arc<Shared>,
    /// The callback's channels.
    channels: usize,
    /// Set when a mono device plays a stereo stream: the unit gets the two sides mixed.
    downmix: AtomicBool,
    unit: AtomicPtr<c_void>,
    /// Set before the unit stops: a call that sees it returns at once.
    closed: AtomicBool,
    /// Calls under way.
    busy: AtomicU32,
    /// Calls so far.
    calls: AtomicU64,
    pieces: Mutex<Pieces>,
}

/// Fields drop in order: the converter goes before the buffers it may still read.
struct Pieces {
    converter: Option<Converter>,
    /// Set when the converter failed: it may hold on to `scratch`, so nothing more is rendered
    /// into it until the unit is opened again.
    halted: bool,
    callback: Option<Callback>,
    /// Input as the unit renders it, at the device's rate; or output, where the unit's buffer
    /// cannot take the callback's samples as they are.
    scratch: Vec<f32>,
    /// Input converted to 48 kHz.
    converted: Vec<f32>,
}

/// A call under way, counted in `busy` until it is dropped.
struct Call<'a> {
    io: &'a Io,
    pieces: Option<MutexGuard<'a, Pieces>>,
}

impl Io {
    /// Starts a call, unless the unit is closing.
    fn enter(&self) -> Option<Call<'_>> {
        self.busy.fetch_add(1, Ordering::SeqCst);
        let mut call = Call {
            io: self,
            pieces: None,
        };
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        self.calls.fetch_add(1, Ordering::Relaxed);
        // Only a closing unit's thread takes the lock, once `closed` is set.
        call.pieces = Some(self.pieces.try_lock().ok()?);
        Some(call)
    }

    /// Runs the callback, unless the stream stopped or the callback panicked before; says
    /// whether it returned.
    fn call(&self, run: impl FnOnce()) -> bool {
        let shared = &self.shared;
        if shared.stop.load(Ordering::SeqCst) || shared.dead.load(Ordering::SeqCst) {
            return false;
        }
        CALLING.set(true);
        let result = panic::catch_unwind(AssertUnwindSafe(run));
        CALLING.set(false);
        match result {
            Ok(()) => true,
            Err(payload) => {
                // Its destructor might panic too, and nothing here could catch that.
                mem::forget(payload);
                // The stream's thread reports it: the failure takes a lock.
                shared.dead.store(true, Ordering::SeqCst);
                shared.alarm();
                false
            }
        }
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        drop(self.pieces.take());
        // Last: once no call is under way, the closing thread may free the `Io`.
        self.io.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The `Io` a unit's call was given.
///
/// # Safety
/// `io` is the reference the unit was given: an `Io` that lives until the unit is disposed.
unsafe fn io_of<'a>(io: *mut c_void) -> Option<&'a Io> {
    // SAFETY: the caller's promise; the `Io` is only ever shared.
    NonNull::new(io.cast::<Io>()).map(|io| unsafe { io.as_ref() })
}

/// A call for more frames than the unit said it would ask for: a gap, and the stream's thread
/// opens the unit again with room for them.
fn overflow(io: &Io, frames: usize) {
    eprintln!("DIAG overflow {frames}");
    let frames = u32::try_from(frames).unwrap_or(u32::MAX);
    io.shared.most_frames.fetch_max(frames, Ordering::Relaxed);
    io.shared.status.add_gap();
    io.shared.alarm();
}

/// The unit's output callback: fills the buffer the unit lends.
unsafe extern "C" fn render(
    io: *mut c_void,
    _flags: *mut u32,
    _time: *const TimeStamp,
    _bus: u32,
    frames: u32,
    data: *mut BufferList,
) -> OsStatus {
    // SAFETY: the unit passes the reference it was given.
    let Some(io) = (unsafe { io_of(io) }) else {
        return 0;
    };
    let Some(mut list) = NonNull::new(data) else {
        return 0;
    };
    // SAFETY: the unit lends the list for this call.
    let list = unsafe { list.as_mut() };
    if list.count == 0 {
        return 0;
    }
    let buffer = list.buffers[0];
    let Some(data) = NonNull::new(buffer.data.cast::<u8>()) else {
        return 0;
    };
    let bytes = buffer.bytes as usize;
    // SAFETY: the unit's buffer holds `bytes` bytes for this call; silence until filled.
    unsafe { data.write_bytes(0, bytes) };
    let Some(mut call) = io.enter() else {
        return 0;
    };
    let Some(pieces) = call.pieces.as_deref_mut() else {
        return 0;
    };
    let Pieces {
        callback: Some(Callback::Output(callback)),
        scratch,
        ..
    } = pieces
    else {
        return 0;
    };
    let frames = frames as usize;
    let downmix = io.downmix.load(Ordering::Relaxed);
    // What the unit takes: one sample a frame when mixed down.
    let given = (bytes / size_of::<f32>()).min(frames * if downmix { 1 } else { io.channels });
    let frames = if downmix { given } else { given / io.channels };
    let wanted = frames * io.channels;
    let returned = if !downmix && data.cast::<f32>().is_aligned() {
        // SAFETY: `wanted` floats of the buffer, zeroed above, which nothing else touches
        // until the call returns.
        let out = unsafe { slice::from_raw_parts_mut(data.cast::<f32>().as_ptr(), wanted) };
        io.call(|| callback(out))
    } else if let Some(out) = scratch.get_mut(..wanted) {
        out.fill(0.0);
        let returned = io.call(|| callback(out));
        if downmix {
            for frame in 0..frames {
                out[frame] = (out[frame * 2] + out[frame * 2 + 1]) * 0.5;
            }
        }
        // Whole frames only; a partial one at the end stays silent.
        let written = if downmix { frames } else { wanted };
        // SAFETY: `written` floats are no more than `given`, which fit the buffer, and no more
        // than `out` holds; `scratch` does not overlap the buffer.
        unsafe {
            ptr::copy_nonoverlapping(
                out.as_ptr().cast::<u8>(),
                data.as_ptr(),
                written * size_of::<f32>(),
            )
        };
        returned
    } else {
        overflow(io, frames);
        false
    };
    if returned {
        io.shared.status.add_frames(frames as u64);
    }
    0
}

/// The unit's input callback: renders what the device recorded, converts it to 48 kHz, and
/// passes it on.
unsafe extern "C" fn input(
    io: *mut c_void,
    flags: *mut u32,
    time: *const TimeStamp,
    _bus: u32,
    frames: u32,
    _data: *mut BufferList,
) -> OsStatus {
    // SAFETY: the unit passes the reference it was given.
    let Some(io) = (unsafe { io_of(io) }) else {
        return 0;
    };
    let Some(mut call) = io.enter() else {
        return 0;
    };
    let Some(pieces) = call.pieces.as_deref_mut() else {
        return 0;
    };
    let Pieces {
        converter,
        halted: halted @ false,
        callback: Some(Callback::Input(callback)),
        scratch,
        converted,
    } = pieces
    else {
        return 0;
    };
    let wanted = frames as usize * io.channels;
    let Some(rendered) = scratch.get_mut(..wanted) else {
        overflow(io, frames as usize);
        return 0;
    };
    let mut list = BufferList {
        count: 1,
        buffers: [Buffer {
            channels: io.channels as u32,
            bytes: size_of_val(rendered) as u32,
            data: rendered.as_mut_ptr().cast(),
        }],
    };
    let unit = io.unit.load(Ordering::Relaxed);
    // SAFETY: the unit calling; the list points at `wanted` floats, which stay put until the
    // call returns; the flags and the time are the ones the unit passed.
    let status = unsafe { AudioUnitRender(unit, flags, time, INPUT_BUS, frames, &mut list) };
    if status != 0 {
        eprintln!("DIAG render error {status}");
        io.shared.alarm();
        return 0;
    }
    let mut pass = |samples: &[f32]| {
        if io.call(|| callback(samples)) {
            io.shared
                .status
                .add_frames((samples.len() / io.channels) as u64);
        }
    };
    match converter {
        None => pass(rendered),
        Some(converter) => {
            if let Err(status) = converter.convert(rendered, converted, pass) {
                eprintln!("DIAG convert error {status}");
                *halted = true;
                io.shared.alarm();
            }
        }
    }
    0
}

/// An AUHAL unit on a device, running, with what its calls work with.
struct Unit {
    raw: Option<NonNull<c_void>>,
    device: ObjectId,
    initialized: bool,
    /// The device's rate when the unit opened, for input: the converter is made for it.
    rate: Option<f64>,
    /// What the unit's calls get as their reference: made by `Box::into_raw`, freed once the
    /// unit is disposed of.
    io: Option<NonNull<Io>>,
    watched: Option<Watched>,
}

/// The client side's format: 32-bit float, interleaved.
fn format(rate: f64, channels: u16) -> StreamFormat {
    let bytes = u32::from(channels) * size_of::<f32>() as u32;
    StreamFormat {
        rate,
        format: LINEAR_PCM,
        flags: FLOAT | PACKED,
        bytes_per_packet: bytes,
        frames_per_packet: 1,
        bytes_per_frame: bytes,
        channels: u32::from(channels),
        bits: 32,
        reserved: 0,
    }
}

impl Unit {
    /// Opens a unit on a device and starts it, with the callback, which comes back on failure.
    fn open(
        device: ObjectId,
        direction: Direction,
        channels: u16,
        shared: &Arc<Shared>,
        callback: &mut Option<Callback>,
    ) -> Result<Self, Error> {
        let description = ComponentDescription {
            kind: UNIT_OUTPUT,
            subtype: UNIT_HAL,
            manufacturer: APPLE,
            flags: 0,
            flags_mask: 0,
        };
        // SAFETY: the description is live; null starts the search.
        let component = unsafe { AudioComponentFindNext(ptr::null_mut(), &description) };
        if component.is_null() {
            return Err(Error::Os {
                call: "AudioComponentFindNext",
                code: 0,
            });
        }
        let mut raw = ptr::null_mut();
        // SAFETY: a component the system found; `raw` receives the instance.
        let status = unsafe { AudioComponentInstanceNew(component, &mut raw) };
        check("AudioComponentInstanceNew", status)?;
        let raw = NonNull::new(raw).ok_or(Error::Os {
            call: "AudioComponentInstanceNew",
            code: 0,
        })?;
        let io = Box::new(Io {
            shared: Arc::clone(shared),
            channels: usize::from(channels),
            downmix: AtomicBool::new(false),
            unit: AtomicPtr::new(raw.as_ptr()),
            closed: AtomicBool::new(false),
            busy: AtomicU32::new(0),
            calls: AtomicU64::new(0),
            pieces: Mutex::new(Pieces {
                converter: None,
                halted: false,
                callback: None,
                scratch: Vec::new(),
                converted: Vec::new(),
            }),
        });
        let mut unit = Self {
            raw: Some(raw),
            device,
            initialized: false,
            rate: None,
            io: Some(NonNull::from(Box::leak(io))),
            watched: None,
        };
        match unit.start(direction, channels, shared, callback) {
            Ok(()) => Ok(unit),
            Err(error) => {
                if let Some(back) = unit.shut() {
                    *callback = Some(back);
                }
                Err(error)
            }
        }
    }

    fn raw(&self) -> *mut c_void {
        self.raw.map_or(ptr::null_mut(), NonNull::as_ptr)
    }

    /// The unit's `Io`, until it is shut.
    fn io(&self) -> Option<&Io> {
        // SAFETY: the unit owns the `Io` until `shut` takes it, and only ever shares it.
        self.io.map(|io| unsafe { io.as_ref() })
    }

    fn set<T>(&self, property: u32, scope: u32, element: u32, value: &T) -> Result<(), Error> {
        self.set_bytes(
            property,
            scope,
            element,
            ptr::from_ref(value).cast(),
            size_of::<T>(),
        )
    }

    fn set_slice<T>(
        &self,
        property: u32,
        scope: u32,
        element: u32,
        value: &[T],
    ) -> Result<(), Error> {
        self.set_bytes(
            property,
            scope,
            element,
            value.as_ptr().cast(),
            size_of_val(value),
        )
    }

    fn set_bytes(
        &self,
        property: u32,
        scope: u32,
        element: u32,
        value: *const c_void,
        size: usize,
    ) -> Result<(), Error> {
        // SAFETY: a live unit, and a value of `size` bytes that outlives the call.
        let status = unsafe {
            AudioUnitSetProperty(self.raw(), property, scope, element, value, size as u32)
        };
        check("AudioUnitSetProperty", status)
    }

    fn get<T: Plain + Default>(&self, property: u32, scope: u32, element: u32) -> Result<T, Error> {
        let mut value = T::default();
        let mut size = size_of::<T>() as u32;
        // SAFETY: a live unit, and room for `size` bytes.
        let status = unsafe {
            AudioUnitGetProperty(
                self.raw(),
                property,
                scope,
                element,
                ptr::from_mut(&mut value).cast(),
                &mut size,
            )
        };
        check("AudioUnitGetProperty", status)?;
        if size as usize == size_of::<T>() {
            Ok(value)
        } else {
            Err(error("AudioUnitGetProperty", BAD_SIZE))
        }
    }

    fn start(
        &mut self,
        direction: Direction,
        channels: u16,
        shared: &Shared,
        callback: &mut Option<Callback>,
    ) -> Result<(), Error> {
        let Some(io) = self.io else {
            return Err(Error::Lost);
        };
        let (bus, device_side, client_side) = match direction {
            Direction::Input => (INPUT_BUS, UNIT_SCOPE_INPUT, UNIT_SCOPE_OUTPUT),
            Direction::Output => (OUTPUT_BUS, UNIT_SCOPE_OUTPUT, UNIT_SCOPE_INPUT),
        };
        if direction == Direction::Input {
            self.set(ENABLE_IO, UNIT_SCOPE_INPUT, INPUT_BUS, &1u32)?;
            self.set(ENABLE_IO, UNIT_SCOPE_OUTPUT, OUTPUT_BUS, &0u32)?;
        }
        self.set(
            CURRENT_DEVICE,
            UNIT_SCOPE_GLOBAL,
            ELEMENT_MAIN,
            &self.device,
        )?;
        let hardware = self.get_format(device_side, bus)?;
        // The unit converts rates on the way out but not on the way in (TN2091): input comes at
        // the device's rate, and the converter here takes it to 48 kHz.
        let rate = match direction {
            Direction::Input => hardware.rate,
            Direction::Output => f64::from(RATE),
        };
        // The unit would give a mono device only the left side of a stereo stream.
        let downmix = direction == Direction::Output && channels == 2 && hardware.channels == 1;
        let client = if downmix { 1 } else { channels };
        self.set(STREAM_FORMAT, client_side, bus, &format(rate, client))?;
        self.map_channels(direction, client, hardware.channels)?;
        let reference = RenderCallback {
            proc_: match direction {
                Direction::Input => input,
                Direction::Output => render,
            },
            ref_con: io.as_ptr().cast(),
        };
        match direction {
            Direction::Input => self.set(
                SET_INPUT_CALLBACK,
                UNIT_SCOPE_GLOBAL,
                ELEMENT_MAIN,
                &reference,
            )?,
            Direction::Output => {
                self.set(
                    SET_RENDER_CALLBACK,
                    UNIT_SCOPE_INPUT,
                    OUTPUT_BUS,
                    &reference,
                )?;
            }
        }
        // SAFETY: a live unit, set up.
        check("AudioUnitInitialize", unsafe {
            AudioUnitInitialize(self.raw())
        })?;
        self.initialized = true;
        let most = self
            .get::<u32>(MAX_FRAMES, UNIT_SCOPE_GLOBAL, ELEMENT_MAIN)
            .unwrap_or(0)
            .max(get::<u32>(self.device, BUFFER_FRAMES, SCOPE_GLOBAL).unwrap_or(0))
            .max(shared.most_frames.load(Ordering::Relaxed))
            .max(MIN_FRAMES);
        if direction == Direction::Input {
            // The rate the converter is made for; one that changed since is seen as stale.
            self.rate = Some(hardware.rate);
        }
        let Some(io) = self.io() else {
            return Err(Error::Lost);
        };
        io.downmix.store(downmix, Ordering::Relaxed);
        {
            let mut pieces = lock(&io.pieces);
            pieces.scratch = vec![0.0; most as usize * usize::from(channels)];
            if direction == Direction::Input && rate != f64::from(RATE) {
                pieces.converter = Some(Converter::new(rate, channels)?);
                let out = (f64::from(most) * f64::from(RATE) / rate).ceil() as usize;
                pieces.converted = vec![0.0; out * usize::from(channels)];
            }
            pieces.callback = callback.take();
        }
        shared.status.set_buffer(self.buffer(direction));
        self.watched = Some(Watched::new(self.device));
        shared.device.store(self.device, Ordering::Relaxed);
        // SAFETY: a live unit, initialized.
        check("AudioOutputUnitStart", unsafe {
            AudioOutputUnitStart(self.raw())
        })
    }

    fn get_format(&self, scope: u32, bus: u32) -> Result<StreamFormat, Error> {
        let mut format = StreamFormat::default();
        let mut size = size_of::<StreamFormat>() as u32;
        // SAFETY: a live unit, and room for `size` bytes.
        let status = unsafe {
            AudioUnitGetProperty(
                self.raw(),
                STREAM_FORMAT,
                scope,
                bus,
                ptr::from_mut(&mut format).cast(),
                &mut size,
            )
        };
        check("AudioUnitGetProperty", status)?;
        Ok(format)
    }

    /// Routes the unit's channels to the device's own pair for stereo: mono goes to both sides,
    /// as the unit would otherwise give it to the first channel only.
    fn map_channels(&self, direction: Direction, channels: u16, device: u32) -> Result<(), Error> {
        let device = device.max(1) as usize;
        // 1-based; a device that does not say has its first two.
        let pair = get::<[u32; 2]>(self.device, STEREO_PAIR, scope(direction)).unwrap_or([1, 2]);
        let on_device = |side: usize| -> Option<usize> {
            let channel = pair[side] as usize;
            (1..=device).contains(&channel).then(|| channel - 1)
        };
        match direction {
            // As many entries as the device has channels: which of the unit's each plays.
            Direction::Output => {
                let mut map = vec![-1i32; device];
                for side in 0..2 {
                    if let Some(channel) = on_device(side) {
                        map[channel] = if channels == 1 { 0 } else { side as i32 };
                    }
                }
                self.set_slice(CHANNEL_MAP, UNIT_SCOPE_OUTPUT, OUTPUT_BUS, &map)
            }
            // As many entries as the unit's: which of the device's each records.
            Direction::Input => {
                let map: Vec<i32> = (0..usize::from(channels))
                    .map(|side| on_device(side).or_else(|| on_device(0)).unwrap_or(0) as i32)
                    .collect();
                self.set_slice(CHANNEL_MAP, UNIT_SCOPE_OUTPUT, INPUT_BUS, &map)
            }
        }
    }

    /// How long audio waits in the device's buffer: its IO buffer and the safety offset, at its
    /// rate.
    fn buffer(&self, direction: Direction) -> Duration {
        let frames = get::<u32>(self.device, BUFFER_FRAMES, SCOPE_GLOBAL).unwrap_or(0)
            + get::<u32>(self.device, SAFETY_OFFSET, scope(direction)).unwrap_or(0);
        match get::<f64>(self.device, NOMINAL_RATE, SCOPE_GLOBAL) {
            Ok(rate) if rate > 0.0 => Duration::from_secs_f64(f64::from(frames) / rate),
            _ => Duration::ZERO,
        }
    }

    /// Whether the device may still be there, at the rate the unit was made for.
    fn current(&self) -> bool {
        !gone(self.device)
            && self.rate.is_none_or(|rate| {
                get::<f64>(self.device, NOMINAL_RATE, SCOPE_GLOBAL)
                    .ok()
                    .is_none_or(|now| now == rate)
            })
    }

    /// Whether the unit was called since the thread last looked, or is in a call now.
    fn called_since(&self, seen: &mut u64) -> bool {
        let Some(io) = self.io() else {
            return false;
        };
        let calls = io.calls.load(Ordering::Relaxed);
        let called = calls != *seen || io.busy.load(Ordering::SeqCst) > 0;
        *seen = calls;
        called
    }

    /// Stops and disposes of the unit, and gives back the callback.
    fn close(mut self) -> Option<Callback> {
        self.shut()
    }

    /// Stops and disposes of the unit, frees its `Io` once no call can come, and gives back
    /// the callback.
    fn shut(&mut self) -> Option<Callback> {
        let io = self.io.take()?;
        // SAFETY: the unit owns the `Io` and only ever shares it.
        let shared_io = unsafe { io.as_ref() };
        shared_io.closed.store(true, Ordering::SeqCst);
        // A call that began before `closed` was set may still run, and render from the unit.
        let drain = || {
            while shared_io.busy.load(Ordering::SeqCst) > 0 {
                thread::sleep(Duration::from_millis(1));
            }
        };
        let mut done = true;
        if let Some(raw) = self.raw.take() {
            // SAFETY: a live unit; stopping one that did not start does nothing.
            done &= unsafe { AudioOutputUnitStop(raw.as_ptr()) } == 0;
            drain();
            if self.initialized {
                // SAFETY: a live unit, initialized, with no call of ours under way.
                unsafe { AudioUnitUninitialize(raw.as_ptr()) };
            }
            // SAFETY: a live unit, which is not used again.
            done &= unsafe { AudioComponentInstanceDispose(raw.as_ptr()) } == 0;
        }
        self.watched = None;
        shared_io.shared.device.store(UNKNOWN, Ordering::Relaxed);
        drain();
        let callback = lock(&shared_io.pieces).callback.take();
        if done {
            // SAFETY: made by `Box::leak` in `open`; the unit that called with it stopped and
            // is gone, and no call is under way.
            drop(unsafe { Box::from_raw(io.as_ptr()) });
        }
        // Otherwise a unit that did not stop might still call with it, and it is left to live.
        callback
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        self.shut();
    }
}

/// Converts input from the device's rate to 48 kHz.
struct Converter {
    raw: NonNull<c_void>,
    channels: usize,
}

// SAFETY: an AudioConverter may be used from any thread, one at a time; it lives in the pieces'
// mutex, which sees to that.
unsafe impl Send for Converter {}

/// What the converter is given in one call.
struct Pending {
    data: *const f32,
    frames: u32,
    channels: u32,
}

impl Converter {
    fn new(from: f64, channels: u16) -> Result<Self, Error> {
        let mut raw: RawConverter = ptr::null_mut();
        let (from, to) = (format(from, channels), format(f64::from(RATE), channels));
        // SAFETY: two live formats; `raw` receives the converter.
        let status = unsafe { AudioConverterNew(&from, &to, &mut raw) };
        check("AudioConverterNew", status)?;
        let raw = NonNull::new(raw).ok_or(Error::Os {
            call: "AudioConverterNew",
            code: 0,
        })?;
        Ok(Self {
            raw,
            channels: usize::from(channels),
        })
    }

    /// Converts `input`, passing what it makes to `pass` a piece of `output` at a time.
    /// Returns once the converter has asked for more than `input`: until then it may still
    /// read it.
    fn convert(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        mut pass: impl FnMut(&[f32]),
    ) -> Result<(), OsStatus> {
        let channels = self.channels;
        let mut pending = Pending {
            data: input.as_ptr(),
            frames: (input.len() / channels) as u32,
            channels: channels as u32,
        };
        loop {
            let mut frames = (output.len() / channels) as u32;
            let mut list = BufferList {
                count: 1,
                buffers: [Buffer {
                    channels: channels as u32,
                    bytes: size_of_val(output) as u32,
                    data: output.as_mut_ptr().cast(),
                }],
            };
            // SAFETY: `supply` reads `pending`, which outlives the call; the list points at
            // `output`, which has room for `frames` frames.
            let status = unsafe {
                AudioConverterFillComplexBuffer(
                    self.raw.as_ptr(),
                    supply,
                    ptr::from_mut(&mut pending).cast(),
                    &mut frames,
                    &mut list,
                    ptr::null_mut(),
                )
            };
            if status != 0 && status != DRY {
                return Err(status);
            }
            let made = (frames as usize * channels).min(output.len());
            if made > 0 {
                pass(&output[..made]);
            }
            match status {
                DRY => return Ok(()),
                // The output filled up before the converter asked for more: it goes on.
                _ if made > 0 => {}
                // Nothing made and nothing asked for: the converter might still hold the input.
                _ => return Err(status),
            }
        }
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        // SAFETY: a converter this value made, not used again.
        unsafe { AudioConverterDispose(self.raw.as_ptr()) };
    }
}

/// Gives the converter what is pending, once; then says there is no more for now.
unsafe extern "C" fn supply(
    _converter: RawConverter,
    frames: *mut u32,
    data: *mut BufferList,
    _descriptions: *mut *mut c_void,
    pending: *mut c_void,
) -> OsStatus {
    let (Some(mut frames), Some(mut list), Some(mut pending)) = (
        NonNull::new(frames),
        NonNull::new(data),
        NonNull::new(pending.cast::<Pending>()),
    ) else {
        return DRY;
    };
    // SAFETY: the converter passes a count of its own for this call.
    let frames = unsafe { frames.as_mut() };
    // SAFETY: the converter passes a buffer list of its own for this call.
    let list = unsafe { list.as_mut() };
    // SAFETY: `convert` passes its `Pending`, which outlives the conversion.
    let pending = unsafe { pending.as_mut() };
    if pending.frames == 0 || list.count == 0 {
        *frames = 0;
        return DRY;
    }
    list.buffers[0] = Buffer {
        channels: pending.channels,
        bytes: pending.frames * pending.channels * size_of::<f32>() as u32,
        // The converter only reads it.
        data: pending.data.cast_mut().cast(),
    };
    *frames = pending.frames;
    pending.frames = 0;
    0
}
