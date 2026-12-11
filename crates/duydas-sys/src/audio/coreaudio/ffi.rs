//! CoreAudio, AudioToolbox and the bits of CoreFoundation and libSystem the backend uses,
//! written from the macOS SDK's headers.

use std::ffi::{c_char, c_int, c_ulong, c_void};

pub(super) type OsStatus = i32;
/// An `AudioObjectID`: the system, a device or a stream.
pub(super) type ObjectId = u32;
/// An `AudioUnit`, which is an `AudioComponentInstance`.
pub(super) type RawUnit = *mut c_void;
pub(super) type RawComponent = *mut c_void;
pub(super) type RawConverter = *mut c_void;
/// A CoreFoundation object.
pub(super) type CfRef = *const c_void;

/// A four-character code, as the headers write them.
pub(super) const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

/// The same, for codes that are `OSStatus` values.
const fn status(name: &[u8; 4]) -> OsStatus {
    i32::from_be_bytes(*name)
}

pub(super) const SYSTEM: ObjectId = 1;
pub(super) const UNKNOWN: ObjectId = 0;

pub(super) const DEVICES: u32 = code(b"dev#");
pub(super) const DEFAULT_INPUT: u32 = code(b"dIn ");
pub(super) const DEFAULT_OUTPUT: u32 = code(b"dOut");
pub(super) const TRANSLATE_UID: u32 = code(b"uidd");
pub(super) const NAME: u32 = code(b"lnam");
pub(super) const UID: u32 = code(b"uid ");
pub(super) const STREAMS: u32 = code(b"stm#");
pub(super) const ALIVE: u32 = code(b"livn");
pub(super) const HIDDEN: u32 = code(b"hidn");
pub(super) const NOMINAL_RATE: u32 = code(b"nsrt");
pub(super) const BUFFER_FRAMES: u32 = code(b"fsiz");
pub(super) const SAFETY_OFFSET: u32 = code(b"saft");
pub(super) const STEREO_PAIR: u32 = code(b"dch2");
pub(super) const OVERLOAD: u32 = code(b"over");

pub(super) const SCOPE_GLOBAL: u32 = code(b"glob");
pub(super) const SCOPE_INPUT: u32 = code(b"inpt");
pub(super) const SCOPE_OUTPUT: u32 = code(b"outp");
pub(super) const ELEMENT_MAIN: u32 = 0;

pub(super) const NOT_RUNNING: OsStatus = status(b"stop");
pub(super) const BAD_OBJECT: OsStatus = status(b"!obj");
pub(super) const BAD_DEVICE: OsStatus = status(b"!dev");
pub(super) const HOGGED: OsStatus = status(b"!hog");

pub(super) const UNIT_OUTPUT: u32 = code(b"auou");
pub(super) const UNIT_HAL: u32 = code(b"ahal");
pub(super) const APPLE: u32 = code(b"appl");
pub(super) const UNIT_SCOPE_GLOBAL: u32 = 0;
pub(super) const UNIT_SCOPE_INPUT: u32 = 1;
pub(super) const UNIT_SCOPE_OUTPUT: u32 = 2;
/// The unit's bus that plays.
pub(super) const OUTPUT_BUS: u32 = 0;
/// The unit's bus that records.
pub(super) const INPUT_BUS: u32 = 1;

pub(super) const STREAM_FORMAT: u32 = 8;
pub(super) const MAX_FRAMES: u32 = 14;
pub(super) const SET_RENDER_CALLBACK: u32 = 23;
pub(super) const CURRENT_DEVICE: u32 = 2000;
pub(super) const CHANNEL_MAP: u32 = 2002;
pub(super) const ENABLE_IO: u32 = 2003;
pub(super) const SET_INPUT_CALLBACK: u32 = 2005;

pub(super) const LINEAR_PCM: u32 = code(b"lpcm");
pub(super) const FLOAT: u32 = 1 << 0;
pub(super) const PACKED: u32 = 1 << 3;

pub(super) const UTF8: u32 = 0x0800_0100;

/// `AudioObjectPropertyAddress`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Address {
    pub(super) selector: u32,
    pub(super) scope: u32,
    pub(super) element: u32,
}

