//! Hand-written COM and UI Automation declarations: only what the bridge uses, checked against
//! the Windows SDK headers (UIAutomationCore.h, UIAutomationCoreApi.h, UIAutomationClient.h,
//! oaidl.h, oleauto.h).
//!
//! The libraries are loaded once something asks for the window's tree, so a start without
//! assistive technology does not pay for them.

use std::ffi::{CStr, c_void};
use std::mem::ManuallyDrop;
use std::panic::{self, AssertUnwindSafe};
use std::ptr::{self, NonNull};
use std::sync::{Arc, OnceLock};

use crate::window::imp::ffi::Handle;

pub(super) type Hresult = i32;
/// An interface pointer: a pointer to a pointer to the interface's table of methods.
pub(super) type This = *mut c_void;

pub(super) const S_OK: Hresult = 0;
pub(super) const E_FAIL: Hresult = 0x8000_4005_u32 as i32;
pub(super) const E_INVALIDARG: Hresult = 0x8007_0057_u32 as i32;
pub(super) const E_NOINTERFACE: Hresult = 0x8000_4002_u32 as i32;
pub(super) const E_OUTOFMEMORY: Hresult = 0x8007_000E_u32 as i32;
pub(super) const E_POINTER: Hresult = 0x8000_4003_u32 as i32;
pub(super) const NOT_ENABLED: Hresult = 0x8004_0200_u32 as i32;
pub(super) const NOT_AVAILABLE: Hresult = 0x8004_0201_u32 as i32;
pub(super) const INVALID_OPERATION: Hresult = 0x8013_1509_u32 as i32;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Guid {
    a: u32,
    b: u16,
    c: u16,
    d: [u8; 8],
}

const fn guid(value: u128) -> Guid {
    Guid {
        a: (value >> 96) as u32,
        b: (value >> 80) as u16,
        c: (value >> 64) as u16,
        d: (value as u64).to_be_bytes(),
    }
}

pub(super) const IID_UNKNOWN: Guid = guid(0x00000000_0000_0000_c000_000000000046);
pub(super) const IID_SIMPLE: Guid = guid(0xd6dd68d1_86fd_4332_8666_9abedea2d24c);
pub(super) const IID_FRAGMENT: Guid = guid(0xf7063da8_8359_439c_9297_bbc5299a7d87);
pub(super) const IID_ROOT: Guid = guid(0x620ce2a5_ab8f_40a9_86cb_de3c75599b58);
pub(super) const IID_INVOKE: Guid = guid(0x54fcb24b_e18e_47a2_b4d3_eccbe77599a2);
pub(super) const IID_VALUE: Guid = guid(0xc7935180_6fb3_4201_b174_7df73adbf64a);
pub(super) const IID_EXPAND: Guid = guid(0xd847d3a5_cab0_4a98_8c32_ecb45c59ad24);
pub(super) const IID_SELECTION: Guid = guid(0xfb8b03af_3bdf_48d4_bd36_1a65793be168);
pub(super) const IID_SELECTION_ITEM: Guid = guid(0x2acad808_b2d4_452d_a407_91ff1ad167b2);
pub(super) const IID_SCROLL_ITEM: Guid = guid(0x2360c714_4bf1_4b26_ba65_9b21316127eb);
pub(super) const IID_TEXT: Guid = guid(0x3589c92c_63f3_4367_99bb_ada653b77cf2);
pub(super) const IID_RANGE: Guid = guid(0x5347ad7b_c355_46f8_aff5_909033582f63);

/// A method that gives one thing.
pub(super) type Get<T> = unsafe extern "system" fn(This, *mut T) -> Hresult;
/// A method that looks something up.
pub(super) type Find<K, T> = unsafe extern "system" fn(This, K, *mut T) -> Hresult;
/// A method that does something.
pub(super) type Do = unsafe extern "system" fn(This) -> Hresult;

#[repr(C)]
pub(super) struct Unknown {
    pub(super) query: Find<*const Guid, This>,
    pub(super) add_ref: unsafe extern "system" fn(This) -> u32,
    pub(super) release: unsafe extern "system" fn(This) -> u32,
}

/// IRawElementProviderSimple.
#[repr(C)]
pub(super) struct Simple {
    pub(super) unknown: Unknown,
    pub(super) options: Get<i32>,
    pub(super) pattern: Find<i32, This>,
    pub(super) property: Find<i32, Variant>,
    pub(super) host: Get<This>,
}

