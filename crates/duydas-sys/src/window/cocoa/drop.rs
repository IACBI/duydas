//! Files that the user drops on the window (`NSDraggingDestination`).

use std::path::PathBuf;

use super::appkit::*;
use super::files::{NSUrl, paths};
use super::view::View;
use super::{Inner, with};
use crate::objc::*;
use crate::window::Event;

/// `NSDragOperationCopy`.
const COPY: usize = 1;

methods!(View {
    register = c"registerForDraggedTypes:"(types: &NSArray) -> ();
    unregister = c"unregisterDraggedTypes"() -> ();
});

/// A class as an object.
#[derive(Clone, Copy)]
pub(super) struct Class(RawClass);

impl ToObjc for Class {
    type Raw = RawId;
    fn to_raw(&self) -> RawId {
        self.0
    }
}

class_methods!(NSArray {
    of_type = c"arrayWithObject:"(kind: &NSString) -> NSArray;
    of_class = c"arrayWithObject:"(class: Class) -> NSArray;
});

methods!(NSPasteboard {
    read = c"readObjectsForClasses:options:"(
        classes: &NSArray,
        options: Option<&NSObject>
    ) -> Option<NSArray>;
});

classes! {
    // Whatever has the methods of the protocol `NSDraggingInfo`.
    DraggingInfo = c"NSObject";
}

methods!(DraggingInfo {
    pasteboard = c"draggingPasteboard"() -> NSPasteboard;
    allowed = c"draggingSourceOperationMask"() -> usize;
});

impl Inner {
    pub(super) fn take_files(&self, take: bool) {
        self.takes_files.set(take);
        if take {
            let files = NSArray::of_type(&pasteboard_type_file_url());
            self.view.register(&files);
        } else {
            self.view.unregister();
        }
    }
}

/// Files are held over the view. Nothing else comes here, as nothing else is registered.
pub(super) extern "C" fn held(_: RawId, _: RawSel, info: RawId) -> usize {
    // SAFETY: AppKit passes a live object that has the methods of `NSDraggingInfo`.
    let info: Option<DraggingInfo> = unsafe { FromObjc::from_raw(info) };
    match info {
        Some(info) if takes_files() => info.allowed() & COPY,
        _ => 0,
    }
}

pub(super) extern "C" fn is_taken(_: RawId, _: RawSel, _: RawId) -> RawBool {
    takes_files().into()
}

/// That can end while something is held over the view.
fn takes_files() -> bool {
    with(|inner| inner.takes_files.get()) == Some(true)
}

pub(super) extern "C" fn dropped(_: RawId, _: RawSel, info: RawId) -> RawBool {
    // SAFETY: AppKit passes a live object that has the methods of `NSDraggingInfo`.
    let info: Option<DraggingInfo> = unsafe { FromObjc::from_raw(info) };
    let files = info.map(|info| files_on(&info.pasteboard()));
    let files = files.unwrap_or_default();
    if files.is_empty() || !takes_files() {
        return 0;
    }
    with(|inner| inner.push(Event::FilesDropped(files)));
    1
}

fn files_on(pasteboard: &NSPasteboard) -> Vec<PathBuf> {
    let _pool = Pool::new();
    let addresses = NSArray::of_class(Class(class::<NSUrl>()));
    let addresses = pasteboard.read(&addresses, None);
    addresses.map_or_else(Vec::new, |urls| paths(&urls))
}

#[cfg(test)]
mod tests {
    use super::*;

    class_methods!(NSPasteboard {
        unique = c"pasteboardWithUniqueName"() -> NSPasteboard;
    });

    methods!(NSPasteboard {
        write = c"writeObjects:"(objects: &NSArray) -> bool;
        release_globally = c"releaseGlobally"() -> ();
    });

    class_methods!(NSUrl {
        file = c"fileURLWithPath:"(path: &NSString) -> NSUrl;
        page = c"URLWithString:"(text: &NSString) -> NSUrl;
    });

    class_methods!(NSArray {
        of_address = c"arrayWithObject:"(url: &NSUrl) -> NSArray;
    });

    methods!(NSArray {
        with = c"arrayByAddingObject:"(url: &NSUrl) -> NSArray;
    });

    #[test]
    fn dropped_files_are_read() {
        let _pool = Pool::new();
        let pasteboard = NSPasteboard::unique();
        assert_eq!(files_on(&pasteboard), Vec::<PathBuf>::new());
        pasteboard.clear();
        let [a, b] =
            ["/tmp/a b.txt", "/tmp/c%20.txt"].map(|path| NSUrl::file(&NSString::new(path)));
        let page = NSUrl::page(&NSString::new("https://x/y"));
        // It is a file's, but without a path.
        let nothing = NSUrl::page(&NSString::new("file://"));
        let all = NSArray::of_address(&a).with(&page).with(&nothing).with(&b);
        assert!(pasteboard.write(&all));
        let files = files_on(&pasteboard);
        pasteboard.release_globally();
        assert_eq!(
            files,
            [
                PathBuf::from("/tmp/a b.txt"),
                PathBuf::from("/tmp/c%20.txt")
            ]
        );
    }
}
