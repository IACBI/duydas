//! Hand-written WASAPI and MMDevice declarations: only what the streams use, checked against
//! the Windows SDK headers (Audioclient.h, AudioSessionTypes.h, mmdeviceapi.h, propsys.h,
//! propidl.h, mmreg.h, ksmedia.h, functiondiscoverykeys_devpkey.h, avrt.h, combaseapi.h,
//! synchapi.h).
//!
//! ole32.dll and avrt.dll are loaded the first time something asks for audio.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::com::{Guid, Handle, Hresult, Interface, This, Unknown, functions, guid, library};

pub(super) const CLSID_ENUMERATOR: Guid = guid(0xbcde0395_e52f_467c_8e3d_c4579291692e);
pub(super) const IID_ENUMERATOR: Guid = guid(0xa95664d2_9614_4f35_a746_de8db63617e6);
pub(super) const IID_CLIENT: Guid = guid(0x1cb9ad4c_dbfa_4c32_b178_c2f568a703b2);
pub(super) const IID_CLIENT2: Guid = guid(0x726778cd_f60a_4eda_82de_e47610cd78aa);
pub(super) const IID_RENDER: Guid = guid(0xf294acfc_3146_4483_a7bf_addca7c260e2);
pub(super) const IID_CAPTURE: Guid = guid(0xc8adbd64_e71e_48a0_a4de_185c395cd317);
pub(super) const IID_NOTIFICATION: Guid = guid(0x7991eec9_7e89_4d85_8390_6c703cec60c0);
const SUBTYPE_FLOAT: Guid = guid(0x00000003_0000_0010_8000_00aa00389b71);

/// PKEY_Device_FriendlyName.
pub(super) const FRIENDLY_NAME: PropertyKey = PropertyKey {
    format: guid(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    id: 14,
};

pub(super) const RENDER: u32 = 0;
pub(super) const CAPTURE: u32 = 1;
/// eCommunications: the device for calls.
pub(super) const COMMUNICATIONS: u32 = 2;
pub(super) const DEVICE_STATE_ACTIVE: u32 = 1;
/// CLSCTX_ALL.
pub(super) const CLSCTX_ALL: u32 = 0x17;
pub(super) const STGM_READ: u32 = 0;
pub(super) const VT_LPWSTR: u16 = 31;
pub(super) const COINIT_MULTITHREADED: u32 = 0;

pub(super) const SHAREMODE_SHARED: u32 = 0;
pub(super) const STREAMFLAGS_LOOPBACK: u32 = 0x0002_0000;
pub(super) const STREAMFLAGS_EVENTCALLBACK: u32 = 0x0004_0000;
pub(super) const STREAMFLAGS_SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
pub(super) const STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x8000_0000;
/// AudioCategory_Other, which is what a stream has that does not say.
pub(super) const CATEGORY_OTHER: u32 = 0;
pub(super) const STREAMOPTIONS_RAW: u32 = 1;
pub(super) const BUFFERFLAGS_DATA_DISCONTINUITY: u32 = 1;
pub(super) const BUFFERFLAGS_SILENT: u32 = 2;

const fn audclnt(code: u32) -> Hresult {
    (0x8889_0000 | code) as i32
}
pub(super) const E_DEVICE_INVALIDATED: Hresult = audclnt(0x004);
pub(super) const E_DEVICE_IN_USE: Hresult = audclnt(0x00a);
pub(super) const E_SERVICE_NOT_RUNNING: Hresult = audclnt(0x010);
/// HRESULT_FROM_WIN32(ERROR_NOT_FOUND).
pub(super) const E_NOTFOUND: Hresult = 0x8007_0490_u32 as i32;

pub(super) const WAIT_OBJECT_0: u32 = 0;
pub(super) const WAIT_TIMEOUT: u32 = 0x102;
pub(super) const WAIT_FAILED: u32 = 0xffff_ffff;

/// 100-nanosecond units.
pub(super) type ReferenceTime = i64;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct PropertyKey {
    pub(super) format: Guid,
    pub(super) id: u32,
}

/// PROPVARIANT, read only for strings. Its union holds 8-byte values on every target.
#[repr(C, align(8))]
#[derive(Debug, Default)]
pub(super) struct PropVariant {
    pub(super) vt: u16,
    reserved: [u16; 3],
    pub(super) data: [usize; 2],
}

/// WAVEFORMATEXTENSIBLE, which mmreg.h packs to bytes.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub(super) struct WaveFormat {
    tag: u16,
    channels: u16,
    rate: u32,
    bytes_per_second: u32,
    block_align: u16,
    bits: u16,
    extra: u16,
    valid_bits: u16,
    channel_mask: u32,
    subformat: Guid,
}

const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;
const SPEAKER_FRONT_LEFT: u32 = 0x1;
const SPEAKER_FRONT_RIGHT: u32 = 0x2;
const SPEAKER_FRONT_CENTER: u32 = 0x4;