/// IRawElementProviderFragment.
#[repr(C)]
pub(super) struct Fragment {
    pub(super) unknown: Unknown,
    pub(super) navigate: Find<i32, This>,
    pub(super) runtime_id: Get<SafeArray>,
    pub(super) bounds: Get<UiaRect>,
    pub(super) embedded: Get<SafeArray>,
    pub(super) set_focus: Do,
    pub(super) root: Get<This>,
}

/// IRawElementProviderFragmentRoot.
#[repr(C)]
pub(super) struct Root {
    pub(super) unknown: Unknown,
    pub(super) from_point: unsafe extern "system" fn(This, f64, f64, *mut This) -> Hresult,
    pub(super) focus: Get<This>,
}

/// IInvokeProvider.
#[repr(C)]
pub(super) struct Invoke {
    pub(super) unknown: Unknown,
    pub(super) invoke: Do,
}

/// IValueProvider.
#[repr(C)]
pub(super) struct Value {
    pub(super) unknown: Unknown,
    pub(super) set: unsafe extern "system" fn(This, *const u16) -> Hresult,
    pub(super) get: Get<Bstr>,
    pub(super) read_only: Get<i32>,
}

/// IExpandCollapseProvider.
#[repr(C)]
pub(super) struct Expand {
    pub(super) unknown: Unknown,
    pub(super) expand: Do,
    pub(super) collapse: Do,
    pub(super) state: Get<i32>,
}

/// ISelectionProvider.
#[repr(C)]
pub(super) struct Selection {
    pub(super) unknown: Unknown,
    pub(super) get: Get<SafeArray>,
    pub(super) multiple: Get<i32>,
    pub(super) required: Get<i32>,
}

/// ISelectionItemProvider.
#[repr(C)]
pub(super) struct SelectionItem {
    pub(super) unknown: Unknown,
    pub(super) select: Do,
    pub(super) add: Do,
    pub(super) remove: Do,
    pub(super) selected: Get<i32>,
    pub(super) container: Get<This>,
}

/// IScrollItemProvider.
#[repr(C)]
pub(super) struct ScrollItem {
    pub(super) unknown: Unknown,
    pub(super) scroll: Do,
}

/// ITextProvider.
#[repr(C)]
pub(super) struct Text {
    pub(super) unknown: Unknown,
    pub(super) selection: Get<SafeArray>,
    pub(super) visible: Get<SafeArray>,
    pub(super) from_child: Find<This, This>,
    pub(super) from_point: Find<UiaPoint, This>,
    pub(super) document: Get<This>,
    pub(super) supported: Get<i32>,
}

/// ITextRangeProvider.
#[repr(C)]
pub(super) struct Range {
    pub(super) unknown: Unknown,
    pub(super) clone: Get<This>,
    pub(super) compare: Find<This, i32>,
    pub(super) compare_ends: unsafe extern "system" fn(This, i32, This, i32, *mut i32) -> Hresult,
    pub(super) expand: unsafe extern "system" fn(This, i32) -> Hresult,
    pub(super) find_attribute:
        unsafe extern "system" fn(This, i32, Variant, i32, *mut This) -> Hresult,
    pub(super) find_text: unsafe extern "system" fn(This, Bstr, i32, i32, *mut This) -> Hresult,
    pub(super) attribute: Find<i32, Variant>,
    pub(super) rects: Get<SafeArray>,
    pub(super) element: Get<This>,
    pub(super) text: Find<i32, Bstr>,
    pub(super) step: unsafe extern "system" fn(This, i32, i32, *mut i32) -> Hresult,
    pub(super) step_end: unsafe extern "system" fn(This, i32, i32, i32, *mut i32) -> Hresult,
    pub(super) move_end: unsafe extern "system" fn(This, i32, This, i32) -> Hresult,
    pub(super) select: Do,
    pub(super) add: Do,
    pub(super) remove: Do,
    pub(super) scroll: unsafe extern "system" fn(This, i32) -> Hresult,
    pub(super) children: Get<SafeArray>,
}

