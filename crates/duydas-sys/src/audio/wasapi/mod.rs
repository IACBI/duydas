//! Audio through WASAPI, in shared mode (ADR 0043).
//!
//! Each stream has a thread of its own, in COM's multithreaded apartment, raised to the
//! multimedia class scheduler's "Pro Audio" task. The audio engine converts between 48 kHz float
//! and the device's own format, and signals an event each time the stream has a period to take
//! or give.

mod ffi;
#[cfg(test)]
pub(super) mod tests;

use std::panic::{self, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use self::ffi::{
    Api, BUFFERFLAGS_DATA_DISCONTINUITY, BUFFERFLAGS_SILENT, CAPTURE, CATEGORY_OTHER, CLSCTX_ALL,
    CLSID_ENUMERATOR, COINIT_MULTITHREADED, COMMUNICATIONS, Capture, Client, Client2,
    ClientProperties, CloseHandle, Collection, CreateEventW, DEVICE_STATE_ACTIVE, E_DEVICE_IN_USE,
    E_DEVICE_INVALIDATED, E_NOTFOUND, E_SERVICE_NOT_RUNNING, Enumerator, FRIENDLY_NAME,
    GetLastError, IID_CAPTURE, IID_CLIENT, IID_CLIENT2, IID_ENUMERATOR, IID_NOTIFICATION,
    IID_RENDER, MmDevice, Notification, PropVariant, PropertyKey, PropertyStore, RENDER,
    ReferenceTime, Render, SHAREMODE_SHARED, STGM_READ, STREAMFLAGS_AUTOCONVERTPCM,
    STREAMFLAGS_EVENTCALLBACK, STREAMFLAGS_LOOPBACK, STREAMFLAGS_SRC_DEFAULT_QUALITY,
    STREAMOPTIONS_RAW, SetEvent, VT_LPWSTR, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    WaitForMultipleObjects, WaitForSingleObject, WaveFormat,
};
use super::{Config, Device, Direction, Error, OnInput, OnOutput, RATE, Status};
use crate::com::{
    Com, E_ACCESSDENIED, E_NOINTERFACE, E_POINTER, Guid, Handle, Hresult, IID_UNKNOWN, Interface,
    S_FALSE, S_OK, This, Unknown,
};

/// How much audio the engine can hold for a stream, in 100-nanosecond units: two of its usual
/// 10 ms periods. Playback fills only a part of it until it has run dry once (`queue`).
const BUFFER: i64 = 200_000;

/// How long the stream's thread sleeps at most when nothing signals: long enough to cost
/// nothing, short enough to look again for a device that was not there.
const IDLE_MS: u32 = 1_000;

/// What a call's failure means here.
fn error(call: &'static str, code: Hresult) -> Error {
    match code {
        E_DEVICE_INVALIDATED => Error::Lost,
        E_ACCESSDENIED => Error::Denied,
        E_DEVICE_IN_USE => Error::Busy,
        E_NOTFOUND | E_SERVICE_NOT_RUNNING => Error::NoDevice,
        _ => Error::Os { call, code },
    }
}

fn check(call: &'static str, code: Hresult) -> Result<(), Error> {
    if code < 0 {
        Err(error(call, code))
    } else {
        Ok(())
    }
}

/// The interface a call that succeeded gave.
///
/// # Safety
/// `this` must be what the call wrote: null or an interface whose table is `V`, with a count
/// for the caller.
unsafe fn given<V: Interface>(
    call: &'static str,
    code: Hresult,
    this: This,
) -> Result<Com<V>, Error> {
    check(call, code)?;
    // SAFETY: as the caller says.
    unsafe { Com::from_raw(this) }.ok_or(Error::Os {
        call,
        code: E_POINTER,
    })
}

/// COM on this thread, for as long as it lives.
struct Apartment {
    api: &'static Api,
}

impl Apartment {
    fn enter() -> Result<Self, Error> {
        let api = Api::get().ok_or(Error::NoDevice)?;
        // SAFETY: plain values; this thread starts COM once and ends it in `drop`.
        let code = unsafe { (api.initialize)(ptr::null(), COINIT_MULTITHREADED) };
        if code != S_OK && code != S_FALSE {
            return Err(error("CoInitializeEx", code));
        }
        Ok(Self { api })
    }

    fn enumerator(&self) -> Result<Com<Enumerator>, Error> {
        let mut out = ptr::null_mut();
        // SAFETY: the identifiers are statics; `out` receives the interface.
        let code = unsafe {
            (self.api.create)(
                &CLSID_ENUMERATOR,
                ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ENUMERATOR,
                &mut out,
            )
        };
        // SAFETY: what CoCreateInstance wrote, for that interface.
        unsafe { given("CoCreateInstance", code, out) }
    }

    /// Text the system allocated, which this frees.
    fn take_text(&self, text: *mut u16) -> String {
        let read = wide(text);
        // SAFETY: allocated by COM for the caller, and given up here.
        unsafe { (self.api.free)(text.cast()) };
        read
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: ends the COM that `enter` started on this thread, after everything it made.
        unsafe { (self.api.uninitialize)() };
    }
}

/// A NUL-terminated wide string's text; empty for null.
fn wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut length = 0;
    loop {
        // SAFETY: a NUL-terminated string, read up to its NUL.
        let unit = unsafe { text.add(length) };
        // SAFETY: as above.
        if unsafe { unit.read() } == 0 {
            break;
        }
        length += 1;
    }
    // SAFETY: `length` units were read above.
    String::from_utf16_lossy(unsafe { slice::from_raw_parts(text, length) })
}

