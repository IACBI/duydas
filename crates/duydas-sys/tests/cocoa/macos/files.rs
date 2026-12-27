//! The dialog for choosing files. What the user chooses in it cannot be played from here: another
//! process of the system shows the files.

use super::*;

classes! {
    NSOpenPanel = c"NSOpenPanel";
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