pub(super) type Bstr = *mut u16;
pub(super) type SafeArray = *mut c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct UiaRect {
    pub(super) left: f64,
    pub(super) top: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct UiaPoint {
    pub(super) x: f64,
    pub(super) y: f64,
}

/// VARIANT. The value is the start of the SDK's union: every type here fits in its first eight
/// bytes, lowest first.
#[repr(C)]
#[derive(Debug, Default)]
pub(super) struct Variant {
    pub(super) kind: u16,
    reserved: [u16; 3],
    pub(super) value: u64,
    #[cfg(target_pointer_width = "64")]
    rest: u64,
}

pub(super) const VT_I4: u16 = 3;
pub(super) const VT_R8: u16 = 5;
pub(super) const VT_BSTR: u16 = 8;
pub(super) const VT_BOOL: u16 = 11;
pub(super) const VT_UNKNOWN: u16 = 13;

// Layouts must match the SDK exactly.
const _: () = {
    assert!(size_of::<Guid>() == 16);
    assert!(size_of::<Variant>() == 8 + 2 * size_of::<usize>());
    assert!(std::mem::offset_of!(Variant, value) == 8);
    assert!(size_of::<Simple>() == 7 * size_of::<usize>());
    assert!(size_of::<Fragment>() == 9 * size_of::<usize>());
    assert!(size_of::<Text>() == 9 * size_of::<usize>());
    assert!(size_of::<Range>() == 21 * size_of::<usize>());
};

impl Variant {
    fn new(kind: u16, value: u64) -> Self {
        Self {
            kind,
            value,
            ..Self::default()
        }
    }

    pub(super) fn int(value: i32) -> Self {
        Self::new(VT_I4, u64::from(value as u32))
    }

    pub(super) fn bool(value: bool) -> Self {
        Self::new(VT_BOOL, if value { 0xFFFF } else { 0 })
    }

    /// Whoever gets the variant frees the string.
    pub(super) fn bstr(value: Bstr) -> Self {
        Self::new(VT_BSTR, value.expose_provenance() as u64)
    }

    /// Whoever gets the variant releases the object.
    pub(super) fn unknown(value: This) -> Self {
        Self::new(VT_UNKNOWN, value.expose_provenance() as u64)
    }
}

// Window messages and object ids.
pub(super) const ROOT_OBJECT_ID: i32 = -25;
pub(super) const APPEND_RUNTIME_ID: i32 = 3;

// Properties.
pub(super) const CONTROL_TYPE: i32 = 30003;
pub(super) const NAME: i32 = 30005;
pub(super) const HAS_FOCUS: i32 = 30008;
pub(super) const IS_FOCUSABLE: i32 = 30009;
pub(super) const IS_ENABLED: i32 = 30010;
pub(super) const IS_CONTROL: i32 = 30016;
pub(super) const IS_CONTENT: i32 = 30017;
pub(super) const IS_OFFSCREEN: i32 = 30022;
pub(super) const FRAMEWORK_ID: i32 = 30024;
pub(super) const VALUE_VALUE: i32 = 30045;
pub(super) const EXPAND_STATE: i32 = 30070;
pub(super) const POSITION_IN_SET: i32 = 30152;
pub(super) const SIZE_OF_SET: i32 = 30153;
pub(super) const HEADING_LEVEL: i32 = 30173;
/// The heading level that is none; level 1 is the next.
pub(super) const HEADING_NONE: i32 = 80050;
/// A text attribute.
pub(super) const IS_READ_ONLY: i32 = 40015;

// Control types.
pub(super) const BUTTON: i32 = 50000;
pub(super) const COMBO_BOX: i32 = 50003;
pub(super) const EDIT: i32 = 50004;
pub(super) const LIST_ITEM: i32 = 50007;
pub(super) const LIST: i32 = 50008;
pub(super) const TEXT: i32 = 50020;
pub(super) const WINDOW: i32 = 50032;

// Patterns.
pub(super) const INVOKE_PATTERN: i32 = 10000;
pub(super) const SELECTION_PATTERN: i32 = 10001;
pub(super) const VALUE_PATTERN: i32 = 10002;
pub(super) const EXPAND_PATTERN: i32 = 10005;
pub(super) const SELECTION_ITEM_PATTERN: i32 = 10010;
pub(super) const TEXT_PATTERN: i32 = 10014;
pub(super) const SCROLL_ITEM_PATTERN: i32 = 10017;

// Events.
pub(super) const FOCUS_CHANGED: i32 = 20005;
pub(super) const ELEMENT_SELECTED: i32 = 20012;
pub(super) const TEXT_SELECTION_CHANGED: i32 = 20014;
pub(super) const TEXT_CHANGED: i32 = 20015;
pub(super) const CHILDREN_INVALIDATED: i32 = 2;
pub(super) const NOTIFICATION_OTHER: i32 = 4;
/// Said after what the screen reader is saying, all of it.
pub(super) const NOTIFICATION_ALL: i32 = 2;

pub(super) const SERVER_SIDE_PROVIDER: i32 = 2;
pub(super) const SELECTS_ONE_RANGE: i32 = 1;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: Handle, flags: u32) -> Handle;
    fn GetProcAddress(module: Handle, name: *const std::ffi::c_char) -> *const c_void;
    pub(super) fn lstrlenW(text: *const u16) -> i32;
}