impl WaveFormat {
    /// 32-bit float at `rate`, mono in the center or stereo.
    pub(super) fn float(rate: u32, channels: u16) -> Self {
        let block_align = channels * 4;
        Self {
            tag: WAVE_FORMAT_EXTENSIBLE,
            channels,
            rate,
            bytes_per_second: rate * u32::from(block_align),
            block_align,
            bits: 32,
            extra: (size_of::<Self>() - 18) as u16,
            valid_bits: 32,
            channel_mask: if channels == 1 {
                SPEAKER_FRONT_CENTER
            } else {
                SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT
            },
            subformat: SUBTYPE_FLOAT,
        }
    }
}

// Layouts must match the SDK exactly; these catch a wrong field type or order.
const _: () = {
    assert!(size_of::<WaveFormat>() == 40);
    assert!(size_of::<PropertyKey>() == 20);
    assert!(align_of::<PropVariant>() == 8);
    assert!(std::mem::offset_of!(PropVariant, data) == 8);
    #[cfg(target_pointer_width = "64")]
    assert!(size_of::<PropVariant>() == 24);
    #[cfg(target_pointer_width = "32")]
    assert!(size_of::<PropVariant>() == 16);
};

type Get<T> = unsafe extern "system" fn(This, *mut T) -> Hresult;
type Do = unsafe extern "system" fn(This) -> Hresult;

/// IMMDeviceEnumerator.
#[repr(C)]
pub(super) struct Enumerator {
    pub(super) unknown: Unknown,
    pub(super) endpoints: unsafe extern "system" fn(This, u32, u32, *mut This) -> Hresult,
    pub(super) default: unsafe extern "system" fn(This, u32, u32, *mut This) -> Hresult,
    pub(super) device: unsafe extern "system" fn(This, *const u16, *mut This) -> Hresult,
    pub(super) register: unsafe extern "system" fn(This, This) -> Hresult,
    pub(super) unregister: unsafe extern "system" fn(This, This) -> Hresult,
}

/// IMMDeviceCollection.
#[repr(C)]
pub(super) struct Collection {
    pub(super) unknown: Unknown,
    pub(super) count: Get<u32>,
    pub(super) item: unsafe extern "system" fn(This, u32, *mut This) -> Hresult,
}

/// IMMDevice.
#[repr(C)]
pub(super) struct MmDevice {
    pub(super) unknown: Unknown,
    pub(super) activate:
        unsafe extern "system" fn(This, *const Guid, u32, *const PropVariant, *mut This) -> Hresult,
    pub(super) properties: unsafe extern "system" fn(This, u32, *mut This) -> Hresult,
    pub(super) id: Get<*mut u16>,
    pub(super) state: Get<u32>,
}

/// IPropertyStore.
#[repr(C)]
pub(super) struct PropertyStore {
    pub(super) unknown: Unknown,
    pub(super) count: Get<u32>,
    pub(super) key_at: unsafe extern "system" fn(This, u32, *mut PropertyKey) -> Hresult,
    pub(super) value:
        unsafe extern "system" fn(This, *const PropertyKey, *mut PropVariant) -> Hresult,
    pub(super) set_value:
        unsafe extern "system" fn(This, *const PropertyKey, *const PropVariant) -> Hresult,
    pub(super) commit: Do,
}

/// IAudioClient.
#[repr(C)]
pub(super) struct Client {
    pub(super) unknown: Unknown,
    pub(super) initialize: unsafe extern "system" fn(
        This,
        u32,
        u32,
        ReferenceTime,
        ReferenceTime,
        *const WaveFormat,
        *const Guid,
    ) -> Hresult,
    pub(super) buffer_size: Get<u32>,
    pub(super) latency: Get<ReferenceTime>,
    pub(super) padding: Get<u32>,
    pub(super) format_supported:
        unsafe extern "system" fn(This, u32, *const WaveFormat, *mut *mut WaveFormat) -> Hresult,
    pub(super) mix_format: Get<*mut WaveFormat>,
    pub(super) period:
        unsafe extern "system" fn(This, *mut ReferenceTime, *mut ReferenceTime) -> Hresult,
    pub(super) start: Do,
    pub(super) stop: Do,
    pub(super) reset: Do,
    pub(super) set_event: unsafe extern "system" fn(This, Handle) -> Hresult,
    pub(super) service: unsafe extern "system" fn(This, *const Guid, *mut This) -> Hresult,
}

/// IAudioClient2.
#[repr(C)]
pub(super) struct Client2 {
    pub(super) client: Client,
    pub(super) offload_capable: unsafe extern "system" fn(This, u32, *mut i32) -> Hresult,
    pub(super) set_properties: unsafe extern "system" fn(This, *const ClientProperties) -> Hresult,
    pub(super) buffer_limits: unsafe extern "system" fn(
        This,
        *const WaveFormat,
        i32,
        *mut ReferenceTime,
        *mut ReferenceTime,
    ) -> Hresult,
}

