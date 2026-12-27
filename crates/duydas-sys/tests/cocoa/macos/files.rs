//! The dialog for choosing files. What the user chooses in it cannot be played from here: another
//! process of the system shows the files.

use super::*;

classes! {
    NSOpenPanel = c"NSOpenPanel";
    NSPasteboard = c"NSPasteboard";
    NSUrl = c"NSURL";
    Dragging = c"DuydasTestDragging";
}

class_methods!(NSPasteboard {
    unique = c"pasteboardWithUniqueName"() -> NSPasteboard;
});

methods!(NSArray {
    has = c"containsObject:"(object: &NSString) -> bool;
});

methods!(NSPasteboard {
    clear = c"clearContents"() -> isize;
    write = c"writeObjects:"(objects: &NSArray) -> bool;
    release_globally = c"releaseGlobally"() -> ();
});

class_methods!(NSUrl {
    file = c"fileURLWithPath:"(path: &NSString) -> NSUrl;
});

class_methods!(NSArray {
    of = c"arrayWithObject:"(url: &NSUrl) -> NSArray;
});

class_methods!(Dragging {
    new = c"new"() -> Dragging;
});

methods!(View {
    registered = c"registeredDraggedTypes"() -> NSArray;
    entered = c"draggingEntered:"(info: &Dragging) -> usize;
    updated = c"draggingUpdated:"(info: &Dragging) -> usize;
    prepare = c"prepareForDragOperation:"(info: &Dragging) -> bool;
    perform = c"performDragOperation:"(info: &Dragging) -> bool;
});

thread_local! {
    /// What is dragged.
    static DRAGGED: RefCell<Option<NSPasteboard>> = const { RefCell::new(None) };
}

extern "C" fn dragging_pasteboard(_: RawId, _: RawSel) -> RawId {
    // It lives until the test is over.
    DRAGGED.with_borrow(|dragged| {
        dragged
            .as_ref()
            .map_or(ptr::null_mut(), |it| it.id().as_ptr())
    })
}

methods!(NSOpenPanel {
    cancel = c"cancel:"(sender: Option<&NSObject>) -> ();
    message = c"message"() -> NSString;
    is_multiple = c"allowsMultipleSelection"() -> bool;
    is_open = c"isVisible"() -> bool;
});

methods!(NSString {
    equals = c"isEqualToString:"(other: &NSString) -> bool;
});

/// The dialogs that are open.
fn panels() -> Vec<NSOpenPanel> {
    let windows = NSApplication::shared().windows();
    (0..windows.count())
        .map(|index| windows.window(index))
        .filter(|window| is_kind_of::<NSOpenPanel>(window.id()))
        .map(|window| NSOpenPanel::from_id(window.id().clone()))
        .filter(NSOpenPanel::is_open)
        .collect()
}

pub(super) fn cancelled() {
    let events = drive(options(), |cx, event| match event {
        Event::Resized { .. } => {
            cx.set_visible(true);
            cx.choose_files("Dosya ekle");
            // One is enough.
            cx.choose_files("x");
            assert!(cx.proxy().wake());
        }
        Event::Wake => match &panels()[..] {
            [] => assert!(cx.proxy().wake()),
            [panel] => {
                assert!(panel.message().equals(&string("Dosya ekle")));
                assert!(panel.is_multiple());
                panel.cancel(None);
            }
            more => panic!("{more:?}"),
        },
        Event::FilesChosen(_) => cx.exit(),
        _ => {}
    });
    assert_eq!(events.last(), Some(&Event::FilesChosen(Some(Vec::new()))));
}

pub(super) fn closed() {
    let events = drive(options(), |cx, event| match event {
        Event::Resized { .. } => {
            cx.set_visible(true);
            cx.choose_files("x");
            assert!(cx.proxy().wake());
        }
        Event::Wake if panels().is_empty() => assert!(cx.proxy().wake()),
        Event::Wake => cx.exit(),
        _ => {}
    });
    let is_chosen = |event: &Event| matches!(event, Event::FilesChosen(_));
    assert!(!events.iter().any(is_chosen));
    assert_eq!(panels(), []);
}

/// `NSDragOperationEvery`, or another one if `DRAGGED` is nothing.
extern "C" fn dragging_operations(_: RawId, _: RawSel) -> usize {
    if DRAGGED.with_borrow(Option::is_some) {
        usize::MAX
    } else {
        16
    }
}

/// What AppKit does when the user drops something, which cannot be played from here.
pub(super) fn dropped() {
    if let Some(class) = ClassBuilder::new::<Dragging, NSObject>() {
        let imp = dragging_pasteboard as extern "C" fn(RawId, RawSel) -> RawId;
        // SAFETY: the function takes and returns what AppKit declares for the method.
        unsafe { class.method(c"draggingPasteboard", imp as *const c_void, c"@@:") };
        let imp = dragging_operations as extern "C" fn(RawId, RawSel) -> usize;
        // SAFETY: as above.
        unsafe { class.method(c"draggingSourceOperationMask", imp as *const c_void, c"Q@:") };
        class.register();
    }
    let events = drive(options(), |cx, event| match event {
        Event::Resized { .. } => {
            let view = view();
            assert_eq!(view.registered().count(), 0);
            cx.take_files(true);
            assert_eq!(view.registered().count(), 1);
            assert!(view.registered().has(&string("public.file-url")));
            let (pasteboard, info) = (NSPasteboard::unique(), Dragging::new());
            assert_eq!(view.entered(&info), 0, "it can only be moved");
            DRAGGED.set(Some(pasteboard.clone()));
            assert_eq!((view.entered(&info), view.updated(&info)), (1, 1));
            assert!(view.prepare(&info));
            assert!(!view.perform(&info), "nothing is there");
            pasteboard.clear();
            let file = NSUrl::file(&string("/tmp/a ğ.txt"));
            assert!(pasteboard.write(&NSArray::of(&file)));
            assert!(view.perform(&info));
            cx.take_files(false);
            assert_eq!(view.registered().count(), 0);
            // One that was over the view already.
            assert_eq!(view.updated(&info), 0);
            assert!(!view.prepare(&info) && !view.perform(&info));
            pasteboard.release_globally();
        }
        Event::FilesDropped(_) => cx.exit(),
        _ => {}
    });
    let dropped = events
        .iter()
        .filter(|event| matches!(event, Event::FilesDropped(_)));
    assert_eq!(dropped.count(), 1);
    DRAGGED.set(None);
    // The system gives paths with letters and marks apart, as its disks once had them.
    let files = vec!["/tmp/a g\u{306}.txt".into()];
    assert_eq!(events.last(), Some(&Event::FilesDropped(files)));
}