/// Only Windows' own directory: a file of the same name elsewhere is never loaded.
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0800;

/// What the bridge calls in UIAutomationCore.dll and oleaut32.dll.
pub(super) struct Api {
    pub(super) return_provider: unsafe extern "system" fn(Handle, usize, isize, This) -> isize,
    pub(super) host_provider: unsafe extern "system" fn(Handle, *mut This) -> Hresult,
    pub(super) raise: unsafe extern "system" fn(This, i32) -> Hresult,
    pub(super) raise_property: unsafe extern "system" fn(This, i32, Variant, Variant) -> Hresult,
    pub(super) raise_structure: unsafe extern "system" fn(This, i32, *const i32, i32) -> Hresult,
    /// Since Windows 10 version 1709.
    pub(super) raise_notification:
        Option<unsafe extern "system" fn(This, i32, i32, Bstr, Bstr) -> Hresult>,
    pub(super) listening: unsafe extern "system" fn() -> i32,
    pub(super) not_supported: unsafe extern "system" fn(*mut This) -> Hresult,
    new_string: unsafe extern "system" fn(*const u16, u32) -> Bstr,
    free_string: unsafe extern "system" fn(Bstr),
    string_length: unsafe extern "system" fn(Bstr) -> u32,
    new_array: unsafe extern "system" fn(u16, i32, u32) -> SafeArray,
    put_element: unsafe extern "system" fn(SafeArray, *const i32, *const c_void) -> Hresult,
    pub(super) free_array: unsafe extern "system" fn(SafeArray) -> Hresult,
}

fn library(name: &str) -> Option<Handle> {
    let name = super::super::wide(name);
    // SAFETY: the name is NUL-terminated and outlives the call.
    let module = unsafe { LoadLibraryExW(name.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32) };
    (module != 0).then_some(module)
}

/// The function a library exports under this name.
///
/// # Safety
/// `F` must be that function's type.
unsafe fn function<F: Copy>(module: Handle, name: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
    // SAFETY: the module stays loaded; the name is NUL-terminated.
    let address = unsafe { GetProcAddress(module, name.as_ptr()) };
    if address.is_null() {
        return None;
    }
    // SAFETY: a function's address, which the caller says is of type F.
    Some(unsafe { std::mem::transmute_copy::<*const c_void, F>(&address) })
}

macro_rules! functions {
    ($module:expr, $name:literal) => {
        // SAFETY: the field's type is the function's, from the SDK's headers.
        unsafe { function($module, $name) }
    };
}