fn flow(direction: Direction) -> u32 {
    match direction {
        Direction::Input => CAPTURE,
        Direction::Output => RENDER,
    }
}

impl Com<Enumerator> {
    fn default_device(&self, flow: u32) -> Result<Com<MmDevice>, Error> {
        let mut out = ptr::null_mut();
        // SAFETY: plain values; `out` receives the device.
        let code = unsafe { (self.methods().default)(self.this(), flow, COMMUNICATIONS, &mut out) };
        // SAFETY: what GetDefaultAudioEndpoint wrote.
        unsafe { given("GetDefaultAudioEndpoint", code, out) }
    }

    fn device(&self, id: &str) -> Result<Com<MmDevice>, Error> {
        let id: Vec<u16> = id.encode_utf16().chain([0]).collect();
        let mut out = ptr::null_mut();
        // SAFETY: the id is NUL-terminated and outlives the call; `out` receives the device.
        let code = unsafe { (self.methods().device)(self.this(), id.as_ptr(), &mut out) };
        // An id that names nothing may be refused as an argument too.
        if code == crate::com::E_INVALIDARG {
            return Err(Error::NoDevice);
        }
        // SAFETY: what GetDevice wrote.
        unsafe { given("GetDevice", code, out) }
    }

    fn active(&self, flow: u32) -> Result<Vec<Com<MmDevice>>, Error> {
        let mut out = ptr::null_mut();
        // SAFETY: plain values; `out` receives the collection.
        let code =
            unsafe { (self.methods().endpoints)(self.this(), flow, DEVICE_STATE_ACTIVE, &mut out) };
        // SAFETY: what EnumAudioEndpoints wrote.
        let collection: Com<Collection> = unsafe { given("EnumAudioEndpoints", code, out) }?;
        let mut count = 0;
        // SAFETY: `count` receives the number.
        check("GetCount", unsafe {
            (collection.methods().count)(collection.this(), &mut count)
        })?;
        (0..count)
            .map(|index| {
                let mut out = ptr::null_mut();
                // SAFETY: an index below the count; `out` receives the device.
                let code =
                    unsafe { (collection.methods().item)(collection.this(), index, &mut out) };
                // SAFETY: what Item wrote.
                unsafe { given("Item", code, out) }
            })
            .collect()
    }
}

impl Com<MmDevice> {
    fn id(&self, apartment: &Apartment) -> Result<String, Error> {
        let mut text = ptr::null_mut();
        // SAFETY: `text` receives a string COM allocated.
        check("GetId", unsafe {
            (self.methods().id)(self.this(), &mut text)
        })?;
        Ok(apartment.take_text(text))
    }

    /// The friendly name; empty where the device has none.
    fn name(&self, apartment: &Apartment) -> Result<String, Error> {
        let mut out = ptr::null_mut();
        // SAFETY: plain values; `out` receives the store.
        let code = unsafe { (self.methods().properties)(self.this(), STGM_READ, &mut out) };
        // SAFETY: what OpenPropertyStore wrote.
        let store: Com<PropertyStore> = unsafe { given("OpenPropertyStore", code, out) }?;
        let mut value = PropVariant::default();
        // SAFETY: the key is a static; `value` receives the property.
        let code = unsafe { (store.methods().value)(store.this(), &FRIENDLY_NAME, &mut value) };
        check("GetValue", code)?;
        let name = if value.vt == VT_LPWSTR {
            wide(value.data[0] as *const u16)
        } else {
            String::new()
        };
        // SAFETY: frees what GetValue put in the variant, once.
        unsafe { (apartment.api.clear)(&mut value) };
        Ok(name)
    }

    fn client(&self) -> Result<Com<Client>, Error> {
        let mut out = ptr::null_mut();
        // SAFETY: the identifier is a static; no parameters; `out` receives the client.
        let code = unsafe {
            (self.methods().activate)(self.this(), &IID_CLIENT, CLSCTX_ALL, ptr::null(), &mut out)
        };
        // SAFETY: what Activate wrote, for that interface.
        unsafe { given("Activate", code, out) }
    }
}

/// Runs `body` on a thread of its own with COM started, as audio calls want, whatever the
/// caller's thread did with COM.
fn in_apartment<T: Send>(
    body: impl FnOnce(&Apartment) -> Result<T, Error> + Send,
) -> Result<T, Error> {
    thread::scope(|scope| {
        let worker = scope.spawn(|| body(&Apartment::enter()?));
        worker.join().unwrap_or(Err(Error::Panicked))
    })
}

