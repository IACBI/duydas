//! The system's dialog for choosing files (`NSOpenPanel`), as a sheet on the window.

use std::ffi::{CStr, OsStr, c_char, c_ulong, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use super::appkit::{NSArray, NSString, NSWindow};
use super::{Inner, with};
use crate::objc::{
    FromObjc, Id, Object, Pool, RawId, Selector, ToObjc, class, class_methods, classes, methods,
    plain, sel, send,
};
use crate::window::Event;

/// `NSModalResponseOK`.
const OK: isize = 1;

classes! {
    NSOpenPanel = c"NSOpenPanel";
    NSUrl = c"NSURL";
}

class_methods!(NSOpenPanel {
    new = c"openPanel"() -> NSOpenPanel;
});

methods!(NSOpenPanel {
    set_multiple = c"setAllowsMultipleSelection:"(multiple: bool) -> ();
    set_message = c"setMessage:"(message: &NSString) -> ();
    begin = c"beginSheetModalForWindow:completionHandler:"(
        window: &NSWindow,
        done: &'static Block
    ) -> ();
    cancel = c"cancel:"(sender: Option<&NSOpenPanel>) -> ();
    urls = c"URLs"() -> NSArray;
});

methods!(NSArray {
    count = c"count"() -> usize;
    url = c"objectAtIndex:"(index: usize) -> NSUrl;
});

methods!(NSUrl {
    is_file = c"isFileURL"() -> bool;
    path = c"fileSystemRepresentation"() -> Text;
});

/// Text that lives as long as the pool.
type Text = *const c_char;
plain!(Text);

/// A block that captures nothing, as clang lays it out (the "Block Implementation Specification").
#[repr(C)]
pub(super) struct Block {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: extern "C" fn(*const Block, isize),
    descriptor: *const Descriptor,
}

#[repr(C)]
struct Descriptor {
    reserved: c_ulong,
    size: c_ulong,
}

// SAFETY: nobody writes to it, and what it points at is there for good.
unsafe impl Sync for Block {}

impl ToObjc for &'static Block {
    type Raw = RawId;
    fn to_raw(&self) -> RawId {
        std::ptr::from_ref::<Block>(self).cast_mut().cast()
    }
}

unsafe extern "C" {
    /// The class of blocks that are never copied or freed, in the system's library.
    static _NSConcreteGlobalBlock: [*const c_void; 32];
}

/// `BLOCK_IS_GLOBAL`.
const IS_GLOBAL: i32 = 1 << 28;

static DESCRIPTOR: Descriptor = Descriptor {
    reserved: 0,
    size: size_of::<Block>() as c_ulong,
};

static DONE: Block = Block {
    isa: (&raw const _NSConcreteGlobalBlock).cast(),
    flags: IS_GLOBAL,
    reserved: 0,
    invoke: done,
    descriptor: &raw const DESCRIPTOR,
};

/// The user is done with the dialog.
extern "C" fn done(_block: *const Block, response: isize) {
    with(|inner| {
        let _pool = Pool::new();
        // Without one, the window is going, and the dialog with it.
        let Some(panel) = inner.panel.take() else {
            return;
        };
        let chosen = if response == OK {
            paths(&panel.urls())
        } else {
            Vec::new()
        };
        inner.push(Event::FilesChosen(Some(chosen)));
        inner.handled();
    });
}

fn paths(urls: &NSArray) -> Vec<PathBuf> {
    (0..urls.count())
        .map(|index| urls.url(index))
        .filter(NSUrl::is_file)
        .map(|url| {
            // SAFETY: a file's address has such a path, which ends with a zero and which the
            // pool of whoever called this frees.
            let path = unsafe { CStr::from_ptr(url.path()) };
            PathBuf::from(OsStr::from_bytes(path.to_bytes()))
        })
        .collect()
}

impl Inner {
    /// Has the user choose files. The sheet returns at once, and the window's loop runs it.
    pub(super) fn choose_files(&self, title: &str) {
        if self.panel.borrow().is_some() || self.exiting.get() {
            return;
        }
        let panel = NSOpenPanel::new();
        panel.set_multiple(true);
        // Sheets show no title.
        panel.set_message(&NSString::new(title));
        *self.panel.borrow_mut() = Some(panel.clone());
        panel.begin(&self.window, &DONE);
    }

    /// Closes the dialog without a word to the handler.
    pub(super) fn close_panel(&self) {
        let panel = self.panel.take();
        if let Some(panel) = panel {
            panel.cancel(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    class_methods!(NSUrl {
        of_path = c"fileURLWithPath:"(path: &NSString) -> NSUrl;
        of_text = c"URLWithString:"(text: &NSString) -> Option<NSUrl>;
    });

    class_methods!(NSArray {
        of_url = c"arrayWithObject:"(url: &NSUrl) -> NSArray;
    });

    methods!(NSArray {
        and = c"arrayByAddingObject:"(url: &NSUrl) -> NSArray;
    });

    #[test]
    fn addresses_become_paths() {
        let _pool = Pool::new();
        let file = NSUrl::of_path(&NSString::new("/ev/bir şey.txt"));
        let page = NSUrl::of_text(&NSString::new("https://x/y")).expect("an address");
        let urls = NSArray::of_url(&page).and(&file);
        // Names are taken apart on macOS: a letter, then its cedilla.
        let expected = PathBuf::from("/ev/bir s\u{327}ey.txt");
        assert_eq!(paths(&urls), [expected]);
    }
}
