//! The bridge, called as UI Automation calls it: from a thread of its own, on a real window.

use std::ffi::c_void;
use std::panic;
use std::ptr::NonNull;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use super::super::State;
use super::ffi::{self, Hresult, This, UiaRect, Variant};
use super::range::TextRange;
use super::*;
use crate::access::tests::Plain;
use crate::access::{Node, Text, TextLayout};
use crate::window::{self, Context, Event, Handler, WindowOptions};

const LIST: NodeId = NodeId(1);
const FIRST: NodeId = NodeId(2);
const SECOND: NodeId = NodeId(3);
const FIELD: NodeId = NodeId(4);
const OFF: NodeId = NodeId(5);
const FACE: NodeId = NodeId(6);
const CHOICE: NodeId = NodeId(7);

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn field(text: &'static str) -> Node {
    Node {
        bounds: rect(0, 0, 200, 20),
        focusable: true,
        text: Some(Text {
            layout: Arc::new(Plain(text)),
            anchor: 4,
            focus: 7,
            composing: false,
        }),
        ..Node::new(Role::TextInput).name("Mesaj")
    }
}

/// A field at the top, two lines of which one shows; a list under it; a disabled button; a
/// check box that is on; and a field an input method composes in.
fn tree(text: &'static str) -> Tree {
    let mut tree = Tree::new();
    let list = Node {
        bounds: rect(0, 50, 100, 40),
        ..Node::new(Role::List).name("Mesajlar")
    };
    let item = |name: &str, i: u32| Node {
        bounds: rect(0, 50 + 20 * i as i32, 100, 20),
        position: Some((i + 1, 2)),
        focusable: true,
        ..Node::new(Role::ListItem).name(name)
    };
    let off = Node {
        disabled: true,
        ..Node::new(Role::Button).name("Kapalı")
    };
    let choice = Node {
        checked: Some(true),
        ..Node::new(Role::CheckBox).name("Yazabilir")
    };
    let face = Node {
        bounds: rect(0, 100, 200, 20),
        text: Some(Text {
            layout: Arc::new(Plain("a😀b")),
            anchor: 0,
            focus: 0,
            composing: true,
        }),
        protected: true,
        ..Node::new(Role::TextInput).name("Yüz")
    };
    assert!(tree.push(NodeId::WINDOW, FIELD, field(text)));
    assert!(tree.push(NodeId::WINDOW, LIST, list));
    assert!(tree.push(LIST, FIRST, item("Merhaba", 0)));
    assert!(tree.push(LIST, SECOND, item("日本語", 1)));
    assert!(tree.push(NodeId::WINDOW, OFF, off));
    assert!(tree.push(NodeId::WINDOW, CHOICE, choice));
    assert!(tree.push(NodeId::WINDOW, FACE, face));
    tree.set_focus(Some(FIELD));
    tree
}

/// The interface pointer an element gives for an interface, which the caller releases.
fn query(object: This, iid: &ffi::Guid) -> Result<This, Hresult> {
    let unknown = unknown_of(object);
    let mut out = std::ptr::null_mut();
    // SAFETY: a live interface pointer of one of ours, and a place to write the answer.
    let result = unsafe { (unknown.query)(object, iid, &raw mut out) };
    if result < 0 { Err(result) } else { Ok(out) }
}

fn unknown_of<'a>(object: This) -> &'a ffi::Unknown {
    let object = NonNull::new(object.cast::<*const ffi::Unknown>()).expect("an interface pointer");
    // SAFETY: an interface pointer points to the pointer to its table.
    let table = unsafe { object.read() };
    // SAFETY: each table starts with IUnknown's methods and is static.
    unsafe { table.as_ref() }.expect("a table")
}

fn release(object: This) -> u32 {
    // SAFETY: a pointer the caller owns a count of, and gives up.
    unsafe { (unknown_of(object).release)(object) }
}