pub(super) fn devices(direction: Direction) -> Result<Vec<Device>, Error> {
    in_apartment(|apartment| {
        let enumerator = apartment.enumerator()?;
        let flow = flow(direction);
        // None where there is no default: no device at all, or none for calls.
        let default = match enumerator.default_device(flow) {
            Ok(device) => Some(device.id(apartment)?),
            Err(Error::NoDevice) => None,
            Err(error) => return Err(error),
        };
        let described = |device: &Com<MmDevice>| {
            let id = device.id(apartment)?;
            Ok::<_, Error>(Device {
                default: default.as_ref() == Some(&id),
                name: device.name(apartment)?,
                id,
            })
        };
        // One that is taken out just now, or has no name, does not keep the others from the list.
        let devices = enumerator.active(flow)?;
        Ok((devices.iter())
            .filter_map(|device| described(device).ok())
            .collect())
    })
}

/// A Win32 event, closed when dropped.
#[derive(Debug)]
struct Event(Handle);

impl Event {
    /// An event that resets itself once a wait sees it.
    fn new() -> Result<Self, Error> {
        Self::create(false)
    }

    /// An event that stays set once set.
    fn manual() -> Result<Self, Error> {
        Self::create(true)
    }

    fn create(manual: bool) -> Result<Self, Error> {
        // SAFETY: no attributes and no name.
        let handle = unsafe { CreateEventW(ptr::null(), i32::from(manual), 0, ptr::null()) };
        if handle == 0 {
            return Err(Error::Os {
                call: "CreateEventW",
                code: 0,
            });
        }
        Ok(Self(handle))
    }

    fn set(&self) -> bool {
        SetEvent(self.0) != 0
    }

    /// Whether it is set; a wait that sees an event that resets itself resets it.
    fn is_set(&self) -> bool {
        // SAFETY: a live event; no time waited.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is this event's own, and nothing uses it after this.
        unsafe { CloseHandle(self.0) };
    }
}

/// What a stream does with its device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Capture,
    /// What a device plays, as it plays it: for tests, which hear what they play.
    #[cfg_attr(not(test), allow(dead_code))]
    Loopback,
    Play,
}

impl Kind {
    fn flow(self) -> u32 {
        match self {
            Self::Capture => CAPTURE,
            Self::Loopback | Self::Play => RENDER,
        }
    }
}

enum Callback {
    Input(OnInput),
    Output(OnOutput),
}

/// A running stream: its thread, and the event that stops it.
#[derive(Debug)]
pub(super) struct Stream {
    status: Arc<Status>,
    stop: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    pub(super) fn status(&self) -> &Status {
        &self.status
    }