impl Api {
    /// The libraries, loaded the first time.
    pub(super) fn get() -> Option<&'static Self> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(Self::load).as_ref()
    }

    fn load() -> Option<Self> {
        let uia = library("UIAutomationCore.dll")?;
        let ole = library("oleaut32.dll")?;
        Some(Self {
            return_provider: functions!(uia, c"UiaReturnRawElementProvider")?,
            host_provider: functions!(uia, c"UiaHostProviderFromHwnd")?,
            raise: functions!(uia, c"UiaRaiseAutomationEvent")?,
            raise_property: functions!(uia, c"UiaRaiseAutomationPropertyChangedEvent")?,
            raise_structure: functions!(uia, c"UiaRaiseStructureChangedEvent")?,
            raise_notification: functions!(uia, c"UiaRaiseNotificationEvent"),
            listening: functions!(uia, c"UiaClientsAreListening")?,
            not_supported: functions!(uia, c"UiaGetReservedNotSupportedValue")?,
            new_string: functions!(ole, c"SysAllocStringLen")?,
            free_string: functions!(ole, c"SysFreeString")?,
            string_length: functions!(ole, c"SysStringLen")?,
            new_array: functions!(ole, c"SafeArrayCreateVector")?,
            put_element: functions!(ole, c"SafeArrayPutElement")?,
            free_array: functions!(ole, c"SafeArrayDestroy")?,
        })
    }

    /// A string whoever gets it frees.
    pub(super) fn string(&self, text: &str) -> Result<Bstr, Hresult> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let length = u32::try_from(units.len()).map_err(|_| E_OUTOFMEMORY)?;
        // SAFETY: `units` holds that many units; the function copies them.
        let string = unsafe { (self.new_string)(units.as_ptr(), length) };
        if string.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        Ok(string)
    }

    /// Frees a string from [`string`](Self::string) that went to no one.
    pub(super) fn free(&self, string: Bstr) {
        // SAFETY: allocated by SysAllocStringLen, and the caller gives it up.
        unsafe { (self.free_string)(string) };
    }

    /// The text of a string a caller passed in.
    ///
    /// # Safety
    /// `string` must be a BSTR or null.
    pub(super) unsafe fn read(&self, string: Bstr) -> String {
        let Some(units) = NonNull::new(string) else {
            return String::new();
        };
        // SAFETY: a BSTR, as the caller says.
        let length = unsafe { (self.string_length)(string) };
        // SAFETY: a BSTR holds as many units as its length says.
        let units = unsafe { NonNull::slice_from_raw_parts(units, length as usize).as_ref() };
        String::from_utf16_lossy(units)
    }

    /// An array of one kind of thing, each a pointer to it or, for objects, the object.
    fn array(
        &self,
        kind: u16,
        items: impl ExactSizeIterator<Item = *const c_void>,
    ) -> Result<SafeArray, Hresult> {
        let count = u32::try_from(items.len()).map_err(|_| E_OUTOFMEMORY)?;
        // SAFETY: plain values.
        let array = unsafe { (self.new_array)(kind, 0, count) };
        if array.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        for (index, item) in (0_i32..).zip(items) {
            // SAFETY: the array is live and has room at the index; the callers below pass items
            // of its kind, which the function copies, or retains if they are objects.
            let result = unsafe { (self.put_element)(array, &raw const index, item) };
            if result < 0 {
                // SAFETY: the array just created, which no one else has.
                unsafe { (self.free_array)(array) };
                return Err(result);
            }
        }
        Ok(array)
    }

    pub(super) fn ints(&self, values: &[i32]) -> Result<SafeArray, Hresult> {
        self.array(VT_I4, values.iter().map(|v| ptr::from_ref(v).cast()))
    }

    pub(super) fn doubles(&self, values: &[f64]) -> Result<SafeArray, Hresult> {
        self.array(VT_R8, values.iter().map(|v| ptr::from_ref(v).cast()))
    }

    pub(super) fn objects<O: Object>(&self, objects: &[Arc<O>]) -> Result<SafeArray, Hresult> {
        self.array(VT_UNKNOWN, objects.iter().map(|o| Arc::as_ptr(o).cast()))
    }
}

/// An object other programs get at through COM: a struct that starts with a reference to each of
/// its interfaces' tables, in the order of their slots. An interface pointer points to one of
/// those references, and stands for a count of the object's `Arc`.
///
/// # Safety
/// The type must be `#[repr(C)]` and start with a table for each slot [`slot`](Self::slot)
/// gives, the first starting with the methods [`unknown`] makes for slot 0, and so on.
pub(super) unsafe trait Object: Send + Sync {
    /// The slot of an interface.
    fn slot(&self, interface: &Guid) -> Option<usize>;
}

/// The object an interface pointer belongs to.
fn base<O: Object>(this: This, slot: usize) -> *const O {
    this.cast::<*const c_void>()
        .wrapping_sub(slot)
        .cast::<O>()
        .cast_const()
}

/// An object's interface pointer.
fn interface<O: Object>(object: *const O, slot: usize) -> This {
    object
        .cast_mut()
        .cast::<*const c_void>()
        .wrapping_add(slot)
        .cast()
}

/// The object a method was called on.
///
/// # Safety
/// `this` must be the interface pointer of an `O` at this slot, alive for `'a`.
pub(super) unsafe fn object<'a, O: Object>(this: This, slot: usize) -> &'a O {
    // SAFETY: the object's address, as the caller says.
    unsafe { &*base::<O>(this, slot) }
}

/// Gives an object away: whoever gets the pointer releases it.
pub(super) fn give<O: Object>(object: Arc<O>, slot: usize) -> This {
    interface(Arc::into_raw(object), slot)
}

/// Lends an object for as long as the `Arc` lives.
pub(super) fn lend<O: Object>(object: &Arc<O>) -> This {
    interface(Arc::as_ptr(object), 0)
}