/// AudioClientProperties.
#[repr(C)]
#[derive(Debug)]
pub(super) struct ClientProperties {
    pub(super) size: u32,
    pub(super) offload: i32,
    pub(super) category: u32,
    pub(super) options: u32,
}

/// IAudioRenderClient.
#[repr(C)]
pub(super) struct Render {
    pub(super) unknown: Unknown,
    pub(super) buffer: unsafe extern "system" fn(This, u32, *mut *mut u8) -> Hresult,
    pub(super) release: unsafe extern "system" fn(This, u32, u32) -> Hresult,
}

/// IAudioCaptureClient.
#[repr(C)]
pub(super) struct Capture {
    pub(super) unknown: Unknown,
    pub(super) buffer: unsafe extern "system" fn(
        This,
        *mut *mut u8,
        *mut u32,
        *mut u32,
        *mut u64,
        *mut u64,
    ) -> Hresult,
    pub(super) release: unsafe extern "system" fn(This, u32) -> Hresult,
    pub(super) next_packet: Get<u32>,
}

/// IMMNotificationClient, which this side implements.
#[repr(C)]
pub(super) struct Notification {
    pub(super) unknown: Unknown,
    pub(super) state_changed: unsafe extern "system" fn(This, *const u16, u32) -> Hresult,
    pub(super) added: unsafe extern "system" fn(This, *const u16) -> Hresult,
    pub(super) removed: unsafe extern "system" fn(This, *const u16) -> Hresult,
    pub(super) default_changed: unsafe extern "system" fn(This, u32, u32, *const u16) -> Hresult,
    pub(super) property_changed:
        unsafe extern "system" fn(This, *const u16, PropertyKey) -> Hresult,
}

// SAFETY: each starts with `Unknown` and follows its interface's table in the SDK's headers.
unsafe impl Interface for Enumerator {}
// SAFETY: as above.
unsafe impl Interface for Collection {}
// SAFETY: as above.
unsafe impl Interface for MmDevice {}
// SAFETY: as above.
unsafe impl Interface for PropertyStore {}
// SAFETY: as above.
unsafe impl Interface for Client {}
// SAFETY: as above.
unsafe impl Interface for Client2 {}
// SAFETY: as above.
unsafe impl Interface for Render {}
// SAFETY: as above.
unsafe impl Interface for Capture {}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub(super) fn CreateEventW(
        attributes: *const c_void,
        manual_reset: i32,
        initial: i32,
        name: *const u16,
    ) -> Handle;
    pub(super) safe fn SetEvent(event: Handle) -> i32;
    pub(super) safe fn CloseHandle(handle: Handle) -> i32;
    pub(super) safe fn GetLastError() -> u32;
    pub(super) fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    pub(super) fn WaitForMultipleObjects(
        count: u32,
        handles: *const Handle,
        wait_all: i32,
        milliseconds: u32,
    ) -> u32;
}

/// What the streams call in ole32.dll and avrt.dll.
pub(super) struct Api {
    pub(super) initialize: unsafe extern "system" fn(*const c_void, u32) -> Hresult,
    pub(super) uninitialize: unsafe extern "system" fn(),
    pub(super) create:
        unsafe extern "system" fn(*const Guid, This, u32, *const Guid, *mut This) -> Hresult,
    pub(super) free: unsafe extern "system" fn(*mut c_void),
    pub(super) clear: unsafe extern "system" fn(*mut PropVariant) -> Hresult,
    /// Missing where the multimedia class scheduler is: the thread then runs at its usual
    /// priority.
    pub(super) boost: Option<unsafe extern "system" fn(*const u16, *mut u32) -> Handle>,
    pub(super) unboost: Option<unsafe extern "system" fn(Handle) -> i32>,
}

impl Api {
    /// The libraries, loaded the first time.
    pub(super) fn get() -> Option<&'static Self> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(Self::load).as_ref()
    }

    fn load() -> Option<Self> {
        let ole = library("ole32.dll")?;
        let avrt = library("avrt.dll");
        Some(Self {
            initialize: functions!(ole, c"CoInitializeEx")?,
            uninitialize: functions!(ole, c"CoUninitialize")?,
            create: functions!(ole, c"CoCreateInstance")?,
            free: functions!(ole, c"CoTaskMemFree")?,
            clear: functions!(ole, c"PropVariantClear")?,
            boost: avrt.and_then(|avrt| functions!(avrt, c"AvSetMmThreadCharacteristicsW")),
            unboost: avrt.and_then(|avrt| functions!(avrt, c"AvRevertMmThreadCharacteristics")),
        })
    }
}