/// Calls a method that gives one thing.
fn get<T: Default>(object: This, method: ffi::Get<T>) -> (Hresult, T) {
    let mut out = T::default();
    // SAFETY: a live interface pointer whose table holds the method, and where to write.
    let result = unsafe { method(object, &raw mut out) };
    (result, out)
}

/// The text of a string the bridge gave, which this frees.
fn take(api: &Api, string: ffi::Bstr) -> String {
    // SAFETY: a BSTR from the bridge.
    let text = unsafe { api.read(string) };
    api.free(string);
    text
}

/// The element behind a fragment the bridge gave, which this releases.
fn id_of(fragment: This) -> Option<NodeId> {
    if fragment.is_null() {
        return None;
    }
    // SAFETY: the bridge gave a fragment of an Element.
    let id = unsafe { object::<Element>(fragment, FRAGMENT) }.id;
    release(fragment);
    Some(id)
}

/// What `navigate` finds, by id.
fn navigate(element: &Arc<Element>, direction: i32) -> Option<NodeId> {
    let fragment = query(lend(element), &ffi::IID_FRAGMENT).expect("a fragment");
    let mut out = std::ptr::null_mut();
    // SAFETY: a live fragment, and where to write.
    let result = unsafe { (FRAGMENT_METHODS.navigate)(fragment, direction, &raw mut out) };
    assert_eq!(result, S_OK);
    release(fragment);
    id_of(out)
}

fn property(element: &Arc<Element>, id: i32) -> Variant {
    let mut out = Variant::default();
    // SAFETY: a live element and where to write.
    let result = unsafe { (SIMPLE_METHODS.property)(lend(element), id, &raw mut out) };
    assert_eq!(result, S_OK);
    out
}

/// The client area's top left corner on the screen, as the window's thread sees it.
fn origin(hwnd: Handle) -> (i32, i32) {
    let mut point = win32::Point { x: 0, y: 0 };
    // SAFETY: a live window, and a point to convert.
    assert_ne!(unsafe { win32::ClientToScreen(hwnd, &raw mut point) }, 0);
    (point.x, point.y)
}

#[derive(Default)]
struct Probe {
    /// What the asking thread sends the bridge with, once the window has one.
    handoff: Option<mpsc::Sender<Arc<Bridge>>>,
    /// Dropped once the window is gone, which stops the asking thread's wait for it.
    gone: Option<mpsc::Sender<()>>,
    asker: Option<thread::JoinHandle<()>>,
    bridge: Option<Arc<Bridge>>,
    asked: Vec<access::Event>,
}

impl Handler for Probe {
    fn event(&mut self, cx: &mut Context, event: Event) {
        match event {
            Event::Resized { .. } if self.asker.is_none() => {
                let hwnd = cx.imp().hwnd();
                let corner = origin(hwnd);
                let (handoff, bridge) = mpsc::channel();
                self.handoff = Some(handoff);
                let (gone, closed) = mpsc::channel::<()>();
                self.gone = Some(gone);
                // UI Automation asks from another thread, while the window waits for messages.
                self.asker = Some(thread::spawn(move || {
                    let checks = panic::catch_unwind(|| {
                        let lparam = ffi::ROOT_OBJECT_ID as isize;
                        // SAFETY: plain values; the window lives until this thread has asked.
                        let answer = unsafe { send_message(hwnd, win32::WM_GETOBJECT, 0, lparam) };
                        assert_ne!(answer, 0, "an object for UI Automation");
                        let bridge = bridge.recv_timeout(WAIT).expect("the bridge");
                        check(&bridge, corner);
                    });
                    // The window waits for actions; if they never come, or the checks failed,
                    // it is closed, and the test fails with what is missing.
                    let late = checks.is_err()
                        || closed
                            .recv_timeout(WAIT)
                            .is_err_and(|e| e == mpsc::RecvTimeoutError::Timeout);
                    if late {
                        // SAFETY: plain values; the window is there until the test drops `gone`.
                        unsafe { win32::PostMessageW(hwnd, win32::WM_CLOSE, 0, 0) };
                    }
                    if let Err(failure) = checks {
                        panic::resume_unwind(failure);
                    }
                }));
            }
            Event::Access(access::Event::Activated) => {
                self.asked.push(access::Event::Activated);
                // Given before the answer goes back, as the toolkit does.
                cx.set_access_tree(tree("bir iki\nüç"));
                let bridge = super::super::STATE.with(State::bridge).expect("a bridge");
                if let Some(handoff) = self.handoff.take() {
                    handoff.send(Arc::clone(&bridge)).expect("the asker waits");
                }
                self.bridge = Some(bridge);
            }
            Event::CloseRequested => cx.exit(),
            Event::Access(event) => {
                self.asked.push(event);
                if self.asked.len() == 4 {
                    cx.exit();
                }
            }
            _ => {}
        }
    }
}