    /// Whether the stream was told to stop.
    #[cfg(test)]
    pub(super) fn stop_signal(&self) -> impl Fn() -> bool + Send + 'static {
        let stop = Arc::clone(&self.stop);
        move || stop.is_set()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.set();
        if let Some(thread) = self.thread.take() {
            // A callback that drops its own stream cannot wait for itself: the thread ends once
            // the callback returns.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

pub(super) fn capture(config: &Config, on_input: OnInput) -> Result<Stream, Error> {
    start(config, Kind::Capture, Callback::Input(on_input))
}

pub(super) fn play(config: &Config, on_output: OnOutput) -> Result<Stream, Error> {
    start(config, Kind::Play, Callback::Output(on_output))
}

#[cfg(test)]
pub(super) fn loopback(config: &Config, on_input: OnInput) -> Result<Stream, Error> {
    start(config, Kind::Loopback, Callback::Input(on_input))
}

fn start(config: &Config, kind: Kind, callback: Callback) -> Result<Stream, Error> {
    let status = Arc::new(Status::default());
    // Stays set, so that the thread can look at it between packets and still see it after.
    let stop = Arc::new(Event::manual()?);
    let (started, result) = sync_channel(1);
    let thread = thread::Builder::new()
        .name("duydas-audio".into())
        .spawn({
            let (config, status, stop) = (config.clone(), Arc::clone(&status), Arc::clone(&stop));
            move || {
                let mut callback = callback;
                let run = AssertUnwindSafe(|| {
                    run(
                        &config,
                        kind,
                        &mut callback,
                        &status,
                        &stop,
                        &mut |result| {
                            let _ = started.send(result);
                        },
                    );
                });
                if let Err(payload) = panic::catch_unwind(run) {
                    // Its destructor might panic too, and nothing here could catch that.
                    std::mem::forget(payload);
                    status.set_failed(Some(Error::Panicked));
                }
            }
        })
        .map_err(|_| Error::Os {
            call: "CreateThread",
            code: 0,
        })?;
    let stream = Stream {
        status,
        stop,
        thread: Some(thread),
    };
    // A thread that ended without a word panicked.
    result.recv().unwrap_or(Err(Error::Panicked))?;
    Ok(stream)
}

/// The thread under the multimedia class scheduler, while it lives.
struct Boost {
    api: &'static Api,
    task: Handle,
}

impl Boost {
    fn new(api: &'static Api) -> Option<Self> {
        let name: Vec<u16> = "Pro Audio".encode_utf16().chain([0]).collect();
        let mut index = 0;
        // SAFETY: the name is NUL-terminated and outlives the call; `index` receives a number.
        let task = unsafe { (api.boost?)(name.as_ptr(), &mut index) };
        (task != 0).then_some(Self { api, task })
    }
}

impl Drop for Boost {
    fn drop(&mut self) {
        if let Some(unboost) = self.api.unboost {
            // SAFETY: the handle AvSetMmThreadCharacteristicsW gave this thread.
            unsafe { unboost(self.task) };
        }
    }
}

/// The stream's thread: opens the device, tells `started` how that went, then serves it until
/// `stop`.
fn run(
    config: &Config,
    kind: Kind,
    callback: &mut Callback,
    status: &Status,
    stop: &Event,
    started: &mut dyn FnMut(Result<(), Error>),
) {
    let apartment = match Apartment::enter() {
        Ok(apartment) => apartment,
        Err(error) => return started(Err(error)),
    };
    let _boost = Boost::new(apartment.api);
    let enumerator = match apartment.enumerator() {
        Ok(enumerator) => enumerator,
        Err(error) => return started(Err(error)),
    };
    // Only a stream on the default device follows it. One on a named device is opened again on that.
    let watch = match config.device {
        Some(_) => None,
        None => match Watch::register(&enumerator, kind.flow()) {
            Ok(watch) => Some(watch),
            Err(error) => return started(Err(error)),
        },
    };
    let opened = find(&apartment, &enumerator, config, kind)
        .and_then(|(device, id)| Endpoint::open(&device, id, config, kind, callback, status, stop));
    let mut endpoint = match opened {
        Ok(endpoint) => Some(endpoint),
        Err(error) => return started(Err(error)),
    };
    started(Ok(()));
    let mut on = endpoint.as_ref().map(|open| open.id.clone());
    loop {
        // Stop comes first, so that it wins when several are set.
        let mut handles = [stop.0; 3];
        let mut count = 1;
        let mut add = |handle| {
            handles[count] = handle;
            count += 1;
            WAIT_OBJECT_0 + count as u32 - 1
        };
        let changed = watch.as_ref().map(|watch| add(watch.event()));
        let ready = endpoint.as_ref().map(|open| add(open.ready.0));
        // SAFETY: `count` distinct live events, which outlive the wait.
        let woke = unsafe { WaitForMultipleObjects(count as u32, handles.as_ptr(), 0, IDLE_MS) };
        let failure = if woke == WAIT_OBJECT_0 {
            break;
        } else if woke == WAIT_FAILED {
            status.set_failed(Some(Error::Os {
                call: "WaitForMultipleObjects",
                code: GetLastError() as i32,
            }));
            break;
        } else if Some(woke) == ready {
            endpoint
                .as_mut()
                .and_then(|open| match open.serve(callback, status, stop) {
                    // Left for the next pass, after stop has had its chance.
                    Ok(true) => {
                        open.ready.set();
                        None
                    }
                    Ok(false) => None,
                    Err(error) => Some(error),
                })
        } else if Some(woke) == changed {
            follow(
                &apartment,
                &enumerator,
                config,
                kind,
                callback,
                status,
                stop,
                &mut endpoint,
                &mut on,
            );
            None
        } else if woke == WAIT_TIMEOUT {
            // An event-driven stream that has gone quiet may have lost its device without a word.
            match endpoint.as_ref() {
                Some(open) => open.probe().err(),
                None => {
                    follow(
                        &apartment,
                        &enumerator,
                        config,
                        kind,
                        callback,
                        status,
                        stop,
                        &mut endpoint,
                        &mut on,
                    );
                    None
                }
            }
        } else {
            None
        };
        if let Some(error) = failure {
            drop(endpoint.take());
            status.set_failed(Some(error));
            // Reopening a stream that plays calls back, which must not come after a stop.
            if !stop.is_set() {
                follow(
                    &apartment,
                    &enumerator,
                    config,
                    kind,
                    callback,
                    status,
                    stop,
                    &mut endpoint,
                    &mut on,
                );
            }
        }
    }
    // Each before what it was made from, COM last.
    drop(endpoint);
    drop(watch);
    drop(enumerator);
    drop(apartment);
}

/// The device a stream is for, and its id.
fn find(
    apartment: &Apartment,
    enumerator: &Com<Enumerator>,
    config: &Config,
    kind: Kind,
) -> Result<(Com<MmDevice>, String), Error> {
    let device = match &config.device {
        Some(id) => enumerator.device(id)?,
        None => enumerator.default_device(kind.flow())?,
    };
    let id = device.id(apartment)?;
    Ok((device, id))
}

/// Moves a stream on the default device to the default as it is now, if it is not there yet, and
/// opens one that has stopped again. `on` is the device it last ran on.
#[allow(clippy::too_many_arguments)]
fn follow(
    apartment: &Apartment,
    enumerator: &Com<Enumerator>,
    config: &Config,
    kind: Kind,
    callback: &mut Callback,
    status: &Status,
    stop: &Event,
    endpoint: &mut Option<Endpoint>,
    on: &mut Option<String>,
) {
    let (device, id) = match find(apartment, enumerator, config, kind) {
        Ok(found) => found,
        Err(error) => {
            drop(endpoint.take());
            return status.set_failed(Some(error));
        }
    };
    if endpoint.as_ref().is_some_and(|open| open.id == id) {
        return;
    }
    drop(endpoint.take());
    match Endpoint::open(&device, id, config, kind, callback, status, stop) {
        Ok(open) => {
            if on.as_ref() != Some(&open.id) {
                status.add_move();
                *on = Some(open.id.clone());
            }
            status.set_failed(None);
            *endpoint = Some(open);
        }
        Err(error) => status.set_failed(Some(error)),
    }
}

enum Io {
    Capture(Com<Capture>),
    Render(Com<Render>),
}

/// Asks for what the microphone hears without the device's effects; false where that cannot be
/// had. They take time, 36 ms on the development machine, for what a call does itself: echo
/// cancellation and noise suppression.
fn set_raw(client: &Com<Client>) -> bool {
    let mut out = ptr::null_mut();
    // SAFETY: the identifier is a static; `out` receives the interface.
    let code = unsafe { (client.methods().unknown.query)(client.this(), &IID_CLIENT2, &mut out) };
    // SAFETY: what QueryInterface wrote, for that interface.
    let Ok(client) = (unsafe { given::<Client2>("QueryInterface", code, out) }) else {
        return false;
    };
    let properties = ClientProperties {
        size: size_of::<ClientProperties>() as u32,
        offload: 0,
        category: CATEGORY_OTHER,
        options: STREAMOPTIONS_RAW,
    };
    // SAFETY: the properties outlive the call, which copies them.
    let code = unsafe { (client.methods().set_properties)(client.this(), &properties) };
    code >= 0
}

fn initialize(client: &Com<Client>, config: &Config, kind: Kind) -> Result<(), Error> {
    let format = WaveFormat::float(RATE, config.channels);
    let mut flags =
        STREAMFLAGS_EVENTCALLBACK | STREAMFLAGS_AUTOCONVERTPCM | STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if kind == Kind::Loopback {
        flags |= STREAMFLAGS_LOOPBACK;
    }
    // SAFETY: the format outlives the call, which copies it; no session.
    let code = unsafe {
        (client.methods().initialize)(
            client.this(),
            SHAREMODE_SHARED,
            flags,
            BUFFER,
            0,
            &format,
            ptr::null(),
        )
    };
    check("IAudioClient::Initialize", code)
}

/// Frames to keep queued for playback, of the `buffer` the engine holds: what it takes each
/// `period` and a tenth more, as it may take a little more when it converts the rate.
fn queue(buffer: u32, period: ReferenceTime) -> u32 {
    let period = u32::try_from(period * i64::from(RATE) / 10_000_000).unwrap_or(buffer);
    period
        .saturating_add(period / 10)
        .clamp(buffer.div_ceil(2), buffer)
}

/// A device's stream, started.
struct Endpoint {
    // Dropped in this order: the client lets go of its event before the event closes.
    io: Io,
    client: Com<Client>,
    /// What the engine signals when it has a period to take or give; one per client, so that
    /// none is left set by a client before it.
    ready: Event,
    id: String,
    pieces: Pieces,
}

/// How long this many frames last.
///
/// What GetStreamLatency reports leaves out the buffer, and shared streams that the engine
/// converts report 0: the buffer is what is known.
fn length(frames: u32) -> Duration {
    Duration::from_micros(u64::from(frames) * 1_000_000 / u64::from(RATE))
}

/// How pieces of audio pass between the engine and the callback.
struct Pieces {
    /// Frames the engine's buffer holds.
    buffer: u32,
    /// How many of them playback keeps filled: less until it runs dry, then all.
    ahead: u32,
    /// Playback ran dry where only the next pass can do something about it.
    late: bool,
    channels: usize,
    /// Where samples go when the engine's own buffer cannot be used as it is.
    scratch: Vec<f32>,
    /// Whether a piece came yet: the engine may mark the first as a gap.
    started: bool,
}

impl Endpoint {
    fn open(
        device: &Com<MmDevice>,
        id: String,
        config: &Config,
        kind: Kind,
        callback: &mut Callback,
        status: &Status,
        stop: &Event,
    ) -> Result<Self, Error> {
        let ready = Event::new()?;
        let mut client = device.client()?;
        let raw = kind == Kind::Capture && set_raw(&client);
        let mut initialized = initialize(&client, config, kind);
        if raw && initialized.is_err() {
            // A client initializes only once, so another tries it with the effects.
            client = device.client()?;
            initialized = initialize(&client, config, kind);
        }
        initialized?;
        // SAFETY: the event outlives the client, as `Endpoint`'s field order and the early
        // returns below (`client` declared after `ready`) make sure.
        check("SetEventHandle", unsafe {
            (client.methods().set_event)(client.this(), ready.0)
        })?;
        let mut buffer = 0;
        // SAFETY: `buffer` receives the size.
        check("GetBufferSize", unsafe {
            (client.methods().buffer_size)(client.this(), &mut buffer)
        })?;
        let ahead = match kind {
            Kind::Play => {
                let mut period = 0;
                // SAFETY: `period` receives the engine's period; the shortest is not asked for.
                check("GetDevicePeriod", unsafe {
                    (client.methods().period)(client.this(), &mut period, ptr::null_mut())
                })?;
                queue(buffer, period)
            }
            Kind::Capture | Kind::Loopback => buffer,
        };
        status.set_buffer(length(ahead));
        let io = match kind {
            Kind::Capture | Kind::Loopback => Io::Capture(service(&client, &IID_CAPTURE)?),
            Kind::Play => Io::Render(service(&client, &IID_RENDER)?),
        };
        let mut endpoint = Self {
            io,
            client,
            ready,
            id,
            pieces: Pieces {
                buffer,
                ahead,
                late: false,
                channels: usize::from(config.channels),
                scratch: Vec::new(),
                started: false,
            },
        };
        // A stream that plays starts with what it keeps queued, rather than with a gap.
        if let (Io::Render(render), Callback::Output(on_output)) = (&endpoint.io, callback) {
            endpoint
                .pieces
                .give(&endpoint.client, render, on_output, status)?;
        }
        // A callback that dropped its own stream while it primed a replacement: the stream ends
        // at the next wait, and this client is never started.
        if !stop.is_set() {
            // SAFETY: no arguments.
            check("IAudioClient::Start", unsafe {
                (endpoint.client.methods().start)(endpoint.client.this())
            })?;
        }
        Ok(endpoint)
    }

    /// Takes or gives what the device has now; true when it left some for the next pass.
    fn serve(
        &mut self,
        callback: &mut Callback,
        status: &Status,
        stop: &Event,
    ) -> Result<bool, Error> {
        match (&self.io, callback) {
            (Io::Capture(capture), Callback::Input(on_input)) => {
                self.pieces.take(capture, on_input, status, stop)
            }
            (Io::Render(render), Callback::Output(on_output)) => self
                .pieces
                .give(&self.client, render, on_output, status)
                .map(|()| false),
            _ => Ok(false),
        }
    }

    /// Whether the client still answers.
    fn probe(&self) -> Result<(), Error> {
        let mut padding = 0;
        // SAFETY: `padding` receives a number.
        let code = unsafe { (self.client.methods().padding)(self.client.this(), &mut padding) };
        check("GetCurrentPadding", code)
    }
}

/// Gives back a buffer the engine lent if the callback unwinds, so that the client is stopped
/// and released with nothing outstanding.
struct Lent<F: FnMut()>(Option<F>);

impl<F: FnMut()> Lent<F> {
    fn returned(mut self) {
        self.0 = None;
    }
}

impl<F: FnMut()> Drop for Lent<F> {
    fn drop(&mut self) {
        if let Some(give_back) = self.0.as_mut() {
            give_back();
        }
    }
}

impl Pieces {
    /// Takes up to a buffer's worth of packets, at least one; true when more were waiting.
    fn take(
        &mut self,
        capture: &Com<Capture>,
        on_input: &mut OnInput,
        status: &Status,
        stop: &Event,
    ) -> Result<bool, Error> {
        let mut taken = 0;
        loop {
            // A callback may have dropped its own stream: then it is not called again.
            if taken > 0 && stop.is_set() {
                return Ok(false);
            }
            let mut packet = 0;
            // SAFETY: `packet` receives the size.
            let code = unsafe { (capture.methods().next_packet)(capture.this(), &mut packet) };
            check("GetNextPacketSize", code)?;
            if packet == 0 {
                return Ok(false);
            }
            // A callback slower than the device would otherwise keep this loop going forever.
            if taken > 0 && taken + packet > self.buffer {
                return Ok(true);
            }
            let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0, 0);
            // SAFETY: each receives what its name says; no positions asked.
            let code = unsafe {
                (capture.methods().buffer)(
                    capture.this(),
                    &mut data,
                    &mut frames,
                    &mut flags,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            check("IAudioCaptureClient::GetBuffer", code)?;
            let lent = Lent(Some(|| {
                // SAFETY: gives back what GetBuffer lent, as the callback unwinds.
                unsafe { (capture.methods().release)(capture.this(), frames) };
            }));
            if flags & BUFFERFLAGS_DATA_DISCONTINUITY != 0 && self.started {
                status.add_gap();
            }
            self.started = true;
            let samples = frames as usize * self.channels;
            match NonNull::new(data) {
                Some(data) if flags & BUFFERFLAGS_SILENT == 0 => {
                    if data.cast::<f32>().is_aligned() {
                        let samples = NonNull::slice_from_raw_parts(data.cast::<f32>(), samples);
                        // SAFETY: the engine lends `frames` frames of floats until ReleaseBuffer.
                        on_input(unsafe { samples.as_ref() });
                    } else {
                        let bytes = NonNull::slice_from_raw_parts(data, samples * 4);
                        // SAFETY: as above, read as bytes.
                        let bytes = unsafe { bytes.as_ref() };
                        self.scratch.clear();
                        self.scratch.extend(
                            bytes
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|b| f32::from_ne_bytes(*b)),
                        );
                        on_input(&self.scratch);
                    }
                }
                _ => {
                    self.scratch.clear();
                    self.scratch.resize(samples, 0.0);
                    on_input(&self.scratch);
                }
            }
            status.add_frames(u64::from(frames));
            taken += frames;
            lent.returned();
            // SAFETY: gives back what GetBuffer lent.
            check("IAudioCaptureClient::ReleaseBuffer", unsafe {
                (capture.methods().release)(capture.this(), frames)
            })?;
        }
    }

    fn give(
        &mut self,
        client: &Com<Client>,
        render: &Com<Render>,
        on_output: &mut OnOutput,
        status: &Status,
    ) -> Result<(), Error> {
        let mut padding = 0;
        // SAFETY: `padding` receives the frames still queued.
        let code = unsafe { (client.methods().padding)(client.this(), &mut padding) };
        check("GetCurrentPadding", code)?;
        // Nothing left to play: the engine ran dry before this wake.
        let mut dry = padding == 0 && self.started;
        if (dry || self.late) && self.ahead < self.buffer {
            // Too little for this machine. Silence makes up the difference, next to the gap or,
            // if that came while the callback ran, a piece after it.
            let more = (self.buffer - self.ahead).min(self.buffer - padding);
            let mut data = ptr::null_mut();
            // SAFETY: asks for no more than the room left; `data` receives the buffer.
            let code = unsafe { (render.methods().buffer)(render.this(), more, &mut data) };
            check("IAudioRenderClient::GetBuffer", code)?;
            // SAFETY: gives back what GetBuffer lent, marked silent and so not read.
            check("IAudioRenderClient::ReleaseBuffer", unsafe {
                (render.methods().release)(render.this(), more, BUFFERFLAGS_SILENT)
            })?;
            padding += more;
            self.ahead = self.buffer;
            status.set_buffer(length(self.ahead));
        }
        self.late = false;
        let frames = self.ahead.saturating_sub(padding);
        if frames == 0 {
            return Ok(());
        }
        let mut data = ptr::null_mut();
        // SAFETY: asks for no more than the room left; `data` receives the buffer.
        let code = unsafe { (render.methods().buffer)(render.this(), frames, &mut data) };
        check("IAudioRenderClient::GetBuffer", code)?;
        let lent = Lent(Some(|| {
            // SAFETY: gives back what GetBuffer lent, none of it written, as the callback unwinds.
            unsafe { (render.methods().release)(render.this(), 0, 0) };
        }));
        let samples = frames as usize * self.channels;
        let mut flags = 0;
        match NonNull::new(data) {
            None => flags = BUFFERFLAGS_SILENT,
            Some(data) if data.cast::<f32>().is_aligned() => {
                // SAFETY: the engine lends `samples * 4` writable bytes until ReleaseBuffer.
                unsafe { data.write_bytes(0, samples * 4) };
                let mut out = NonNull::slice_from_raw_parts(data.cast::<f32>(), samples);
                // SAFETY: as above, and zeroed just now: floats of 0.
                on_output(unsafe { out.as_mut() });
            }
            Some(data) => {
                self.scratch.clear();
                self.scratch.resize(samples, 0.0);
                on_output(&mut self.scratch);
                // SAFETY: as above, written as bytes; the scratch holds as many.
                unsafe {
                    data.as_ptr()
                        .copy_from_nonoverlapping(self.scratch.as_ptr().cast::<u8>(), samples * 4)
                };
            }
        }
        // Or while the callback ran, which the next wake would not see.
        if self.started {
            let mut left = 0;
            // SAFETY: `left` receives the frames still queued, which leaves out the lent ones.
            let code = unsafe { (client.methods().padding)(client.this(), &mut left) };
            self.late = code >= 0 && left == 0;
            dry |= self.late;
        }
        if dry {
            status.add_gap();
        }
        status.add_frames(u64::from(frames));
        self.started = true;
        lent.returned();
        // SAFETY: gives back what GetBuffer lent, all of it written or marked silent.
        check("IAudioRenderClient::ReleaseBuffer", unsafe {
            (render.methods().release)(render.this(), frames, flags)
        })
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // SAFETY: no arguments; a client that went answers with an error, which changes nothing.
        unsafe { (self.client.methods().stop)(self.client.this()) };
    }
}

fn service<V: Interface>(client: &Com<Client>, iid: &Guid) -> Result<Com<V>, Error> {
    let mut out = ptr::null_mut();
    // SAFETY: the identifier outlives the call; `out` receives the service.
    let code = unsafe { (client.methods().service)(client.this(), iid, &mut out) };
    // SAFETY: what GetService wrote, for the interface the caller names by `iid` and `V`.
    unsafe { given("GetService", code, out) }
}

/// The object the system tells of device changes, which this side implements: it signals an
/// event when the default device for calls changes, in its direction.
#[repr(C)]
struct Watch {
    methods: &'static Notification,
    refs: AtomicU32,
    changed: Event,
    flow: u32,
}

static WATCH: Notification = Notification {
    unknown: Unknown {
        query: watch_query,
        add_ref: watch_add_ref,
        release: watch_release,
    },
    state_changed: watch_state,
    added: watch_device,
    removed: watch_device,
    default_changed: watch_default,
    property_changed: watch_property,
};

/// A watch, registered with the system until dropped.
struct Watching<'a> {
    enumerator: &'a Com<Enumerator>,
    watch: NonNull<Watch>,
}

impl Watch {
    fn register(enumerator: &Com<Enumerator>, flow: u32) -> Result<Watching<'_>, Error> {
        let watch = Box::new(Self {
            methods: &WATCH,
            refs: AtomicU32::new(1),
            changed: Event::new()?,
            flow,
        });
        let watch = NonNull::from(Box::leak(watch));
        let watching = Watching { enumerator, watch };
        // SAFETY: a live object whose first field points at its table; the system takes counts
        // of its own.
        let code =
            unsafe { (enumerator.methods().register)(enumerator.this(), watch.as_ptr().cast()) };
        if code < 0 {
            // Not registered: only this side's count goes.
            release_watch(watching.watch);
            std::mem::forget(watching);
            return Err(error("RegisterEndpointNotificationCallback", code));
        }
        Ok(watching)
    }
}