unsafe extern "system" fn query<O: Object, const SLOT: usize>(
    this: This,
    iid: *const Guid,
    out: *mut This,
) -> Hresult {
    let Some(out) = NonNull::new(out) else {
        return E_POINTER;
    };
    // SAFETY: COM passes where to write the pointer; null tells it there is none.
    unsafe { out.write(ptr::null_mut()) };
    // SAFETY: COM passes a live GUID, or null by mistake.
    let Some(iid) = (unsafe { iid.as_ref() }) else {
        return E_POINTER;
    };
    // SAFETY: COM calls a method with the interface pointer whose table it is in.
    let object = unsafe { object::<O>(this, SLOT) };
    let Some(slot) = guard(|| Ok(object.slot(iid))).ok().flatten() else {
        return E_NOINTERFACE;
    };
    let base = base::<O>(this, SLOT);
    // SAFETY: the pointer stands for a count of the object's Arc.
    unsafe { Arc::increment_strong_count(base) };
    // SAFETY: as above.
    unsafe { out.write(interface(base, slot)) };
    S_OK
}

unsafe extern "system" fn add_ref<O: Object, const SLOT: usize>(this: This) -> u32 {
    // SAFETY: the pointer stands for a count of the object's Arc, which stays.
    let object = ManuallyDrop::new(unsafe { Arc::from_raw(base::<O>(this, SLOT)) });
    let _ = Arc::into_raw(Arc::clone(&object));
    Arc::strong_count(&object) as u32
}

unsafe extern "system" fn release<O: Object, const SLOT: usize>(this: This) -> u32 {
    // SAFETY: the pointer stands for a count of the object's Arc, which the caller gives up.
    let object = unsafe { Arc::from_raw(base::<O>(this, SLOT)) };
    let left = (Arc::strong_count(&object) - 1) as u32;
    // The last count drops what the object holds, the app's text layouts among them.
    let _ = guard(|| {
        drop(object);
        Ok(())
    });
    left
}

/// The methods every interface starts with, for an object's slot.
pub(super) const fn unknown<O: Object, const SLOT: usize>() -> Unknown {
    Unknown {
        query: query::<O, SLOT>,
        add_ref: add_ref::<O, SLOT>,
        release: release::<O, SLOT>,
    }
}

/// Runs a method's body, as UI Automation calls it from its threads: a panic there would abort
/// the process at the system's boundary, so it fails the call instead.
pub(super) fn guard<T>(body: impl FnOnce() -> Result<T, Hresult>) -> Result<T, Hresult> {
    match panic::catch_unwind(AssertUnwindSafe(body)) {
        Ok(result) => result,
        Err(payload) => {
            // Its destructor might panic too, and nothing here could catch that.
            std::mem::forget(payload);
            Err(E_FAIL)
        }
    }
}

/// Methods of an object's interface at a slot, as COM calls them: `get` for those that give
/// something, `act` for those that only do something.
macro_rules! methods {
    ($object:ty, $slot:expr;) => {};
    ($object:ty, $slot:expr; get $name:ident($this:ident $(, $arg:ident: $ty:ty)*) -> $out:ty
        $body:block $($rest:tt)*) => {
        unsafe extern "system" fn $name(this: This, $($arg: $ty,)* out: *mut $out) -> Hresult {
            // Before any work, so that nothing is made with nowhere to put it.
            let Some(out) = ::core::ptr::NonNull::new(out) else {
                return $crate::window::imp::uia::ffi::E_POINTER;
            };
            // SAFETY: COM passes where to write the result; the default stands for none.
            unsafe { out.write(<$out>::default()) };
            // SAFETY: COM calls a method with the interface pointer whose table it is in.
            let $this = unsafe { object::<$object>(this, $slot) };
            match guard(|| -> Result<$out, Hresult> { $body }) {
                Ok(value) => {
                    // SAFETY: as above.
                    unsafe { out.write(value) };
                    S_OK
                }
                Err(code) => code,
            }
        }
        methods!($object, $slot; $($rest)*);
    };
    ($object:ty, $slot:expr; act $name:ident($this:ident $(, $arg:ident: $ty:ty)*)
        $body:block $($rest:tt)*) => {
        unsafe extern "system" fn $name(this: This, $($arg: $ty),*) -> Hresult {
            // SAFETY: COM calls a method with the interface pointer whose table it is in.
            let $this = unsafe { object::<$object>(this, $slot) };
            guard(|| -> Result<(), Hresult> { $body }).err().unwrap_or(S_OK)
        }
        methods!($object, $slot; $($rest)*);
    };
}
pub(super) use methods;