/// `AudioStreamBasicDescription`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct StreamFormat {
    pub(super) rate: f64,
    pub(super) format: u32,
    pub(super) flags: u32,
    pub(super) bytes_per_packet: u32,
    pub(super) frames_per_packet: u32,
    pub(super) bytes_per_frame: u32,
    pub(super) channels: u32,
    pub(super) bits: u32,
    pub(super) reserved: u32,
}

/// `AudioBuffer`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct Buffer {
    pub(super) channels: u32,
    pub(super) bytes: u32,
    pub(super) data: *mut c_void,
}

/// `AudioBufferList` with the one buffer interleaved samples need.
#[repr(C)]
#[derive(Debug)]
pub(super) struct BufferList {
    pub(super) count: u32,
    pub(super) buffers: [Buffer; 1],
}

/// `SMPTETime`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Smpte {
    subframes: i16,
    subframe_divisor: i16,
    counter: u32,
    kind: u32,
    flags: u32,
    hours: i16,
    minutes: i16,
    seconds: i16,
    frames: i16,
}

/// `AudioTimeStamp`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct TimeStamp {
    sample_time: f64,
    host_time: u64,
    rate_scalar: f64,
    word_clock_time: u64,
    smpte: Smpte,
    flags: u32,
    reserved: u32,
}

/// `AURenderCallback`.
pub(super) type RenderProc = unsafe extern "C" fn(
    ref_con: *mut c_void,
    flags: *mut u32,
    time: *const TimeStamp,
    bus: u32,
    frames: u32,
    data: *mut BufferList,
) -> OsStatus;

/// `AURenderCallbackStruct`.
#[repr(C)]
#[derive(Debug)]
pub(super) struct RenderCallback {
    pub(super) proc_: RenderProc,
    pub(super) ref_con: *mut c_void,
}

/// `AudioComponentDescription`.
#[repr(C)]
#[derive(Debug)]
pub(super) struct ComponentDescription {
    pub(super) kind: u32,
    pub(super) subtype: u32,
    pub(super) manufacturer: u32,
    pub(super) flags: u32,
    pub(super) flags_mask: u32,
}

/// `AudioObjectPropertyListenerProc`.
pub(super) type ListenerProc = unsafe extern "C" fn(
    object: ObjectId,
    count: u32,
    addresses: *const Address,
    client: *mut c_void,
) -> OsStatus;

/// `AudioConverterComplexInputDataProc`.
pub(super) type InputDataProc = unsafe extern "C" fn(
    converter: RawConverter,
    packets: *mut u32,
    data: *mut BufferList,
    descriptions: *mut *mut c_void,
    user: *mut c_void,
) -> OsStatus;

/// An Objective-C block that captures nothing, as clang lays out a global one: the runtime
/// never copies or frees it.
#[repr(C)]
#[derive(Debug)]
pub(super) struct GlobalBlock<F> {
    isa: *const c_void,
    flags: c_int,
    reserved: c_int,
    invoke: F,
    descriptor: *const BlockDescriptor,
}

#[repr(C)]
#[derive(Debug)]
struct BlockDescriptor {
    reserved: c_ulong,
    size: c_ulong,
}

const BLOCK_IS_GLOBAL: c_int = 1 << 28;

// SAFETY: a global block is immutable: nothing in it is written after it is made, and it holds no
// state of its own.
unsafe impl<F: Sync> Sync for GlobalBlock<F> {}

impl<F> GlobalBlock<F> {
    pub(super) const fn new(invoke: F) -> Self {
        Self {
            isa: (&raw const _NSConcreteGlobalBlock).cast(),
            flags: BLOCK_IS_GLOBAL,
            reserved: 0,
            invoke,
            descriptor: &const {
                BlockDescriptor {
                    reserved: 0,
                    size: size_of::<Self>() as c_ulong,
                }
            },
        }
    }
}

/// `AudioObjectPropertyListenerBlock`'s function: the block, then the block's arguments.
pub(super) type ListenerBlockFn =
    unsafe extern "C" fn(block: *const c_void, count: u32, addresses: *const Address);