/// How long the asking thread waits for the window.
const WAIT: Duration = Duration::from_secs(30);

/// # Safety
/// As `SendMessageW`.
unsafe fn send_message(hwnd: Handle, msg: u32, wparam: usize, lparam: isize) -> isize {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageW(hwnd: Handle, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    // SAFETY: as the caller says.
    unsafe { SendMessageW(hwnd, msg, wparam, lparam) }
}

#[link(name = "oleaut32")]
unsafe extern "system" {
    fn SafeArrayGetElement(array: ffi::SafeArray, index: *const i32, out: *mut c_void) -> Hresult;
}

/// Everything but what reaches the window's thread later.
fn check(bridge: &Arc<Bridge>, (x, y): (i32, i32)) {
    let api = bridge.api;
    let root = bridge.element(NodeId::WINDOW);
    let field = bridge.element(FIELD);

    // Counts: each pointer given out holds the element, and a call with nowhere to put its
    // answer makes none.
    let this = lend(&field);
    let value = query(this, &ffi::IID_VALUE).expect("a value");
    assert_eq!(Arc::strong_count(&field), 2);
    assert_eq!(query(this, &ffi::IID_ROOT), Err(ffi::E_NOINTERFACE));
    assert!(query(lend(&root), &ffi::IID_ROOT).map(release).is_ok());
    assert_eq!(release(value), 1);
    // SAFETY: a live element, and no place to write.
    let nowhere = unsafe { (unknown_of(this).query)(this, &ffi::IID_VALUE, std::ptr::null_mut()) };
    assert_eq!(nowhere, ffi::E_POINTER);
    let fragment = query(this, &ffi::IID_FRAGMENT).expect("a fragment");
    // SAFETY: as above.
    let nowhere = unsafe { (FRAGMENT_METHODS.navigate)(fragment, 0, std::ptr::null_mut()) };
    assert_eq!(nowhere, ffi::E_POINTER);
    release(fragment);
    assert_eq!(Arc::strong_count(&field), 1);

    // Properties.
    let name = property(&field, ffi::NAME);
    assert_eq!(name.kind, ffi::VT_BSTR);
    let string = std::ptr::with_exposed_provenance_mut(name.value as usize);
    assert_eq!(take(api, string), "Mesaj");
    let kind = property(&field, ffi::CONTROL_TYPE);
    assert_eq!((kind.kind, kind.value), (ffi::VT_I4, ffi::EDIT as u64));
    assert_eq!(property(&field, ffi::IS_PASSWORD).value, 0);
    let secret = property(&bridge.element(FACE), ffi::IS_PASSWORD);
    assert_eq!((secret.kind, secret.value), (ffi::VT_BOOL, 0xFFFF));
    // A node has keyboard focus only while its window does, and is the one keys go to: a test
    // runs where another window may have them.
    let hwnd = bridge.window().expect("a window");
    // SAFETY: takes nothing.
    let foreground = unsafe { win32::GetForegroundWindow() } == hwnd;
    bridge.set_focused(false);
    assert_eq!(property(&field, ffi::HAS_FOCUS).value, 0);
    bridge.set_focused(true);
    let has_focus = if foreground { 0xFFFF } else { 0 };
    assert_eq!(property(&field, ffi::HAS_FOCUS).value, has_focus);
    assert_eq!(property(&bridge.element(OFF), ffi::IS_ENABLED).value, 0);
    let place = property(&bridge.element(SECOND), ffi::POSITION_IN_SET);
    assert_eq!((place.kind, place.value), (ffi::VT_I4, 2));
    let unnamed = property(&root, ffi::NAME).kind;
    assert_eq!(unnamed, 0, "the system names the window");

    // The tree's shape, and its edges.
    let list = bridge.element(LIST);
    assert_eq!(navigate(&list, 0), Some(NodeId::WINDOW));
    assert_eq!(navigate(&list, 3), Some(FIRST));
    assert_eq!(navigate(&list, 4), Some(SECOND));
    assert_eq!(navigate(&bridge.element(FIRST), 1), Some(SECOND));
    assert_eq!(navigate(&bridge.element(SECOND), 1), None);
    assert_eq!(navigate(&root, 0), None);
    assert_eq!(navigate(&root, 4), Some(FACE));

    // Where things are on the screen, against where the window's thread says the client
    // area is.
    let fragment = query(lend(&list), &ffi::IID_FRAGMENT).expect("a fragment");
    let (result, bounds) = get::<UiaRect>(fragment, FRAGMENT_METHODS.bounds);
    release(fragment);
    assert_eq!(result, S_OK);
    let expected = (f64::from(x), f64::from(y) + 50.0, 100.0, 40.0);
    let found = (bounds.left, bounds.top, bounds.width, bounds.height);
    assert_eq!(found, expected);

    // What is at a point on the screen, as the tree says.
    let at = |dx: f64, dy: f64| {
        let mut out = std::ptr::null_mut();
        let root = query(lend(&root), &ffi::IID_ROOT).expect("a root");
        let (px, py) = (f64::from(x) + dx, f64::from(y) + dy);
        // SAFETY: a live root and where to write.
        let result = unsafe { (ROOT_METHODS.from_point)(root, px, py, &raw mut out) };
        assert_eq!(result, S_OK);
        release(root);
        id_of(out)
    };
    assert_eq!(at(10.0, 75.0), Some(SECOND));
    assert_eq!(at(150.0, 5.0), Some(FIELD));
    assert_eq!(at(300.0, 5.0), Some(NodeId::WINDOW));
    let root_of = query(lend(&root), &ffi::IID_ROOT).expect("a root");
    let (_, focused) = get::<This>(root_of, ROOT_METHODS.focus);
    assert_eq!(id_of(focused), foreground.then_some(FIELD));
    release(root_of);

    // Patterns only where a node does what they are for.
    let pattern = |element: &Arc<Element>, id: i32| {
        let mut out = std::ptr::null_mut();
        // SAFETY: a live element and where to write.
        unsafe { (SIMPLE_METHODS.pattern)(lend(element), id, &raw mut out) };
        let found = !out.is_null();
        if found {
            release(out);
        }
        found
    };
    assert!(pattern(&field, ffi::TEXT_PATTERN));
    assert!(pattern(&field, ffi::VALUE_PATTERN));
    assert!(!pattern(&field, ffi::INVOKE_PATTERN));
    assert!(pattern(&bridge.element(OFF), ffi::INVOKE_PATTERN));
    assert!(pattern(&bridge.element(FIRST), ffi::SCROLL_ITEM_PATTERN));
    assert!(!pattern(&list, ffi::SELECTION_PATTERN), "nothing to select");

    let choice = bridge.element(CHOICE);
    assert!(pattern(&choice, ffi::TOGGLE_PATTERN));
    assert!(!pattern(&choice, ffi::INVOKE_PATTERN));
    assert!(!pattern(&bridge.element(OFF), ffi::TOGGLE_PATTERN));
    let kind = property(&choice, ffi::CONTROL_TYPE);
    assert_eq!((kind.kind, kind.value), (ffi::VT_I4, ffi::CHECK_BOX as u64));

    check_text(bridge, &field);
    check_refusals(bridge);

    // Asked of the window: it hears once its thread takes the messages.
    let first = query(lend(&bridge.element(FIRST)), &ffi::IID_FRAGMENT).expect("fragment");
    // SAFETY: a live fragment.
    assert_eq!(unsafe { (FRAGMENT_METHODS.set_focus)(first) }, S_OK);
    release(first);
    let value = query(lend(&field), &ffi::IID_VALUE).expect("value");
    let text: Vec<u16> = "yeni".encode_utf16().chain([0]).collect();
    // SAFETY: a live value pattern and a NUL-terminated string.
    assert_eq!(unsafe { (VALUE_METHODS.set)(value, text.as_ptr()) }, S_OK);
    release(value);
    let toggle = query(lend(&choice), &ffi::IID_TOGGLE).expect("toggle");
    assert_eq!(get(toggle, TOGGLE_METHODS.state), (S_OK, 1));
    // SAFETY: a live toggle pattern.
    assert_eq!(unsafe { (TOGGLE_METHODS.toggle)(toggle) }, S_OK);
    release(toggle);
}

/// What the window would not do is refused, since the caller hears nothing later.
fn check_refusals(bridge: &Arc<Bridge>) {
    let off = query(lend(&bridge.element(OFF)), &ffi::IID_INVOKE).expect("invoke");
    // SAFETY: a live invoke pattern.
    assert_eq!(unsafe { (INVOKE_METHODS.invoke)(off) }, ffi::NOT_ENABLED);
    release(off);
    let list = query(lend(&bridge.element(LIST)), &ffi::IID_FRAGMENT).expect("fragment");
    // SAFETY: a live fragment.
    let result = unsafe { (FRAGMENT_METHODS.set_focus)(list) };
    assert_eq!(result, ffi::INVALID_OPERATION, "the list takes no focus");
    release(list);
    let face = query(lend(&bridge.element(FACE)), &ffi::IID_VALUE).expect("value");
    let text: Vec<u16> = "x".encode_utf16().chain([0]).collect();
    // SAFETY: a live value pattern and a NUL-terminated string.
    let result = unsafe { (VALUE_METHODS.set)(face, text.as_ptr()) };
    assert_eq!(
        result,
        ffi::INVALID_OPERATION,
        "an input method is composing"
    );
    release(face);
    let gone = bridge.element(NodeId(99));
    let mut out = Variant::default();
    // SAFETY: a live element and where to write.
    let result = unsafe { (SIMPLE_METHODS.property)(lend(&gone), ffi::NAME, &raw mut out) };
    assert_eq!(result, ffi::NOT_AVAILABLE);
}

fn check_text(bridge: &Arc<Bridge>, field: &Arc<Element>) {
    let api = bridge.api;
    let text = query(lend(field), &ffi::IID_TEXT).expect("a text pattern");
    let (result, document) = get::<This>(text, TEXT_METHODS.document);
    assert_eq!(result, S_OK);
    let cut = |range: This, limit: i32| {
        let mut out = std::ptr::null_mut();
        // SAFETY: a live range and where to write.
        let result = unsafe { (range::METHODS.text)(range, limit, &raw mut out) };
        assert_eq!(result, S_OK);
        take(api, out)
    };
    let whole = |range: This| cut(range, -1);
    assert_eq!(whole(document), "bir iki\nüç");

    // Limits are in UTF-16 units, and cut no character: an emoji takes two.
    let face = query(lend(&bridge.element(FACE)), &ffi::IID_TEXT).expect("a text pattern");
    let (_, all) = get::<This>(face, TEXT_METHODS.document);
    let cuts: Vec<String> = (0..5).map(|limit| cut(all, limit)).collect();
    assert_eq!(cuts, ["", "a", "a", "a😀", "a😀b"]);
    release(all);
    release(face);

    // What is in view: the field shows its first line.
    let (_, visible) = get::<ffi::SafeArray>(text, TEXT_METHODS.visible);
    let mut shown = std::ptr::null_mut::<c_void>();
    // SAFETY: an array of one interface pointer from the bridge; the copy gets a count.
    let result = unsafe { SafeArrayGetElement(visible, &0, (&raw mut shown).cast()) };
    assert_eq!(result, S_OK);
    assert_eq!(whole(shown), "bir iki\n");
    release(shown);

    let (_, word) = get::<This>(document, range::METHODS.clone);
    // SAFETY: a live range; the document's start becomes its end.
    unsafe { (range::METHODS.move_end)(word, 1, document, 0) };
    // SAFETY: a live range.
    assert_eq!(unsafe { (range::METHODS.expand)(word, 2) }, S_OK);
    assert_eq!(whole(word), "bir ");
    let step = |range: This, unit: i32, count: i32| {
        let mut moved = 0;
        // SAFETY: a live range and where to write.
        let result = unsafe { (range::METHODS.step)(range, unit, count, &raw mut moved) };
        assert_eq!(result, S_OK);
        moved
    };
    // Words end only at spaces in this text: the second is the last.
    assert_eq!((step(word, 2, 5), whole(word).as_str()), (1, "iki\nüç"));
    // Going nowhere, or asked to, leaves it as it is.
    assert_eq!((step(word, 2, 1), whole(word).as_str()), (0, "iki\nüç"));
    assert_eq!(
        (step(document, 2, 0), whole(document).as_str()),
        (0, "bir iki\nüç")
    );
    // A format is a word here.
    assert_eq!((step(word, 1, -1), whole(word).as_str()), (-1, "bir "));
    step(word, 2, 1);

    let mut order = 0;
    // SAFETY: two live ranges of the same text.
    unsafe { (range::METHODS.compare_ends)(word, 0, document, 0, &raw mut order) };
    assert_eq!(order, 1, "the word starts after the document");
    // SAFETY: as above.
    unsafe { (range::METHODS.compare)(word, document, &raw mut order) };
    assert_eq!(order, 0);
    let (_, rects) = get::<ffi::SafeArray>(word, range::METHODS.rects);
    assert!(!rects.is_null());
    // Another field's range is not comparable.
    let layout: Arc<dyn TextLayout> = Arc::new(Plain(""));
    let other = ffi::give(TextRange::new(bridge.element(LIST), &layout, 0..0), 0);
    // SAFETY: two live ranges.
    let result = unsafe { (range::METHODS.compare)(word, other, &raw mut order) };
    assert_eq!(result, E_INVALIDARG);

    // The selection, as the tree says.
    let (_, selection) = get::<ffi::SafeArray>(text, TEXT_METHODS.selection);
    assert!(!selection.is_null());

    // Text typed before a range moves it along.
    bridge.set_tree(tree("sıfır bir iki\nüç"));
    assert_eq!(whole(word), "iki\nüç");
    assert_eq!(whole(document), "sıfır bir iki\nüç");

    for range in [document, word, other, text] {
        release(range);
    }
    for array in [rects, selection, visible] {
        // SAFETY: arrays the bridge gave, which no one else has; this releases what they hold.
        assert_eq!(unsafe { (api.free_array)(array) }, S_OK);
    }
}

#[test]
fn ui_automation_reads_the_tree_and_asks_the_window() {
    let mut probe = window::run(WindowOptions::default(), Probe::default()).expect("run");
    drop(probe.gone.take());
    if let Some(asker) = probe.asker.take() {
        asker.join().expect("the checks pass");
    }
    assert_eq!(
        probe.asked,
        [
            access::Event::Activated,
            access::Event::Action(FIRST, Action::Focus),
            access::Event::Action(FIELD, Action::SetText("yeni".into())),
            access::Event::Action(CHOICE, Action::Press),
        ]
    );
    let bridge = probe.bridge.expect("a bridge");
    // The window is gone: nothing is there any more.
    let field = bridge.element(FIELD);
    let mut out = Variant::default();
    // SAFETY: a live element and where to write.
    let result = unsafe { (SIMPLE_METHODS.property)(lend(&field), ffi::NAME, &raw mut out) };
    assert_eq!(result, ffi::NOT_AVAILABLE);
}
