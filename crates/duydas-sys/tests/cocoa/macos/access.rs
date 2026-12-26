//! The bridge to screen readers, asked as VoiceOver asks it.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_void};
use std::ops::Range;
use std::ptr;
use std::rc::Rc;
use std::sync::Arc;

use duydas_sys::access::{
    Action, Event as AccessEvent, Node, NodeId, Role, Text, TextLayout, TextUnit, Tree,
};
use duydas_sys::window::{Event, Rect};

use super::{NSObject, NSPoint, NSRange, NSRect, drive, options, string, view};
use crate::objc::*;

const FIELD: NodeId = NodeId(1);
const LIST: NodeId = NodeId(2);
const FIRST: NodeId = NodeId(3);
const SECOND: NodeId = NodeId(4);
const SEND: NodeId = NodeId(5);
const OFF: NodeId = NodeId(6);
const TITLE: NodeId = NodeId(7);
const LANGUAGE: NodeId = NodeId(8);
const SECRET: NodeId = NodeId(9);
const CHOICE: NodeId = NodeId(10);

/// Ten pixels a byte and twenty a line, which only line breaks end; characters are code points.
#[derive(Debug)]
struct Plain(&'static str);

impl Plain {
    fn starts_of(&self, unit: TextUnit) -> Vec<usize> {
        let text = self.0;
        let mut starts: Vec<usize> = match unit {
            TextUnit::Character => text.char_indices().map(|(at, _)| at).collect(),
            TextUnit::Line | TextUnit::Paragraph | TextUnit::Word => std::iter::once(0)
                .chain(text.match_indices('\n').map(|(at, _)| at + 1))
                .filter(|&at| at < text.len())
                .collect(),
        };
        if unit == TextUnit::Character {
            starts.push(text.len());
        }
        starts
    }
}

impl TextLayout for Plain {
    fn text(&self) -> &str {
        self.0
    }
    fn starts(&self, unit: TextUnit, at: usize) -> bool {
        self.starts_of(unit).contains(&at)
    }
    fn next(&self, unit: TextUnit, at: usize) -> usize {
        let next = self.starts_of(unit).into_iter().find(|&start| start > at);
        next.unwrap_or(self.0.len())
    }
    fn previous(&self, unit: TextUnit, at: usize) -> usize {
        let previous = self
            .starts_of(unit)
            .into_iter()
            .rev()
            .find(|&start| start < at);
        previous.unwrap_or(0)
    }
    fn rects(&self, range: Range<usize>) -> Vec<Rect> {
        let mut rects = Vec::new();
        let mut start = 0;
        for (row, line) in self.0.split_inclusive('\n').enumerate() {
            let from = range.start.clamp(start, start + line.len());
            let to = range.end.clamp(start, start + line.len());
            if from < to {
                rects.push(Rect {
                    x: (from - start) as i32 * 10,
                    y: row as i32 * 20,
                    width: (to - from) as u32 * 10,
                    height: 20,
                });
            }
            start += line.len();
        }
        rects
    }
    fn offset_at(&self, x: i32, y: i32) -> usize {
        let row = y.max(0) as usize / 20;
        let mut start = 0;
        for (i, line) in self.0.split_inclusive('\n').enumerate() {
            if i == row {
                let shown = line.strip_suffix('\n').unwrap_or(line).len();
                return start + (x.max(0) as usize).div_ceil(10).min(shown);
            }
            start += line.len();
        }
        self.0.len()
    }
}

fn at(role: Role, name: &str, (x, y, width, height): (i32, i32, u32, u32)) -> Node {
    Node {
        bounds: Rect {
            x,
            y,
            width,
            height,
        },
        ..Node::new(role).name(name)
    }
}

/// A field with "a😀b\nüç", the caret after the a; a list of two; two buttons, one off; a
/// heading; a combo box. Without the second item when \`short\`.
fn tree(text: &'static str, short: bool) -> Tree {
    let mut tree = Tree::new();
    let field = Node {
        text: Some(Text {
            layout: Arc::new(Plain(text)),
            anchor: 1,
            focus: 1,
            composing: false,
        }),
        focusable: true,
        ..at(Role::TextInput, "Mesaj", (0, 0, 200, 40))
    };
    let item = |name, y, place| Node {
        focusable: true,
        position: Some((place, 2)),
        ..at(Role::ListItem, name, (0, y, 200, 20))
    };
    let off = Node {
        disabled: true,
        ..at(Role::Button, "Kapalı", (100, 120, 80, 20))
    };
    let language = Node {
        value: Some("Türkçe".into()),
        expanded: Some(false),
        ..at(Role::ComboBox, "Dil", (0, 160, 120, 20))
    };
    assert!(tree.push(NodeId::WINDOW, FIELD, field));
    assert!(tree.push(
        NodeId::WINDOW,
        LIST,
        at(Role::List, "Geçmiş", (0, 50, 200, 40))
    ));
    assert!(tree.push(LIST, FIRST, item("Merhaba", 50, 1)));
    if !short {
        assert!(tree.push(LIST, SECOND, item("日本語", 70, 2)));
    }
    assert!(tree.push(
        NodeId::WINDOW,
        SEND,
        at(Role::Button, "Gönder", (0, 120, 80, 20))
    ));
    assert!(tree.push(NodeId::WINDOW, OFF, off));
    assert!(tree.push(
        NodeId::WINDOW,
        TITLE,
        at(Role::Heading(1), "Başlık", (0, 140, 200, 20))
    ));
    assert!(tree.push(NodeId::WINDOW, LANGUAGE, language));
    let secret = Node {
        text: Some(Text {
            layout: Arc::new(Plain("••")),
            anchor: 0,
            focus: 0,
            composing: false,
        }),
        focusable: true,
        protected: true,
        ..at(Role::TextInput, "Parola", (0, 180, 200, 20))
    };
    assert!(tree.push(NodeId::WINDOW, SECRET, secret));
    let choice = Node {
        checked: Some(!short),
        ..at(Role::CheckBox, "Yazabilir", (0, 200, 200, 20))
    };
    assert!(tree.push(NodeId::WINDOW, CHOICE, choice));
    tree.set_focus(Some(FIELD));
    tree
}

/// What an object answers with an object, or null.
fn get(object: RawId, sel: RawSel) -> RawId {
    // SAFETY: a live object whose method takes nothing and returns an object, or null.
    unsafe { ().send(object, sel) }
}

/// What an object answers with a boolean.
fn yes(object: RawId, sel: RawSel) -> bool {
    // SAFETY: a live object whose method takes nothing and returns a boolean.
    unsafe { send(object, sel, ()) }
}

fn frame(object: RawId) -> NSRect {
    // SAFETY: a live element, whose method takes nothing and returns a rectangle.
    unsafe { send(object, sel!(c"accessibilityFrame"), ()) }
}

fn allowed(object: RawId, selector: RawSel) -> bool {
    // SAFETY: a live element, whose method takes a selector and returns a boolean.
    unsafe {
        send(
            object,
            sel!(c"isAccessibilitySelectorAllowed:"),
            (selector,),
        )
    }
}

/// What a text method answers for a range.
fn for_range<R: FromObjc>(object: RawId, sel: RawSel, range: NSRange) -> R {
    // SAFETY: a live element, whose method takes a range.
    unsafe { send(object, sel, (range,)) }
}

/// What a text method answers for a range with an object.
fn object_for_range(object: RawId, sel: RawSel, range: NSRange) -> RawId {
    // SAFETY: a live element, whose method takes a range and returns an object.
    unsafe { (range,).send(object, sel) }
}

fn for_index<R: FromObjc>(object: RawId, sel: RawSel, index: isize) -> R {
    // SAFETY: a live element, whose method takes an index.
    unsafe { send(object, sel, (index,)) }
}

/// Whether a check box says that it is on, as the number that macOS has for it.
fn on(checkbox: RawId) -> isize {
    let value = get(checkbox, sel!(c"accessibilityValue"));
    // SAFETY: the value of a check box is a number, whose method takes nothing and returns one.
    unsafe { send(value, sel!(c"integerValue"), ()) }
}

/// The text of a string, or none for null.
fn read(string: RawId) -> Option<String> {
    if string.is_null() {
        return None;
    }
    // SAFETY: a string, whose method takes nothing and returns a C string the pool holds.
    let text: *const c_char = unsafe { ().send(string, sel!(c"UTF8String")) };
    // SAFETY: a C string that lives through this call.
    Some(
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// The objects in an array, or none for null.
fn objects(array: RawId) -> Vec<RawId> {
    if array.is_null() {
        return Vec::new();
    }
    // SAFETY: an array, whose method takes nothing and returns how many it holds.
    let count: usize = unsafe { send(array, sel!(c"count"), ()) };
    (0..count)
        .map(|index| {
            // SAFETY: an index within the array, whose method returns the object there.
            unsafe { (index,).send::<RawId>(array, sel!(c"objectAtIndex:")) }
        })
        .collect()
}

fn range(location: usize, length: usize) -> NSRange {
    NSRange { location, length }
}

classes! {
    Asker = c"DuydasTestAsker";
}

thread_local! {
    /// How many children the view named when first asked.
    static ANSWERED: Cell<Option<usize>> = const { Cell::new(None) };
}

extern "C" fn ask_view(_: RawId, _: RawSel) {
    let children = objects(get(view().id().as_ptr(), sel!(c"accessibilityChildren")));
    ANSWERED.set(Some(children.len()));
}

/// Has the view asked for its children from the run loop, as a client does.
fn ask_later() {
    if let Some(class) = ClassBuilder::new::<Asker, NSObject>() {
        // SAFETY: the function takes the receiver and the selector and returns nothing, as the
        // types say.
        unsafe { class.method(c"ask", ask_view as *const c_void, c"v@:") };
        class.register();
    }
    // SAFETY: every class has `new`, which takes nothing and returns an object we own.
    let raw: RawId = unsafe { ().send(class::<Asker>(), sel!(c"new")) };
    // SAFETY: the object `new` made, with its reference.
    let asker = unsafe { Id::owned(raw) }.expect("an asker");
    let args = (sel!(c"ask"), ptr::null_mut::<c_void>(), 0.0_f64);
    let sel = sel!(c"performSelector:withObject:afterDelay:");
    // SAFETY: a live object; the method takes a selector, an object and a delay, retains the
    // receiver until then, and sends the selector later, which ignores the object.
    unsafe { send::<()>(asker.as_ptr(), sel, args) };
}

pub(super) fn screen_readers() {
    assert_eq!(
        Plain("ab").offset_at(6, 5),
        1,
        "the nearest edge, past the middle of a"
    );
    let asked = Rc::new(Cell::new(false));
    let kept: Rc<RefCell<Vec<Id>>> = Rc::default();
    let actions = Rc::new(Cell::new(0));
    let held = Rc::clone(&kept);
    let events = drive(options(), move |cx, event| match event {
        // A client asks from the run loop, not from inside the handler.
        Event::Resized { .. } if !asked.replace(true) => ask_later(),
        Event::Access(AccessEvent::Activated) => {
            cx.set_access_tree(tree("a😀b\nüç", false));
            check(cx.scale_factor(), &held);
            cx.set_access_tree(tree("a😀b\nüç!", true));
            check_changed(&held);
        }
        Event::Access(AccessEvent::Action(..)) => {
            actions.set(actions.get() + 1);
            // Anything asked by mistake is queued before the wake comes.
            if actions.get() == 7 {
                assert!(cx.proxy().wake());
            }
        }
        Event::Wake => cx.exit(),
        _ => {}
    });
    let asked: Vec<(NodeId, Action)> = events
        .iter()
        .filter_map(|event| match event {
            Event::Access(AccessEvent::Action(id, action)) => Some((*id, action.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        [
            (FIELD, Action::SetText("yeni".into())),
            (
                FIELD,
                Action::SetSelection {
                    anchor: 5,
                    focus: 6
                }
            ),
            (SEND, Action::Press),
            (SECOND, Action::Focus),
            (LANGUAGE, Action::Press),
            (LANGUAGE, Action::Expand),
            (CHOICE, Action::Press),
        ]
    );
    // The first answer already had the tree: the handler gave it before the view answered.
    assert_eq!(ANSWERED.get(), Some(8));
    // The window is gone: its objects stand for nothing, and say so.
    for element in kept.borrow().iter() {
        assert!(!yes(element.as_ptr(), sel!(c"isAccessibilityElement")));
        assert!(get(element.as_ptr(), sel!(c"accessibilityRole")).is_null());
    }
}

fn check(scale: f32, kept: &RefCell<Vec<Id>>) {
    let view = view().id().as_ptr();
    let children = sel!(c"accessibilityChildren");
    let top = objects(get(view, children));
    let roles: Vec<String> = top
        .iter()
        .map(|&element| read(get(element, sel!(c"accessibilityRole"))).unwrap_or_default())
        .collect();
    let expected = [
        "AXTextArea",
        "AXList",
        "AXButton",
        "AXButton",
        "AXHeading",
        "AXPopUpButton",
        "AXTextField",
        "AXCheckBox",
    ];
    assert_eq!(roles, expected);
    let [field, list, button, off, title, language, secret, choice] = top[..] else {
        unreachable!("eight roles");
    };
    let subrole = |element| read(get(element, sel!(c"accessibilitySubrole")));
    assert_eq!(subrole(secret).as_deref(), Some("AXSecureTextField"));
    assert_eq!(subrole(field), None);
    assert_eq!(
        objects(get(view, children)),
        top,
        "the same objects each time"
    );
    let label = |element| read(get(element, sel!(c"accessibilityLabel")));
    let value = |element| read(get(element, sel!(c"accessibilityValue")));
    assert_eq!(label(field).as_deref(), Some("Mesaj"));
    assert_eq!(label(button).as_deref(), Some("Gönder"));
    assert_eq!(label(title).as_deref(), Some("Başlık"));
    assert_eq!(value(language).as_deref(), Some("Türkçe"));
    assert_eq!(value(field).as_deref(), Some("a😀b\nüç"));
    assert_eq!(on(choice), 1);
    let items = objects(get(list, children));
    assert_eq!(items.len(), 2);
    assert_eq!(label(items[1]).as_deref(), Some("日本語"));
    assert_eq!(get(items[1], sel!(c"accessibilityParent")), list);

    // Where: in points, and a point inside an item hits it.
    let points = |pixels: f64| pixels / f64::from(scale);
    let size = frame(field).size;
    assert_eq!((size.width, size.height), (points(200.0), points(40.0)));
    let second = frame(items[1]);
    let center = NSPoint {
        x: second.origin.x + second.size.width / 2.0,
        y: second.origin.y + second.size.height / 2.0,
    };
    // SAFETY: the view is live; the method takes a point and returns an object.
    let hit: RawId = unsafe { (center,).send(view, sel!(c"accessibilityHitTest:")) };
    assert_eq!(hit, items[1]);

    // A hidden window is not the key window, and claims no focus.
    assert!(!yes(field, sel!(c"isAccessibilityFocused")));
    assert_ne!(get(view, sel!(c"accessibilityFocusedUIElement")), field);
    assert!(!yes(off, sel!(c"isAccessibilityEnabled")));
    assert!(yes(button, sel!(c"isAccessibilityEnabled")));

    // Text only where there is text, and presses only where a node does them.
    let characters = sel!(c"accessibilityNumberOfCharacters");
    let press = sel!(c"accessibilityPerformPress");
    assert!(allowed(field, characters) && !allowed(button, characters));
    assert!(allowed(button, press) && !allowed(field, press));

    // Text, in UTF-16 units: the emoji is two.
    // SAFETY: a live field, whose method takes nothing and returns a count.
    let count: isize = unsafe { send(field, characters, ()) };
    assert_eq!(count, 7);
    // SAFETY: a live field, whose method takes nothing and returns a range.
    let selected: NSRange = unsafe { send(field, sel!(c"accessibilitySelectedTextRange"), ()) };
    assert_eq!(selected, range(1, 0));
    let emoji = object_for_range(field, sel!(c"accessibilityStringForRange:"), range(1, 2));
    assert_eq!(read(emoji).as_deref(), Some("😀"));
    let attributed = object_for_range(
        field,
        sel!(c"accessibilityAttributedStringForRange:"),
        range(1, 2),
    );
    assert_eq!(
        read(get(attributed, sel!(c"string"))).as_deref(),
        Some("😀")
    );
    let line: isize = for_index(field, sel!(c"accessibilityLineForIndex:"), 5);
    assert_eq!(line, 1);
    let second_line: NSRange = for_index(field, sel!(c"accessibilityRangeForLine:"), 1);
    assert_eq!(second_line, range(5, 2));
    let inside: NSRange = for_index(field, sel!(c"accessibilityRangeForIndex:"), 2);
    assert_eq!(inside, range(1, 2), "the whole emoji");
    // SAFETY: a live field, whose method takes nothing and returns a line number.
    let caret_line: isize =
        unsafe { send(field, sel!(c"accessibilityInsertionPointLineNumber"), ()) };
    assert_eq!(caret_line, 0);
    // SAFETY: a live field, whose method takes nothing and returns a range.
    let shown: NSRange = unsafe { send(field, sel!(c"accessibilityVisibleCharacterRange"), ()) };
    assert_eq!(shown, range(0, 7));
    let a: NSRect = for_range(field, sel!(c"accessibilityFrameForRange:"), range(0, 1));
    assert_eq!(a.size.width, points(10.0));
    let caret: NSRect = for_range(field, sel!(c"accessibilityFrameForRange:"), range(1, 0));
    assert_eq!(
        (caret.origin.x, caret.size.width),
        (a.origin.x + a.size.width, points(1.0))
    );
    let right_of_a = NSPoint {
        x: a.origin.x + a.size.width * 0.8,
        y: a.origin.y + a.size.height / 2.0,
    };
    // SAFETY: a live field, whose method takes a point and returns a range.
    let under: NSRange = unsafe {
        send(
            field,
            sel!(c"accessibilityRangeForPosition:"),
            (right_of_a,),
        )
    };
    assert_eq!(under, range(0, 1));
    assert!(yes(field, sel!(c"accessibilityNotifiesWhenDestroyed")));

    // What a client asks reaches the handler later; what a node would not do, never.
    let yeni = string("yeni");
    // SAFETY: a live field, whose method takes a string.
    unsafe {
        send::<()>(
            field,
            sel!(c"setAccessibilityValue:"),
            (yeni.id().as_ptr(),),
        )
    };
    for_range::<()>(
        field,
        sel!(c"setAccessibilitySelectedTextRange:"),
        range(3, 1),
    );
    assert!(yes(button, press));
    assert!(!yes(off, press));
    // SAFETY: a live item, whose method takes a boolean.
    unsafe { send::<()>(items[1], sel!(c"setAccessibilityFocused:"), (true,)) };
    assert!(yes(language, press));
    assert!(yes(language, sel!(c"accessibilityPerformShowMenu")));
    assert!(allowed(choice, press) && yes(choice, press));

    // What a client cannot mean asks nothing: no string, no range, a range past the end.
    for value in [ptr::null_mut(), view] {
        // SAFETY: a live field, whose method takes an object, or null.
        unsafe { send::<()>(field, sel!(c"setAccessibilityValue:"), (value,)) };
    }
    let select = sel!(c"setAccessibilitySelectedTextRange:");
    for_range::<()>(field, select, range(isize::MAX as usize, 0));
    for_range::<()>(field, select, range(6, 5));

    let mut kept = kept.borrow_mut();
    for element in [field, items[1]] {
        // SAFETY: a live object.
        kept.extend(unsafe { Id::retain(element) });
    }
}

/// The second item is gone, and its object says so; the others stay themselves.
fn check_changed(kept: &RefCell<Vec<Id>>) {
    let kept = kept.borrow();
    let (field, second) = (kept[0].as_ptr(), kept[1].as_ptr());
    assert!(!yes(second, sel!(c"isAccessibilityElement")));
    let view = view().id().as_ptr();
    let top = objects(get(view, sel!(c"accessibilityChildren")));
    assert_eq!(top[0], field);
    assert_eq!(on(top[7]), 0);
    assert_eq!(
        objects(get(top[1], sel!(c"accessibilityChildren"))).len(),
        1
    );
    // SAFETY: a live field, whose method takes nothing and returns a count.
    let count: isize = unsafe { send(field, sel!(c"accessibilityNumberOfCharacters"), ()) };
    assert_eq!(count, 8);
}