impl Watching<'_> {
    fn event(&self) -> Handle {
        // SAFETY: this side's count keeps the object.
        unsafe { self.watch.as_ref() }.changed.0
    }
}

impl Drop for Watching<'_> {
    fn drop(&mut self) {
        let this = self.watch.as_ptr().cast();
        // SAFETY: the object registered in `register`; no call comes after this returns.
        let code = unsafe { (self.enumerator.methods().unregister)(self.enumerator.this(), this) };
        // Still registered, the system may yet call it: better to leave it than to free it.
        if code >= 0 {
            release_watch(self.watch);
        }
    }
}

/// Gives back one count of a watch, freeing it with the last.
fn release_watch(watch: NonNull<Watch>) -> u32 {
    // SAFETY: the caller holds a count, which keeps the object.
    let left = unsafe { watch.as_ref() }
        .refs
        .fetch_sub(1, Ordering::AcqRel)
        - 1;
    if left == 0 {
        // SAFETY: made by Box in `register`; this was the last count.
        drop(unsafe { Box::from_raw(watch.as_ptr()) });
    }
    left
}

/// The watch behind an interface pointer the system calls with.
///
/// # Safety
/// `this` must be a watch's pointer, with a count held.
unsafe fn watch<'a>(this: This) -> &'a Watch {
    // SAFETY: as the caller says.
    unsafe { &*this.cast::<Watch>() }
}

