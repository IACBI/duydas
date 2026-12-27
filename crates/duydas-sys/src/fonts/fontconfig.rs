//! fontconfig, loaded at run time, which knows a Linux system's fonts and which of them the user
//! prefers. Declarations are written by hand from `fontconfig.h` (fontconfig 2.15), for the
//! functions used.

use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_uint, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::OnceLock;

use super::{Face, Query};

type Ptr = *mut c_void;

const RTLD_NOW: c_int = 2;
const RTLD_LOCAL: c_int = 0;

const MATCH_PATTERN: c_int = 0;
const RESULT_MATCH: c_int = 0;
const WEIGHT_REGULAR: c_int = 80;
const WEIGHT_DEMIBOLD: c_int = 180;

/// Faces `find` gives: enough to get past some that cannot be used.
const MAX_FACES: usize = 8;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> Ptr;
    fn dlsym(handle: Ptr, symbol: *const c_char) -> Ptr;
}

macro_rules! fontconfig_table {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The fontconfig functions used, resolved once.
        #[allow(non_snake_case, reason = "names follow fontconfig's")]
        struct Fontconfig {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Fontconfig {
            fn load(library: Ptr) -> Option<Self> {
                Some(Self {
                    $($name: {
                        let symbol = symbol(library, concat!(stringify!($name), "\0"))?;
                        // SAFETY: the symbol is fontconfig's function of this name, whose C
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

fontconfig_table! {
    FcPatternCreate: fn() -> Ptr;
    FcPatternDestroy: fn(Ptr);
    FcPatternAddString: fn(Ptr, *const c_char, *const c_char) -> c_int;
    FcPatternAddInteger: fn(Ptr, *const c_char, c_int) -> c_int;
    FcPatternAddCharSet: fn(Ptr, *const c_char, Ptr) -> c_int;
    FcPatternGetString: fn(Ptr, *const c_char, c_int, *mut *const c_char) -> c_int;
    FcPatternGetInteger: fn(Ptr, *const c_char, c_int, *mut c_int) -> c_int;
    FcPatternGetBool: fn(Ptr, *const c_char, c_int, *mut c_int) -> c_int;
    FcPatternGetCharSet: fn(Ptr, *const c_char, c_int, *mut Ptr) -> c_int;
    FcCharSetCreate: fn() -> Ptr;
    FcCharSetDestroy: fn(Ptr);
    FcCharSetAddChar: fn(Ptr, u32) -> c_int;
    FcCharSetHasChar: fn(Ptr, u32) -> c_int;
    FcConfigSubstitute: fn(Ptr, Ptr, c_int) -> c_int;
    FcDefaultSubstitute: fn(Ptr);
    FcFontSort: fn(Ptr, Ptr, c_int, *mut Ptr, *mut c_int) -> *mut FontSet;
    FcFontSetDestroy: fn(*mut FontSet);
}

/// `FcFontSet`.
#[repr(C)]
struct FontSet {
    count: c_int,
    capacity: c_int,
    fonts: *const Ptr,
}

fn symbol(library: Ptr, name: &'static str) -> Option<NonNull<c_void>> {
    let name = CStr::from_bytes_with_nul(name.as_bytes()).ok()?;
    // SAFETY: library is a live dlopen handle and name a C string.
    NonNull::new(unsafe { dlsym(library, name.as_ptr()) })
}

/// fontconfig, or `None` if it is not installed or lacks a function.
fn fontconfig() -> Option<&'static Fontconfig> {
    static FONTCONFIG: OnceLock<Option<Fontconfig>> = OnceLock::new();
    FONTCONFIG
        .get_or_init(|| {
            // SAFETY: a library name as a C string; the handle is kept for the process's life.
            let library = unsafe { dlopen(c"libfontconfig.so.1".as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if library.is_null() {
                return None;
            }
            Fontconfig::load(library)
        })
        .as_ref()
}

/// The faces that fit a query, best first, as the user's fontconfig settings rank them; none if
/// fontconfig is not installed or knows no such font.
///
/// For a variable font, the face is the whole font: the caller picks its weight.
pub fn find(query: &Query<'_>) -> Vec<Face> {
    fontconfig()
        .and_then(|fc| search(fc, query))
        .unwrap_or_default()
}

fn search(fc: &'static Fontconfig, query: &Query<'_>) -> Option<Vec<Face>> {
    let pattern = Pattern::new(fc)?;
    for family in query.families {
        pattern.add_string(c"family", family)?;
    }
    if let Some(language) = query.language {
        pattern.add_string(c"lang", language)?;
    }
    let weight = if query.semibold {
        WEIGHT_DEMIBOLD
    } else {
        WEIGHT_REGULAR
    };
    // SAFETY: the pattern is live and the name a C string.
    unsafe { (fc.FcPatternAddInteger)(pattern.raw.as_ptr(), c"weight".as_ptr(), weight) };
    pattern.add_characters(query.covers)?;
    // SAFETY: the default configuration and a live pattern.
    unsafe { (fc.FcConfigSubstitute)(std::ptr::null_mut(), pattern.raw.as_ptr(), MATCH_PATTERN) };
    // SAFETY: a live pattern.
    unsafe { (fc.FcDefaultSubstitute)(pattern.raw.as_ptr()) };
    let sorted = Sorted::new(fc, &pattern)?;

    let mut seen = HashSet::new();
    Some(
        sorted
            .fonts()
            .iter()
            .filter_map(|&font| face(fc, font, query))
            .filter(|face| seen.insert(face.clone()))
            .take(MAX_FACES)
            .collect(),
    )
}

/// A font's face, if it is one to draw text with, and has the colors and characters that are asked
/// for. `font` is a live pattern.
fn face(fc: &Fontconfig, font: Ptr, query: &Query<'_>) -> Option<Face> {
    let is_colored = flag(fc, font, c"color") == Some(true);
    if flag(fc, font, c"scalable") != Some(true) || is_colored != query.colored {
        return None;
    }
    let mut characters = std::ptr::null_mut();
    // SAFETY: a live pattern, a C string, and an out-pointer to a local.
    let result =
        unsafe { (fc.FcPatternGetCharSet)(font, c"charset".as_ptr(), 0, &raw mut characters) };
    if result != RESULT_MATCH || characters.is_null() {
        return None;
    }
    let has = |c: char| {
        // SAFETY: the pattern owns the set and is live.
        unsafe { (fc.FcCharSetHasChar)(characters, u32::from(c)) != 0 }
    };
    if !query.covers.chars().all(has) {
        return None;
    }
    let file = string(fc, font, c"file")?;
    let family = string(fc, font, c"family")?;
    let mut index = 0;
    // SAFETY: a live pattern, a C string, and an out-pointer to a local.
    unsafe { (fc.FcPatternGetInteger)(font, c"index".as_ptr(), 0, &raw mut index) };
    Some(Face {
        path: PathBuf::from(OsStr::from_bytes(&file)),
        // The high half is the instance of a variable font.
        index: index as c_uint & 0xFFFF,
        family: String::from_utf8_lossy(&family).into_owned(),
    })
}

/// A text property of a live pattern; the first, if it has several.
fn string(fc: &Fontconfig, pattern: Ptr, name: &CStr) -> Option<Vec<u8>> {
    let mut value = std::ptr::null();
    // SAFETY: a live pattern, a C string, and an out-pointer to a local.
    let result = unsafe { (fc.FcPatternGetString)(pattern, name.as_ptr(), 0, &raw mut value) };
    if result != RESULT_MATCH || value.is_null() {
        return None;
    }
    // SAFETY: the pattern owns the string, which is NUL-terminated, and is live.
    let value = unsafe { CStr::from_ptr(value) };
    Some(value.to_bytes().to_vec())
}

/// A yes-or-no property of a live pattern.
fn flag(fc: &Fontconfig, pattern: Ptr, name: &CStr) -> Option<bool> {
    let mut value = 0;
    // SAFETY: a live pattern, a C string, and an out-pointer to a local.
    let result = unsafe { (fc.FcPatternGetBool)(pattern, name.as_ptr(), 0, &raw mut value) };
    (result == RESULT_MATCH).then_some(value != 0)
}

/// What to look for.
struct Pattern {
    fc: &'static Fontconfig,
    raw: NonNull<c_void>,
}

impl Pattern {
    fn new(fc: &'static Fontconfig) -> Option<Self> {
        // SAFETY: no arguments; null if out of memory.
        let raw = NonNull::new(unsafe { (fc.FcPatternCreate)() })?;
        Some(Self { fc, raw })
    }

    fn add_string(&self, name: &CStr, value: &str) -> Option<()> {
        let value = CString::new(value).ok()?;
        // SAFETY: the pattern is live, and copies the string.
        let added = unsafe {
            (self.fc.FcPatternAddString)(self.raw.as_ptr(), name.as_ptr(), value.as_ptr())
        };
        (added != 0).then_some(())
    }

    fn add_characters(&self, text: &str) -> Option<()> {
        // SAFETY: no arguments; null if out of memory.
        let set = NonNull::new(unsafe { (self.fc.FcCharSetCreate)() })?.as_ptr();
        for c in text.chars() {
            // SAFETY: the set is live.
            unsafe { (self.fc.FcCharSetAddChar)(set, u32::from(c)) };
        }
        // SAFETY: the pattern and the set are live, and the pattern takes a reference of its own.
        let added =
            unsafe { (self.fc.FcPatternAddCharSet)(self.raw.as_ptr(), c"charset".as_ptr(), set) };
        // SAFETY: the set is live, and this drops the reference made here.
        unsafe { (self.fc.FcCharSetDestroy)(set) };
        (added != 0).then_some(())
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        // SAFETY: the pattern is live, and nothing uses it after.
        unsafe { (self.fc.FcPatternDestroy)(self.raw.as_ptr()) };
    }
}

/// Every font, the ones closest to a pattern first.
struct Sorted {
    fc: &'static Fontconfig,
    raw: NonNull<FontSet>,
}

impl Sorted {
    fn new(fc: &'static Fontconfig, pattern: &Pattern) -> Option<Self> {
        let mut result = 0;
        // SAFETY: the default configuration, a live pattern after substitution, fonts that add
        // no characters kept, no set of all characters asked for, and an out-pointer to a local.
        let raw = unsafe {
            (fc.FcFontSort)(
                std::ptr::null_mut(),
                pattern.raw.as_ptr(),
                0,
                std::ptr::null_mut(),
                &raw mut result,
            )
        };
        Some(Self {
            fc,
            raw: NonNull::new(raw)?,
        })
    }

    /// The fonts' patterns, which live as long as the set.
    fn fonts(&self) -> &[Ptr] {
        // SAFETY: the set is live.
        let set = unsafe { self.raw.as_ref() };
        let count = usize::try_from(set.count).unwrap_or(0);
        if count == 0 || set.fonts.is_null() {
            return &[];
        }
        // SAFETY: `fonts` has `count` patterns, and lives as long as the set.
        unsafe { std::slice::from_raw_parts(set.fonts, count) }
    }
}

impl Drop for Sorted {
    fn drop(&mut self) {
        // SAFETY: the set is live, and nothing uses it or its fonts after.
        unsafe { (self.fc.FcFontSetDestroy)(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_are_found_by_their_characters() {
        let query = Query {
            families: &["sans-serif"],
            semibold: false,
            language: None,
            covers: "aş",
            colored: false,
        };
        let faces = find(&query);
        if faces.is_empty() && std::env::var_os("DUYDAS_REQUIRE_FONTS").is_none() {
            eprintln!("skipped: no fontconfig, or no fonts");
            return;
        }
        assert!(!faces.is_empty());
        assert!(faces.len() <= MAX_FACES);
        for (i, face) in faces.iter().enumerate() {
            assert!(face.path.is_file(), "{face:?}");
            assert!(!faces[..i].contains(face), "{face:?} twice");
        }
        // A family asked for by name comes first.
        for face in &faces {
            let named = Query {
                families: &[&face.family],
                ..query
            };
            let found = find(&named);
            assert_eq!(found.first().map(|f| &f.family), Some(&face.family));
        }
        // A noncharacter, which no font has.
        let nothing = Query {
            covers: "a\u{10FFFE}",
            ..query
        };
        assert_eq!(find(&nothing), []);
        let unknown = Query {
            families: &["a\0b"],
            ..query
        };
        assert_eq!(find(&unknown), []);
    }
}
