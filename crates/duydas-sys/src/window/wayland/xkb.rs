//! libxkbcommon, loaded at run time: the compositor's keymap, the keyboard state it reports, and
//! Compose sequences. Declarations are written by hand from `xkbcommon.h` and
//! `xkbcommon-compose.h` (libxkbcommon 1.7), for the functions used.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::NonNull;
use std::sync::OnceLock;

use super::sys;

type Ptr = *mut c_void;

/// Keycodes on Wayland are evdev codes; XKB's are those plus 8.
pub(super) const EVDEV_OFFSET: u32 = 8;
const KEYMAP_FORMAT_TEXT_V1: c_int = 1;
const STATE_MODS_EFFECTIVE: c_int = 1 << 3;

/// How a key fed to Compose left the sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Compose {
    /// Not part of a sequence: the key types as usual.
    Nothing,
    /// A sequence goes on: the key types nothing yet.
    Composing,
    /// The sequence produced text.
    Composed,
    /// The key broke the sequence: it types nothing.
    Cancelled,
}

macro_rules! xkb_table {
    ($($(#[$meta:meta])* $name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The libxkbcommon functions used, resolved once.
        #[allow(non_snake_case, reason = "names follow libxkbcommon's")]
        pub(super) struct Xkb {
            $($(#[$meta])* $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Xkb {
            fn load(library: Ptr) -> Option<Self> {
                Some(Self {
                    $($(#[$meta])* $name: {
                        let symbol = symbol(library, concat!(stringify!($name), "\0"))?;
                        // SAFETY: the symbol is libxkbcommon's function of this name, whose C
                        // signature the table states.
                        unsafe {
                            std::mem::transmute::<
                                NonNull<c_void>,
                                unsafe extern "C" fn($($arg),*) $(-> $ret)?,
                            >(symbol)
                        }
                    },)*
                })
            }
        }
    };
}

xkb_table! {
    xkb_context_new: fn(c_int) -> Ptr;
    xkb_context_unref: fn(Ptr);
    xkb_keymap_new_from_buffer: fn(Ptr, *const c_char, usize, c_int, c_int) -> Ptr;
    xkb_keymap_unref: fn(Ptr);
    xkb_keymap_num_layouts_for_key: fn(Ptr, u32) -> u32;
    xkb_keymap_key_get_syms_by_level: fn(Ptr, u32, u32, u32, *mut *const u32) -> c_int;
    xkb_keymap_key_repeats: fn(Ptr, u32) -> c_int;
    xkb_state_new: fn(Ptr) -> Ptr;
    xkb_state_unref: fn(Ptr);
    xkb_state_update_mask: fn(Ptr, u32, u32, u32, u32, u32, u32) -> c_int;
    xkb_state_key_get_one_sym: fn(Ptr, u32) -> u32;
    xkb_state_key_get_utf8: fn(Ptr, u32, *mut c_char, usize) -> c_int;
    xkb_state_key_get_layout: fn(Ptr, u32) -> u32;
    xkb_state_mod_name_is_active: fn(Ptr, *const c_char, c_int) -> c_int;
    xkb_compose_table_new_from_locale: fn(Ptr, *const c_char, c_int) -> Ptr;
    xkb_compose_table_unref: fn(Ptr);
    xkb_compose_state_new: fn(Ptr, c_int) -> Ptr;
    xkb_compose_state_unref: fn(Ptr);
    xkb_compose_state_feed: fn(Ptr, u32) -> c_int;
    xkb_compose_state_get_status: fn(Ptr) -> c_int;
    xkb_compose_state_get_utf8: fn(Ptr, *mut c_char, usize) -> c_int;
    xkb_compose_state_reset: fn(Ptr);
    #[cfg(test)]
    xkb_keymap_new_from_names: fn(Ptr, *const RuleNames, c_int) -> Ptr;
    #[cfg(test)]
    xkb_keymap_get_as_string: fn(Ptr, c_int) -> *mut c_char;
}

/// `struct xkb_rule_names`, for compiling the tests' keymaps.
#[cfg(test)]
#[repr(C)]
pub(super) struct RuleNames {
    rules: *const c_char,
    model: *const c_char,
    layout: *const c_char,
    variant: *const c_char,
    options: *const c_char,
}

#[cfg(test)]
unsafe extern "C" {
    fn free(ptr: *mut c_void);
}

#[cfg(test)]
impl Context {
    /// The text of a keymap with these layouts (`us,ru`), as a compositor would send it.
    pub(super) fn keymap_text(&self, layouts: &CStr) -> String {
        let names = RuleNames {
            rules: std::ptr::null(),
            model: std::ptr::null(),
            layout: layouts.as_ptr(),
            variant: std::ptr::null(),
            options: std::ptr::null(),
        };
        // SAFETY: the context is live and the names point to C strings or null.
        let keymap =
            unsafe { (self.x.xkb_keymap_new_from_names)(self.ptr.as_ptr(), &raw const names, 0) };
        let keymap = Keymap {
            x: self.x,
            ptr: NonNull::new(keymap).expect("a keymap for the layouts"),
        };
        // SAFETY: the keymap is live; the string is malloc'd for the caller.
        let text = unsafe {
            (self.x.xkb_keymap_get_as_string)(keymap.ptr.as_ptr(), KEYMAP_FORMAT_TEXT_V1)
        };
        assert!(!text.is_null());
        // SAFETY: libxkbcommon returned a NUL-terminated string.
        let owned = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: the string came from malloc and is freed once.
        unsafe { free(text.cast()) };
        owned
    }
}

fn symbol(library: Ptr, name: &str) -> Option<NonNull<c_void>> {
    let name = CStr::from_bytes_with_nul(name.as_bytes()).ok()?;
    // SAFETY: library is a live dlopen handle and name a C string.
    NonNull::new(unsafe { sys::dlsym(library, name.as_ptr()) })
}

/// libxkbcommon, or `None` if it is not installed or lacks a function.
pub(super) fn xkb() -> Option<&'static Xkb> {
    static XKB: OnceLock<Option<Xkb>> = OnceLock::new();
    XKB.get_or_init(|| {
        // SAFETY: a library name as a C string; the handle is kept for the process's life.
        let library = unsafe {
            sys::dlopen(
                c"libxkbcommon.so.0".as_ptr(),
                sys::RTLD_NOW | sys::RTLD_LOCAL,
            )
        };
        if library.is_null() {
            return None;
        }
        Xkb::load(library)
    })
    .as_ref()
}

/// Calls a libxkbcommon function that writes UTF-8 into a buffer and returns the length it
/// needs, without the NUL.
fn utf8(write: impl Fn(*mut c_char, usize) -> c_int) -> String {
    let mut buffer = vec![0_u8; 64];
    loop {
        let needed = write(buffer.as_mut_ptr().cast(), buffer.len());
        let Ok(needed) = usize::try_from(needed) else {
            return String::new();
        };
        if needed < buffer.len() {
            buffer.truncate(needed);
            return String::from_utf8(buffer).unwrap_or_default();
        }
        buffer.resize(needed + 1, 0);
    }
}

/// A libxkbcommon context.
#[derive(Debug)]
pub(super) struct Context {
    x: &'static Xkb,
    ptr: NonNull<c_void>,
}

impl std::fmt::Debug for Xkb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Xkb")
    }
}

impl Context {
    pub(super) fn new(x: &'static Xkb) -> Option<Self> {
        // SAFETY: no flags; the result is null or a new context.
        let ptr = NonNull::new(unsafe { (x.xkb_context_new)(0) })?;
        Some(Self { x, ptr })
    }

    /// Compiles a keymap from its text, as `wl_keyboard.keymap` sends it.
    pub(super) fn keymap(&self, text: &[u8]) -> Option<Keymap> {
        let end = text.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        let text = &text[..end];
        // SAFETY: the context is live and the buffer holds text.len() bytes.
        let ptr = unsafe {
            (self.x.xkb_keymap_new_from_buffer)(
                self.ptr.as_ptr(),
                text.as_ptr().cast(),
                text.len(),
                KEYMAP_FORMAT_TEXT_V1,
                0,
            )
        };
        Some(Keymap {
            x: self.x,
            ptr: NonNull::new(ptr)?,
        })
    }

    /// The Compose table for a locale, if it has one.
    pub(super) fn compose(&self, locale: &str) -> Option<ComposeState> {
        let locale = CString::new(locale).ok()?;
        // SAFETY: the context is live and the locale a C string.
        let table = unsafe {
            (self.x.xkb_compose_table_new_from_locale)(self.ptr.as_ptr(), locale.as_ptr(), 0)
        };
        let table = NonNull::new(table)?;
        // SAFETY: the table is live; the state takes its own reference.
        let state = unsafe { (self.x.xkb_compose_state_new)(table.as_ptr(), 0) };
        // SAFETY: the table was created above and the state, if any, holds its own reference.
        unsafe { (self.x.xkb_compose_table_unref)(table.as_ptr()) };
        Some(ComposeState {
            x: self.x,
            ptr: NonNull::new(state)?,
        })
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context's reference, released once.
        unsafe { (self.x.xkb_context_unref)(self.ptr.as_ptr()) };
    }
}

/// A compiled keymap.
#[derive(Debug)]
pub(super) struct Keymap {
    x: &'static Xkb,
    ptr: NonNull<c_void>,
}

impl Keymap {
    /// How many layouts the key has.
    pub(super) fn layouts(&self, key: u32) -> u32 {
        // SAFETY: the keymap is live; any keycode is accepted.
        unsafe { (self.x.xkb_keymap_num_layouts_for_key)(self.ptr.as_ptr(), key) }
    }

    /// The first keysym of a key at a layout and level.
    pub(super) fn keysym(&self, key: u32, layout: u32, level: u32) -> Option<u32> {
        let mut syms: *const u32 = std::ptr::null();
        // SAFETY: the keymap is live and the out-pointer points to a live local.
        let count = unsafe {
            (self.x.xkb_keymap_key_get_syms_by_level)(
                self.ptr.as_ptr(),
                key,
                layout,
                level,
                &raw mut syms,
            )
        };
        let syms = NonNull::new(syms.cast_mut())?;
        // SAFETY: libxkbcommon returned at least one keysym, owned by the keymap.
        (count > 0).then(|| unsafe { syms.read() })
    }

    /// Whether the keymap says the key repeats.
    pub(super) fn repeats(&self, key: u32) -> bool {
        // SAFETY: the keymap is live; any keycode is accepted.
        unsafe { (self.x.xkb_keymap_key_repeats)(self.ptr.as_ptr(), key) == 1 }
    }

    /// A keyboard state for this keymap.
    pub(super) fn state(&self) -> Option<State> {
        // SAFETY: the keymap is live; the state takes its own reference to it.
        let ptr = unsafe { (self.x.xkb_state_new)(self.ptr.as_ptr()) };
        Some(State {
            x: self.x,
            ptr: NonNull::new(ptr)?,
        })
    }
}

impl Drop for Keymap {
    fn drop(&mut self) {
        // SAFETY: the keymap's reference, released once.
        unsafe { (self.x.xkb_keymap_unref)(self.ptr.as_ptr()) };
    }
}

/// The keyboard's state: modifiers and the active layout.
#[derive(Debug)]
pub(super) struct State {
    x: &'static Xkb,
    ptr: NonNull<c_void>,
}

impl State {
    /// Takes the state the compositor reports in `wl_keyboard.modifiers`.
    pub(super) fn update(&self, depressed: u32, latched: u32, locked: u32, group: u32) {
        // SAFETY: the state is live; masks are plain values.
        unsafe {
            (self.x.xkb_state_update_mask)(
                self.ptr.as_ptr(),
                depressed,
                latched,
                locked,
                0,
                0,
                group,
            )
        };
    }

    /// The keysym a key produces now (one, or 0 for none or several).
    pub(super) fn keysym(&self, key: u32) -> u32 {
        // SAFETY: the state is live; any keycode is accepted.
        unsafe { (self.x.xkb_state_key_get_one_sym)(self.ptr.as_ptr(), key) }
    }

    /// The text a key types now.
    pub(super) fn text(&self, key: u32) -> String {
        // SAFETY: the state is live and the buffer's length is passed with it.
        utf8(|buffer, size| unsafe {
            (self.x.xkb_state_key_get_utf8)(self.ptr.as_ptr(), key, buffer, size)
        })
    }

    /// The layout a key is in now.
    pub(super) fn layout(&self, key: u32) -> u32 {
        // SAFETY: the state is live; any keycode is accepted.
        unsafe { (self.x.xkb_state_key_get_layout)(self.ptr.as_ptr(), key) }
    }

    /// Whether a modifier (by its name in the keymap, such as `Mod1`) is in effect.
    pub(super) fn active(&self, name: &CStr) -> bool {
        // SAFETY: the state is live and the name a C string.
        unsafe {
            (self.x.xkb_state_mod_name_is_active)(
                self.ptr.as_ptr(),
                name.as_ptr(),
                STATE_MODS_EFFECTIVE,
            ) == 1
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: the state's reference, released once.
        unsafe { (self.x.xkb_state_unref)(self.ptr.as_ptr()) };
    }
}

/// Where a Compose sequence stands.
#[derive(Debug)]
pub(super) struct ComposeState {
    x: &'static Xkb,
    ptr: NonNull<c_void>,
}

impl ComposeState {
    /// Feeds a pressed key's keysym. Keys Compose ignores (modifiers) leave it as it was.
    pub(super) fn feed(&self, keysym: u32) -> Compose {
        // SAFETY: the state is live; any keysym is accepted.
        let accepted = unsafe { (self.x.xkb_compose_state_feed)(self.ptr.as_ptr(), keysym) } == 1;
        if !accepted {
            return Compose::Nothing;
        }
        // SAFETY: the state is live.
        match unsafe { (self.x.xkb_compose_state_get_status)(self.ptr.as_ptr()) } {
            1 => Compose::Composing,
            2 => Compose::Composed,
            3 => Compose::Cancelled,
            _ => Compose::Nothing,
        }
    }

    /// The text a finished sequence produced.
    pub(super) fn text(&self) -> String {
        // SAFETY: the state is live and the buffer's length is passed with it.
        utf8(|buffer, size| unsafe {
            (self.x.xkb_compose_state_get_utf8)(self.ptr.as_ptr(), buffer, size)
        })
    }

    /// Ends any sequence.
    pub(super) fn reset(&self) {
        // SAFETY: the state is live.
        unsafe { (self.x.xkb_compose_state_reset)(self.ptr.as_ptr()) };
    }
}

impl Drop for ComposeState {
    fn drop(&mut self) {
        // SAFETY: the state's reference, released once.
        unsafe { (self.x.xkb_compose_state_unref)(self.ptr.as_ptr()) };
    }
}