unsafe extern "system" fn watch_query(this: This, iid: *const Guid, out: *mut This) -> Hresult {
    let Some(out) = NonNull::new(out) else {
        return E_POINTER;
    };
    // SAFETY: COM passes where to write the pointer; null tells it there is none.
    unsafe { out.write(ptr::null_mut()) };
    // SAFETY: COM passes a live GUID, or null by mistake.
    let Some(iid) = (unsafe { iid.as_ref() }) else {
        return E_POINTER;
    };
    if *iid != IID_UNKNOWN && *iid != IID_NOTIFICATION {
        return E_NOINTERFACE;
    }
    // SAFETY: the system calls with the pointer it holds a count of.
    unsafe { watch(this) }.refs.fetch_add(1, Ordering::Relaxed);
    // SAFETY: as above.
    unsafe { out.write(this) };
    S_OK
}

unsafe extern "system" fn watch_add_ref(this: This) -> u32 {
    // SAFETY: the system calls with the pointer it holds a count of.
    unsafe { watch(this) }.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn watch_release(this: This) -> u32 {
    NonNull::new(this.cast::<Watch>()).map_or(0, release_watch)
}

unsafe extern "system" fn watch_default(
    this: This,
    flow: u32,
    role: u32,
    _id: *const u16,
) -> Hresult {
    // SAFETY: the system calls with the pointer it holds a count of.
    let watch = unsafe { watch(this) };
    if flow == watch.flow && role == COMMUNICATIONS {
        watch.changed.set();
    }
    S_OK
}

unsafe extern "system" fn watch_state(_this: This, _id: *const u16, _state: u32) -> Hresult {
    S_OK
}

unsafe extern "system" fn watch_device(_this: This, _id: *const u16) -> Hresult {
    S_OK
}

unsafe extern "system" fn watch_property(
    _this: This,
    _id: *const u16,
    _key: PropertyKey,
) -> Hresult {
    S_OK
}
