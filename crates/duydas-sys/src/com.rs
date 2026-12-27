//! What COM clients and objects share: identifiers, the methods every interface starts with,
//! interface pointers that release themselves, and system libraries loaded at run time.
//!
//! Checked against the Windows SDK headers (unknwnbase.h, guiddef.h, libloaderapi.h,
//! combaseapi.h).

use std::ffi::{CStr, OsString, c_void};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::{self, NonNull};

pub(crate) type Hresult = i32;
/// An interface pointer: a pointer to a pointer to the interface's table of methods.
pub(crate) type This = *mut c_void;

/// A pointer-sized handle; 0 is null.
pub(crate) type Handle = isize;

pub(crate) const S_OK: Hresult = 0;
pub(crate) const S_FALSE: Hresult = 1;
pub(crate) const E_NOINTERFACE: Hresult = 0x8000_4002_u32 as i32;
pub(crate) const E_POINTER: Hresult = 0x8000_4003_u32 as i32;
pub(crate) const E_INVALIDARG: Hresult = 0x8007_0057_u32 as i32;
pub(crate) const E_ACCESSDENIED: Hresult = 0x8007_0005_u32 as i32;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guid {
    a: u32,
    b: u16,
    c: u16,
    d: [u8; 8],
}

/// A GUID, written as its usual text reads: `guid(0x00000000_0000_0000_c000_000000000046)`.
pub(crate) const fn guid(value: u128) -> Guid {
    Guid {
        a: (value >> 96) as u32,
        b: (value >> 80) as u16,
        c: (value >> 64) as u16,
        d: (value as u64).to_be_bytes(),
    }
}

pub(crate) const IID_UNKNOWN: Guid = guid(0x00000000_0000_0000_c000_000000000046);

/// The methods every interface's table starts with.
#[repr(C)]
pub(crate) struct Unknown {
    pub(crate) query: unsafe extern "system" fn(This, *const Guid, *mut This) -> Hresult,
    pub(crate) add_ref: unsafe extern "system" fn(This) -> u32,
    pub(crate) release: unsafe extern "system" fn(This) -> u32,
}

/// A table of methods that starts with `Unknown`'s.
///
/// # Safety
/// The type must be `#[repr(C)]` with an `Unknown` as its first field, and match the
/// interface's table in the SDK's headers.
pub(crate) unsafe trait Interface {}

/// An interface pointer this side holds one count of, given back when it drops.
pub(crate) struct Com<V: Interface> {
    this: NonNull<c_void>,
    methods: PhantomData<*const V>,
}

impl<V: Interface> std::fmt::Debug for Com<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Com").field(&self.this).finish()
    }
}

impl<V: Interface> Com<V> {
    /// Takes over a count of an interface pointer a call gave, if it gave one.
    ///
    /// # Safety
    /// `this` must be null or a live pointer to an interface whose table is `V`, with a
    /// count that the caller hands over.
    pub(crate) unsafe fn from_raw(this: This) -> Option<Self> {
        Some(Self {
            this: NonNull::new(this)?,
            methods: PhantomData,
        })
    }

    /// The pointer, to pass as a method's first argument.
    pub(crate) fn this(&self) -> This {
        self.this.as_ptr()
    }

    /// The interface's methods.
    pub(crate) fn methods(&self) -> &V {
        let table = self.this.as_ptr().cast::<*const V>();
        // SAFETY: an interface pointer points at a pointer to its table, as `from_raw` asked.
        let table = unsafe { table.read() };
        // SAFETY: the table lives as long as the object, which this count keeps.
        unsafe { &*table }
    }
}

impl<V: Interface> Drop for Com<V> {
    fn drop(&mut self) {
        let methods = std::ptr::from_ref(self.methods()).cast::<Unknown>();
        // SAFETY: `Interface` says the table starts with `Unknown`'s methods.
        let release = unsafe { (*methods).release };
        // SAFETY: gives back the count this side held.
        unsafe { release(self.this.as_ptr()) };
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: Handle, flags: u32) -> Handle;
    fn GetProcAddress(module: Handle, name: *const std::ffi::c_char) -> *const c_void;
}

/// Only Windows' own directory: a file of the same name elsewhere is never loaded.
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0800;

/// A library from Windows' own directory, loaded once and never unloaded.
pub(crate) fn library(name: &str) -> Option<Handle> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name is NUL-terminated and outlives the call.
    let module = unsafe { LoadLibraryExW(name.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32) };
    (module != 0).then_some(module)
}

/// The function a library exports under this name.
///
/// # Safety
/// `F` must be that function's type.
pub(crate) unsafe fn function<F: Copy>(module: Handle, name: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
    // SAFETY: the module stays loaded; the name is NUL-terminated.
    let address = unsafe { GetProcAddress(module, name.as_ptr()) };
    if address.is_null() {
        return None;
    }
    // SAFETY: a function's address, which the caller says is of type F.
    Some(unsafe { std::mem::transmute_copy::<*const c_void, F>(&address) })
}

/// The function a library exports under this name, as the type of the field it goes in.
macro_rules! functions {
    ($module:expr, $name:literal) => {
        // SAFETY: the field's type is the function's, from the SDK's headers.
        unsafe { $crate::com::function($module, $name) }
    };
}
pub(crate) use functions;

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, kind: u32) -> Hresult;
    fn CoUninitialize();
    fn CoTaskMemFree(memory: *mut c_void);
}

unsafe extern "C" {
    /// Of the C library, which Rust's own links too.
    fn wcslen(text: *const u16) -> usize;
}

/// COM on this thread, as the shell wants it, until dropped.
pub(crate) struct Apartment(PhantomData<*const ()>);

impl Apartment {
    pub(crate) fn enter() -> Option<Self> {
        let kind = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
        // SAFETY: the reserved argument has to be null.
        let entered = unsafe { CoInitializeEx(ptr::null_mut(), kind) };
        // Entering twice is a success too, and has to be undone as well.
        (entered >= 0).then_some(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: undoes one successful entry on the same thread, as the type is not `Send`.
        unsafe { CoUninitialize() };
    }
}

/// Whether a call succeeded.
pub(crate) fn done(result: Hresult) -> Option<()> {
    (result >= 0).then_some(())
}

/// The path that a call gave to be freed, if it gave one.
///
/// # Safety
/// `text` is null, or ends with a zero, was allocated by the system for the caller, and is not used
/// any more.
pub(crate) unsafe fn take_path(text: *mut u16) -> Option<PathBuf> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the caller says that it ends with a zero.
    let length = unsafe { wcslen(text) };
    // SAFETY: so many characters are before the zero, and nobody changes them.
    let units = unsafe { std::slice::from_raw_parts(text, length) };
    let path = PathBuf::from(OsString::from_wide(units));
    // SAFETY: the caller hands it over, and it is freed once.
    unsafe { CoTaskMemFree(text.cast()) };
    Some(path)
}
