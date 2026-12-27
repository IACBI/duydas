//! The system's dialog for choosing files (`IFileOpenDialog`). Names, numbers and tables are those
//! of shobjidl_core.h, objbase.h and combaseapi.h.

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;

use super::ffi::Handle;
use super::wide;
use crate::com::{self, Apartment, Com, Guid, Hresult, Interface, This, Unknown, done, guid};

const CLSID_FILE_OPEN_DIALOG: Guid = guid(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_FILE_OPEN_DIALOG: Guid = guid(0xd57c7288_d4ad_4768_be02_9d969532d960);

const CLSCTX_INPROC_SERVER: u32 = 0x1;

const FOS_NOCHANGEDIR: u32 = 0x8;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const FOS_ALLOWMULTISELECT: u32 = 0x200;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const FOS_FILEMUSTEXIST: u32 = 0x1000;

/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`.
const ERROR_CANCELLED: Hresult = 0x8007_04c7_u32 as i32;

const SIGDN_FILESYSPATH: i32 = 0x8005_8000_u32 as i32;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(
        class: *const Guid,
        outer: This,
        context: u32,
        interface: *const Guid,
        object: *mut This,
    ) -> Hresult;
}

/// A method of a table that is not called from here.
type Unused = *const c_void;

#[repr(C)]
struct FileOpenDialog {
    unknown: Unknown,
    show: unsafe extern "system" fn(This, Handle) -> Hresult,
    set_file_types: Unused,
    set_file_type_index: Unused,
    get_file_type_index: Unused,
    advise: Unused,
    unadvise: Unused,
    set_options: unsafe extern "system" fn(This, u32) -> Hresult,
    get_options: unsafe extern "system" fn(This, *mut u32) -> Hresult,
    set_default_folder: Unused,
    set_folder: Unused,
    get_folder: Unused,
    get_current_selection: Unused,
    set_file_name: unsafe extern "system" fn(This, *const u16) -> Hresult,
    get_file_name: Unused,
    set_title: unsafe extern "system" fn(This, *const u16) -> Hresult,
    set_ok_button_label: Unused,
    set_file_name_label: Unused,
    get_result: Unused,
    add_place: Unused,
    set_default_extension: Unused,
    close: Unused,
    set_client_guid: Unused,
    clear_client_data: Unused,
    set_filter: Unused,
    get_results: unsafe extern "system" fn(This, *mut This) -> Hresult,
    get_selected_items: Unused,
}

// SAFETY: it begins with the methods of `IUnknown` and has the order of `IFileOpenDialogVtbl`.
unsafe impl Interface for FileOpenDialog {}

#[repr(C)]
struct ShellItemArray {
    unknown: Unknown,
    bind_to_handler: Unused,
    get_property_store: Unused,
    get_property_description_list: Unused,
    get_attributes: Unused,
    get_count: unsafe extern "system" fn(This, *mut u32) -> Hresult,
    get_item_at: unsafe extern "system" fn(This, u32, *mut This) -> Hresult,
    enum_items: Unused,
}

// SAFETY: it begins with the methods of `IUnknown` and has the order of `IShellItemArrayVtbl`.
unsafe impl Interface for ShellItemArray {}

#[repr(C)]
struct ShellItem {
    unknown: Unknown,
    bind_to_handler: Unused,
    get_parent: Unused,
    get_display_name: unsafe extern "system" fn(This, i32, *mut *mut u16) -> Hresult,
    get_attributes: Unused,
    compare: Unused,
}

// SAFETY: it begins with the methods of `IUnknown` and has the order of `IShellItemVtbl`.
unsafe impl Interface for ShellItem {}

/// Has the user choose files, and returns once they did or did not. Meanwhile this thread's
/// messages are delivered, so the window goes on, but it takes no input. `None` if there is no such
/// dialog.
pub(super) fn choose(hwnd: Handle, title: &str) -> Option<Vec<PathBuf>> {
    // Dropped last.
    let _apartment = Apartment::enter()?;
    let (class, interface) = (CLSID_FILE_OPEN_DIALOG, IID_FILE_OPEN_DIALOG);
    let (outer, mut dialog) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: both identifiers outlive the call, which writes one pointer to a local.
    done(unsafe {
        CoCreateInstance(
            &raw const class,
            outer,
            CLSCTX_INPROC_SERVER,
            &raw const interface,
            &raw mut dialog,
        )
    })?;
    // SAFETY: the interface that was asked for, whose count is handed over.
    let dialog = unsafe { Com::<FileOpenDialog>::from_raw(dialog) }?;
    let (this, methods) = (dialog.this(), dialog.methods());
    let mut options = 0;
    // SAFETY: the dialog is alive, and it writes a number to a local.
    done(unsafe { (methods.get_options)(this, &raw mut options) })?;
    let options = options
        | FOS_NOCHANGEDIR
        | FOS_FORCEFILESYSTEM
        | FOS_ALLOWMULTISELECT
        | FOS_PATHMUSTEXIST
        | FOS_FILEMUSTEXIST;
    // SAFETY: the dialog is alive.
    done(unsafe { (methods.set_options)(this, options) })?;
    let title = wide(title);
    // SAFETY: the dialog is alive, and the text ends with a zero and outlives the call.
    done(unsafe { (methods.set_title)(this, title.as_ptr()) })?;
    #[cfg(test)]
    if let Some(name) = TYPED.take() {
        let name = wide(&name);
        // SAFETY: as above.
        done(unsafe { (methods.set_file_name)(this, name.as_ptr()) })?;
    }
    // SAFETY: the dialog is alive, and the window is one of this thread's. Its messages come while
    // this runs, and nothing of the window's state is borrowed.
    let shown = unsafe { (methods.show)(this, hwnd) };
    if shown == ERROR_CANCELLED {
        return Some(Vec::new());
    }
    done(shown)?;
    let mut chosen = ptr::null_mut();
    // SAFETY: the dialog is alive, and it writes one pointer to a local.
    done(unsafe { (methods.get_results)(this, &raw mut chosen) })?;
    // SAFETY: an array of shell items, whose count is handed over.
    let chosen = unsafe { Com::<ShellItemArray>::from_raw(chosen) }?;
    let mut count = 0;
    // SAFETY: the array is alive, and it writes a number to a local.
    done(unsafe { (chosen.methods().get_count)(chosen.this(), &raw mut count) })?;
    Some((0..count).filter_map(|at| path(&chosen, at)).collect())
}

fn path(chosen: &Com<ShellItemArray>, at: u32) -> Option<PathBuf> {
    let mut item = ptr::null_mut();
    // SAFETY: the array is alive, and it writes one pointer to a local.
    done(unsafe { (chosen.methods().get_item_at)(chosen.this(), at, &raw mut item) })?;
    // SAFETY: a shell item, whose count is handed over.
    let item = unsafe { Com::<ShellItem>::from_raw(item) }?;
    let mut name = ptr::null_mut();
    let get = item.methods().get_display_name;
    // SAFETY: the item is alive, and it writes one pointer to a local.
    done(unsafe { get(item.this(), SIGDN_FILESYSPATH, &raw mut name) })?;
    // SAFETY: a text that ends with a zero, and whoever asks for it has to free it.
    unsafe { com::take_path(name) }
}

#[cfg(test)]
thread_local! {
    /// What the next dialog of the thread has in its field.
    pub(super) static TYPED: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}