const _: () = {
    assert!(size_of::<Address>() == 12);
    assert!(size_of::<StreamFormat>() == 40);
    assert!(size_of::<Buffer>() == 16);
    assert!(size_of::<BufferList>() == 24);
    assert!(size_of::<Smpte>() == 24);
    assert!(size_of::<TimeStamp>() == 64);
    assert!(std::mem::offset_of!(TimeStamp, flags) == 56);
    assert!(size_of::<ComponentDescription>() == 20);
    assert!(size_of::<GlobalBlock<ListenerBlockFn>>() == 32);
};

unsafe extern "C" {
    static _NSConcreteGlobalBlock: [*const c_void; 32];
    pub(super) fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
    pub(super) fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    pub(super) fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

pub(super) const RTLD_LAZY: c_int = 0x1;
pub(super) const RTLD_LOCAL: c_int = 0x4;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    pub(super) fn AudioObjectGetPropertyDataSize(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> OsStatus;
    pub(super) fn AudioObjectGetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> OsStatus;
    #[cfg(test)]
    pub(super) fn AudioObjectSetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> OsStatus;
    pub(super) fn AudioObjectAddPropertyListener(
        object: ObjectId,
        address: *const Address,
        listener: ListenerProc,
        client: *mut c_void,
    ) -> OsStatus;
    pub(super) fn AudioObjectRemovePropertyListener(
        object: ObjectId,
        address: *const Address,
        listener: ListenerProc,
        client: *mut c_void,
    ) -> OsStatus;
    pub(super) fn AudioObjectAddPropertyListenerBlock(
        object: ObjectId,
        address: *const Address,
        queue: *mut c_void,
        listener: *const c_void,
    ) -> OsStatus;
    #[cfg(test)]
    pub(super) fn AudioHardwareCreateAggregateDevice(
        description: CfRef,
        device: *mut ObjectId,
    ) -> OsStatus;
    #[cfg(test)]
    pub(super) fn AudioHardwareDestroyAggregateDevice(device: ObjectId) -> OsStatus;
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    pub(super) fn AudioComponentFindNext(
        after: RawComponent,
        description: *const ComponentDescription,
    ) -> RawComponent;
    pub(super) fn AudioComponentInstanceNew(
        component: RawComponent,
        instance: *mut RawUnit,
    ) -> OsStatus;
    pub(super) fn AudioComponentInstanceDispose(instance: RawUnit) -> OsStatus;
    pub(super) fn AudioUnitInitialize(unit: RawUnit) -> OsStatus;
    pub(super) fn AudioUnitUninitialize(unit: RawUnit) -> OsStatus;
    pub(super) fn AudioUnitGetProperty(
        unit: RawUnit,
        property: u32,
        scope: u32,
        element: u32,
        data: *mut c_void,
        size: *mut u32,
    ) -> OsStatus;
    pub(super) fn AudioUnitSetProperty(
        unit: RawUnit,
        property: u32,
        scope: u32,
        element: u32,
        data: *const c_void,
        size: u32,
    ) -> OsStatus;
    pub(super) fn AudioUnitRender(
        unit: RawUnit,
        flags: *mut u32,
        time: *const TimeStamp,
        bus: u32,
        frames: u32,
        data: *mut BufferList,
    ) -> OsStatus;
    pub(super) fn AudioOutputUnitStart(unit: RawUnit) -> OsStatus;
    pub(super) fn AudioOutputUnitStop(unit: RawUnit) -> OsStatus;
    pub(super) fn AudioConverterNew(
        from: *const StreamFormat,
        to: *const StreamFormat,
        converter: *mut RawConverter,
    ) -> OsStatus;
    pub(super) fn AudioConverterDispose(converter: RawConverter) -> OsStatus;
    pub(super) fn AudioConverterFillComplexBuffer(
        converter: RawConverter,
        supply: InputDataProc,
        user: *mut c_void,
        packets: *mut u32,
        data: *mut BufferList,
        descriptions: *mut c_void,
    ) -> OsStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub(super) fn CFRelease(object: CfRef);
    pub(super) fn CFStringCreateWithBytes(
        allocator: CfRef,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> CfRef;
    pub(super) fn CFStringGetLength(string: CfRef) -> isize;
    pub(super) fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    pub(super) fn CFStringGetCString(
        string: CfRef,
        buffer: *mut c_char,
        size: isize,
        encoding: u32,
    ) -> u8;
}
