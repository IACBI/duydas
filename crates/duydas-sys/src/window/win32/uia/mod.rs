//! The bridge to UI Automation, through which Narrator, NVDA and other assistive technology read
//! the window and act on it (ADR 0042).
//!
//! UI Automation calls the objects here from threads of its own. They answer from the last
//! snapshot of the tree, so a busy window keeps no one waiting, and pass what is asked of the
//! window on to its thread.

mod ffi;
mod range;

use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use self::ffi::{
    Api, Bstr, E_FAIL, E_INVALIDARG, Guid, Hresult, INVALID_OPERATION, NOT_AVAILABLE, NOT_ENABLED,
    Object, S_OK, SafeArray, This, UiaPoint, UiaRect, Variant, give, guard, lend, methods, object,
    unknown,
};
use self::range::TextRange;
use super::ffi as win32;
use super::ffi::Handle;
use crate::access::{self, Action, Change, Node, NodeId, Role, Tree};
use crate::window::Rect;

/// Whether a WM_GETOBJECT asks for the window's tree.
pub(super) fn is_wanted(lparam: isize) -> bool {
    // Only the low 32 bits count.
    lparam as i32 == ffi::ROOT_OBJECT_ID
}

/// The window's side of the bridge, which its elements share.
pub(super) struct Bridge {
    api: &'static Api,
    /// 0 once the window is gone.
    hwnd: AtomicIsize,
    tree: Mutex<Arc<Tree>>,
    /// What is asked of the window, until its thread takes it.
    asked: Mutex<Vec<access::Event>>,
    /// Whether the window has keyboard focus in its thread: a node has it only then, and only
    /// while the window is also the one the user works in.
    focused: AtomicBool,
    /// Whether an input method is composing in the window.
    composing: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing panics while holding a lock; recover the plain data if it ever did.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Bridge {
    /// None when the system has no UI Automation.
    pub(super) fn new(hwnd: Handle, focused: bool) -> Option<Arc<Self>> {
        Some(Arc::new(Self {
            api: Api::get()?,
            hwnd: AtomicIsize::new(hwnd),
            tree: Mutex::default(),
            asked: Mutex::default(),
            focused: AtomicBool::new(focused),
            composing: AtomicBool::new(false),
        }))
    }

    /// An input method started or ended a composition in the window.
    pub(super) fn set_composing(&self, composing: bool) {
        // Under the queue's lock: a write is either queued before the composition starts, or
        // refused.
        let _asked = lock(&self.asked);
        self.composing.store(composing, Ordering::Release);
    }

    /// Whether keys go to the window now. Focus in the window's own thread is not enough: a
    /// window in the background keeps that.
    fn has_focus(&self) -> bool {
        let hwnd = self.hwnd.load(Ordering::Acquire);
        // SAFETY: takes nothing.
        let foreground = unsafe { win32::GetForegroundWindow() };
        hwnd != 0 && foreground == hwnd && self.focused.load(Ordering::Acquire)
    }

    /// The window gained or lost keyboard focus.
    pub(super) fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Release);
    }

    /// The answer to a WM_GETOBJECT that asks for the tree.
    pub(super) fn answer(self: &Arc<Self>, wparam: usize, lparam: isize) -> isize {
        let root = self.element(NodeId::WINDOW);
        let hwnd = self.hwnd.load(Ordering::Acquire);
        // SAFETY: the window is live and the root too, which the function retains.
        unsafe { (self.api.return_provider)(hwnd, wparam, lparam, lend(&root)) }
    }

    /// The window is being destroyed: UI Automation lets go of it, and whoever still holds an
    /// element learns that it is gone.
    pub(super) fn close(&self) {
        // Under the queue's lock, so that nothing is asked of the window once it is gone.
        let mut asked = lock(&self.asked);
        let hwnd = self.hwnd.swap(0, Ordering::AcqRel);
        asked.clear();
        drop(asked);
        if hwnd != 0 {
            // SAFETY: the window is live; with no object, this only releases the window's.
            unsafe { (self.api.return_provider)(hwnd, 0, 0, ptr::null_mut()) };
        }
    }

    /// What was asked of the window since the last call.
    pub(super) fn take_asked(&self) -> Vec<access::Event> {
        std::mem::take(&mut lock(&self.asked))
    }

    /// Shows this tree from now on, and tells what changed.
    pub(super) fn set_tree(self: &Arc<Self>, tree: Tree) {
        let new = Arc::new(tree);
        let old = std::mem::replace(&mut *lock(&self.tree), Arc::clone(&new));
        // SAFETY: takes nothing.
        if unsafe { (self.api.listening)() } == 0 {
            return;
        }
        for change in access::changes(&old, &new) {
            self.tell(change, &new);
        }
    }

    fn tell(self: &Arc<Self>, change: Change, tree: &Tree) {
        let (Change::Children(id)
        | Change::Name(id)
        | Change::Value(id)
        | Change::Enabled(id)
        | Change::Expanded(id)
        | Change::Selected(id)
        | Change::Checked(id)
        | Change::Text(id)
        | Change::Selection(id)
        | Change::Focus(id)) = change;
        let Some(node) = tree.get(id) else {
            return;
        };
        let element = self.element(id);
        let provider = lend(&element);
        let raise = |event| {
            // SAFETY: the element lives through the call.
            unsafe { (self.api.raise)(provider, event) };
        };
        match change {
            Change::Children(_) => {
                // SAFETY: the element lives through the call; this change names no child.
                unsafe {
                    (self.api.raise_structure)(provider, ffi::CHILDREN_INVALIDATED, ptr::null(), 0)
                };
            }
            Change::Name(_) => self.tell_text(&element, ffi::NAME, &node.name),
            Change::Value(_) => {
                let value = node.value.as_deref().unwrap_or_default();
                self.tell_text(&element, ffi::VALUE_VALUE, value);
            }
            Change::Enabled(_) => {
                let now = Variant::bool(!node.disabled);
                self.tell_property(&element, ffi::IS_ENABLED, now);
            }
            Change::Expanded(_) => {
                let now = Variant::int(i32::from(node.expanded == Some(true)));
                self.tell_property(&element, ffi::EXPAND_STATE, now);
            }
            Change::Selected(_) => raise(ffi::ELEMENT_SELECTED),
            Change::Checked(_) => {
                let now = Variant::int(i32::from(node.checked == Some(true)));
                self.tell_property(&element, ffi::TOGGLE_STATE, now);
            }
            Change::Text(_) => {
                raise(ffi::TEXT_CHANGED);
                // A text input's value is its text.
                if let Some(text) = &node.text {
                    self.tell_text(&element, ffi::VALUE_VALUE, text.layout.text());
                }
            }
            Change::Selection(_) => raise(ffi::TEXT_SELECTION_CHANGED),
            // The system follows focus into the window when it comes back, and asks for the node.
            Change::Focus(_) if self.has_focus() => {
                raise(ffi::FOCUS_CHANGED);
            }
            Change::Focus(_) => {}
        }
    }

    fn tell_property(&self, element: &Arc<Element>, property: i32, now: Variant) {
        // SAFETY: the element and the value live through the call, which copies the value. The
        // old value may be left empty.
        unsafe { (self.api.raise_property)(lend(element), property, Variant::default(), now) };
    }

    fn tell_text(&self, element: &Arc<Element>, property: i32, text: &str) {
        if let Ok(string) = self.api.string(text) {
            self.tell_property(element, property, Variant::bstr(string));
            self.api.free(string);
        }
    }

    /// Has a screen reader say this.
    pub(super) fn announce(self: &Arc<Self>, text: &str) {
        let Some(raise) = self.api.raise_notification else {
            return;
        };
        let Ok(text) = self.api.string(text) else {
            return;
        };
        let Ok(activity) = self.api.string("announcement") else {
            self.api.free(text);
            return;
        };
        let root = self.element(NodeId::WINDOW);
        // SAFETY: the element and the strings live through the call, which copies them.
        unsafe {
            raise(
                lend(&root),
                ffi::NOTIFICATION_OTHER,
                ffi::NOTIFICATION_ALL,
                text,
                activity,
            )
        };
        self.api.free(text);
        self.api.free(activity);
    }

    fn element(self: &Arc<Self>, id: NodeId) -> Arc<Element> {
        Arc::new(Element {
            simple: &SIMPLE_METHODS,
            fragment: &FRAGMENT_METHODS,
            root: &ROOT_METHODS,
            invoke: &INVOKE_METHODS,
            value: &VALUE_METHODS,
            expand: &EXPAND_METHODS,
            selection: &SELECTION_METHODS,
            selection_item: &SELECTION_ITEM_METHODS,
            scroll_item: &SCROLL_ITEM_METHODS,
            text: &TEXT_METHODS,
            toggle: &TOGGLE_METHODS,
            bridge: Arc::clone(self),
            id,
        })
    }

    /// The window, while there is one.
    fn window(&self) -> Result<Handle, Hresult> {
        match self.hwnd.load(Ordering::Acquire) {
            0 => Err(NOT_AVAILABLE),
            hwnd => Ok(hwnd),
        }
    }

    fn tree(&self) -> Result<Arc<Tree>, Hresult> {
        self.window()?;
        Ok(Arc::clone(&lock(&self.tree)))
    }

    /// Where the client area is on the screen.
    fn origin(&self) -> Result<(i32, i32), Hresult> {
        let hwnd = self.window()?;
        // Only the window's own thread is sure to see the screen's real pixels: to another, the
        // system may tell scaled ones.
        // SAFETY: a documented pseudo-handle; returns the previous context, or null.
        let previous =
            unsafe { win32::SetThreadDpiAwarenessContext(win32::DPI_PER_MONITOR_AWARE_V2) };
        let mut origin = win32::Point::default();
        // SAFETY: origin is a live, writable POINT; a window gone by now only fails.
        let found = unsafe { win32::ClientToScreen(hwnd, &raw mut origin) };
        if previous != 0 {
            // SAFETY: the context returned above.
            unsafe { win32::SetThreadDpiAwarenessContext(previous) };
        }
        if found == 0 {
            return Err(NOT_AVAILABLE);
        }
        Ok((origin.x, origin.y))
    }

    /// A rectangle of the client area, on the screen.
    fn on_screen(&self, rect: Rect) -> Result<UiaRect, Hresult> {
        let (x, y) = self.origin()?;
        Ok(UiaRect {
            left: f64::from(rect.x) + f64::from(x),
            top: f64::from(rect.y) + f64::from(y),
            width: f64::from(rect.width),
            height: f64::from(rect.height),
        })
    }

    /// A point of the screen, in the client area.
    fn in_client(&self, x: f64, y: f64) -> Result<(i32, i32), Hresult> {
        let (left, top) = self.origin()?;
        let along = |at: f64, origin: i32| (at - f64::from(origin)).floor() as i32;
        Ok((along(x, left), along(y, top)))
    }
}

/// A node of the tree, for as long as anyone asks about it. The fields for the interfaces come
/// first, in the order of their slots.
#[repr(C)]
struct Element {
    simple: &'static ffi::Simple,
    fragment: &'static ffi::Fragment,
    root: &'static ffi::Root,
    invoke: &'static ffi::Invoke,
    value: &'static ffi::Value,
    expand: &'static ffi::Expand,
    selection: &'static ffi::Selection,
    selection_item: &'static ffi::SelectionItem,
    scroll_item: &'static ffi::ScrollItem,
    text: &'static ffi::Text,
    toggle: &'static ffi::Toggle,
    bridge: Arc<Bridge>,
    id: NodeId,
}

const SIMPLE: usize = 0;
const FRAGMENT: usize = 1;
const ROOT: usize = 2;
const INVOKE: usize = 3;
const VALUE: usize = 4;
const EXPAND: usize = 5;
const SELECTION: usize = 6;
const SELECTION_ITEM: usize = 7;
const SCROLL_ITEM: usize = 8;
const TEXT: usize = 9;
const TOGGLE: usize = 10;

// SAFETY: #[repr(C)], starting with a table for each slot, each made for its own slot below.
unsafe impl Object for Element {
    fn slot(&self, interface: &Guid) -> Option<usize> {
        match *interface {
            ffi::IID_UNKNOWN | ffi::IID_SIMPLE => Some(SIMPLE),
            ffi::IID_FRAGMENT => Some(FRAGMENT),
            ffi::IID_ROOT => (self.id == NodeId::WINDOW).then_some(ROOT),
            ffi::IID_INVOKE => Some(INVOKE),
            ffi::IID_VALUE => Some(VALUE),
            ffi::IID_EXPAND => Some(EXPAND),
            ffi::IID_SELECTION => Some(SELECTION),
            ffi::IID_SELECTION_ITEM => Some(SELECTION_ITEM),
            ffi::IID_SCROLL_ITEM => Some(SCROLL_ITEM),
            ffi::IID_TEXT => Some(TEXT),
            ffi::IID_TOGGLE => Some(TOGGLE),
            _ => None,
        }
    }
}

impl Element {
    /// What `f` finds in the node, if it still is in the tree.
    fn node<T>(&self, f: impl FnOnce(&Node) -> T) -> Result<T, Hresult> {
        let tree = self.bridge.tree()?;
        tree.get(self.id).map(f).ok_or(NOT_AVAILABLE)
    }

    /// Asks the window's thread to do something, without waiting for it. What the window
    /// would not do is refused here, since the caller hears nothing later.
    fn ask(&self, action: Action) -> Result<(), Hresult> {
        let writes = matches!(action, Action::SetText(_) | Action::SetSelection { .. });
        let refusal = self.node(|node| {
            let composing = node.text.as_ref().is_some_and(|text| text.composing);
            if node.disabled {
                Some(NOT_ENABLED)
            } else {
                let refused = match action {
                    // An input method owns the text while it composes.
                    Action::SetText(_) | Action::SetSelection { .. } => composing,
                    Action::Focus => !node.focusable,
                    _ => false,
                };
                refused.then_some(INVALID_OPERATION)
            }
        })?;
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        // Under the lock, the window is either still there, or the queue was cleared for good.
        let mut asked = lock(&self.bridge.asked);
        let hwnd = self.bridge.window()?;
        if writes && self.bridge.composing.load(Ordering::Acquire) {
            return Err(INVALID_OPERATION);
        }
        asked.push(access::Event::Action(self.id, action));
        // The first in the queue posts the wake, and those after it count on that; a wake that
        // fails takes back only what this call put in.
        if asked.len() == 1 {
            // SAFETY: plain values; a window gone by now only fails.
            let posted = unsafe { win32::PostMessageW(hwnd, super::WM_APP_ACCESS, 0, 0) };
            if posted == 0 {
                asked.pop();
                return Err(E_FAIL);
            }
        }
        Ok(())
    }

    /// Another element's interface, or null.
    fn give(&self, id: Option<NodeId>, slot: usize) -> This {
        id.map_or(ptr::null_mut(), |id| give(self.bridge.element(id), slot))
    }

    /// Whether the node does what an interface is for.
    fn supports(tree: &Tree, id: NodeId, node: &Node, slot: usize) -> bool {
        match slot {
            INVOKE => node.role == Role::Button,
            VALUE => matches!(node.role, Role::TextInput | Role::ComboBox),
            EXPAND => node.expanded.is_some(),
            SELECTION => {
                let selectable = |&id| tree.get(id).is_some_and(|node| node.selected.is_some());
                node.role == Role::List && tree.children(id).iter().any(selectable)
            }
            SELECTION_ITEM => node.selected.is_some(),
            SCROLL_ITEM => node.role == Role::ListItem,
            TEXT => node.text.is_some(),
            TOGGLE => node.role == Role::CheckBox,
            _ => false,
        }
    }

    fn property(&self, property: i32) -> Result<Variant, Hresult> {
        let api = self.bridge.api;
        if property == ffi::FRAMEWORK_ID {
            return Ok(Variant::bstr(api.string("Duydas")?));
        }
        // The system tells the rest of the window itself.
        if self.id == NodeId::WINDOW {
            return Ok(Variant::default());
        }
        let tree = self.bridge.tree()?;
        let node = tree.get(self.id).ok_or(NOT_AVAILABLE)?;
        Ok(match property {
            ffi::CONTROL_TYPE => Variant::int(match node.role {
                Role::Window => ffi::WINDOW,
                Role::Text | Role::Heading(_) => ffi::TEXT,
                Role::Image => ffi::IMAGE,
                Role::Button => ffi::BUTTON,
                Role::CheckBox => ffi::CHECK_BOX,
                Role::TextInput => ffi::EDIT,
                Role::ComboBox => ffi::COMBO_BOX,
                Role::List => ffi::LIST,
                Role::ListItem => ffi::LIST_ITEM,
            }),
            ffi::NAME => Variant::bstr(api.string(&node.name)?),
            ffi::HAS_FOCUS => {
                Variant::bool(self.bridge.has_focus() && tree.focus() == Some(self.id))
            }
            ffi::IS_FOCUSABLE => Variant::bool(node.focusable),
            ffi::IS_ENABLED => Variant::bool(!node.disabled),
            ffi::IS_CONTROL | ffi::IS_CONTENT => Variant::bool(true),
            ffi::IS_PASSWORD => Variant::bool(node.protected),
            ffi::IS_OFFSCREEN => Variant::bool(node.offscreen),
            ffi::POSITION_IN_SET => count(node.position.map(|(at, _)| at)),
            ffi::SIZE_OF_SET => count(node.position.map(|(_, of)| of)),
            ffi::HEADING_LEVEL => match node.role {
                Role::Heading(level) => Variant::int(ffi::HEADING_NONE + i32::from(level.min(9))),
                _ => Variant::default(),
            },
            _ => Variant::default(),
        })
    }

    /// The node's text, for the methods of its text ranges.
    fn text(&self) -> Result<access::Text, Hresult> {
        self.node(|node| node.text.clone())?.ok_or(NOT_AVAILABLE)
    }

    fn range(&self, text: &access::Text, range: std::ops::Range<usize>) -> Arc<TextRange> {
        TextRange::new(self.bridge.element(self.id), &text.layout, range)
    }
}

fn count(n: Option<u32>) -> Variant {
    n.and_then(|n| i32::try_from(n).ok())
        .map_or_else(Variant::default, Variant::int)
}

// IRawElementProviderSimple.

static SIMPLE_METHODS: ffi::Simple = ffi::Simple {
    unknown: unknown::<Element, SIMPLE>(),
    options: provider_options,
    pattern: pattern_provider,
    property: property_value,
    host: host_provider,
};

methods! { Element, SIMPLE;
    get provider_options(_this) -> i32 {
        Ok(ffi::SERVER_SIDE_PROVIDER)
    }
    get pattern_provider(this, pattern: i32) -> This {
        let slot = match pattern {
            ffi::INVOKE_PATTERN => INVOKE,
            ffi::VALUE_PATTERN => VALUE,
            ffi::EXPAND_PATTERN => EXPAND,
            ffi::SELECTION_PATTERN => SELECTION,
            ffi::SELECTION_ITEM_PATTERN => SELECTION_ITEM,
            ffi::SCROLL_ITEM_PATTERN => SCROLL_ITEM,
            ffi::TEXT_PATTERN => TEXT,
            ffi::TOGGLE_PATTERN => TOGGLE,
            _ => return Ok(ptr::null_mut()),
        };
        let tree = this.bridge.tree()?;
        let node = tree.get(this.id).ok_or(NOT_AVAILABLE)?;
        let id = Element::supports(&tree, this.id, node, slot).then_some(this.id);
        Ok(this.give(id, slot))
    }
    get property_value(this, property: i32) -> Variant {
        this.property(property)
    }
    get host_provider(this) -> This {
        if this.id != NodeId::WINDOW {
            return Ok(ptr::null_mut());
        }
        let hwnd = this.bridge.window()?;
        let mut host = ptr::null_mut();
        // SAFETY: `host` is where to write the pointer; a window gone by now only fails.
        let result = unsafe { (this.bridge.api.host_provider)(hwnd, &raw mut host) };
        if result < 0 { Err(result) } else { Ok(host) }
    }
}

// IRawElementProviderFragment.

static FRAGMENT_METHODS: ffi::Fragment = ffi::Fragment {
    unknown: unknown::<Element, FRAGMENT>(),
    navigate,
    runtime_id,
    bounds: bounding_rectangle,
    embedded: embedded_roots,
    set_focus,
    root: fragment_root,
};

methods! { Element, FRAGMENT;
    get navigate(this, direction: i32) -> This {
        let tree = this.bridge.tree()?;
        let id = this.id;
        tree.get(id).ok_or(NOT_AVAILABLE)?;
        let to = match direction {
            0 => tree.parent(id),
            1 => tree.sibling(id, 1),
            2 => tree.sibling(id, -1),
            3 => tree.children(id).first().copied(),
            4 => tree.children(id).last().copied(),
            _ => return Err(E_INVALIDARG),
        };
        Ok(this.give(to, FRAGMENT))
    }
    get runtime_id(this) -> SafeArray {
        // The system has an id for the window.
        if this.id == NodeId::WINDOW {
            return Ok(ptr::null_mut());
        }
        let NodeId(id) = this.id;
        let (high, low) = ((id >> 32) as i32, id as i32);
        this.bridge.api.ints(&[ffi::APPEND_RUNTIME_ID, high, low])
    }
    get bounding_rectangle(this) -> UiaRect {
        if this.id == NodeId::WINDOW {
            return Ok(UiaRect::default());
        }
        let bounds = this.node(|node| node.bounds)?;
        this.bridge.on_screen(bounds)
    }
    get embedded_roots(_this) -> SafeArray {
        Ok(ptr::null_mut())
    }
    act set_focus(this) {
        if this.id == NodeId::WINDOW {
            return Ok(());
        }
        this.ask(Action::Focus)
    }
    get fragment_root(this) -> This {
        Ok(this.give(Some(NodeId::WINDOW), ROOT))
    }
}

// IRawElementProviderFragmentRoot.

static ROOT_METHODS: ffi::Root = ffi::Root {
    unknown: unknown::<Element, ROOT>(),
    from_point: element_from_point,
    focus: focused_element,
};

methods! { Element, ROOT;
    get element_from_point(this, x: f64, y: f64) -> This {
        let tree = this.bridge.tree()?;
        let (x, y) = this.bridge.in_client(x, y)?;
        Ok(this.give(Some(tree.hit(x, y)), FRAGMENT))
    }
    get focused_element(this) -> This {
        let focus = this.bridge.tree()?.focus().filter(|_| this.bridge.has_focus());
        Ok(this.give(focus, FRAGMENT))
    }
}

// IInvokeProvider.

static INVOKE_METHODS: ffi::Invoke = ffi::Invoke {
    unknown: unknown::<Element, INVOKE>(),
    invoke,
};

methods! { Element, INVOKE;
    act invoke(this) {
        this.ask(Action::Press)
    }
}

// IValueProvider.

static VALUE_METHODS: ffi::Value = ffi::Value {
    unknown: unknown::<Element, VALUE>(),
    set: set_value,
    get: value,
    read_only: value_is_read_only,
};

methods! { Element, VALUE;
    act set_value(this, text: *const u16) {
        if this.node(|node| node.role)? != Role::TextInput {
            return Err(INVALID_OPERATION);
        }
        // SAFETY: COM passes a NUL-terminated string, or null by mistake.
        this.ask(Action::SetText(unsafe { read_wide(text) }))
    }
    get value(this) -> Bstr {
        let value = this.node(|node| match &node.text {
            Some(text) => text.layout.text().to_owned(),
            None => node.value.clone().unwrap_or_default(),
        })?;
        this.bridge.api.string(&value)
    }
    get value_is_read_only(this) -> i32 {
        this.node(|node| i32::from(node.role != Role::TextInput || node.disabled))
    }
}

/// The text at a pointer.
///
/// # Safety
/// `text` must be a NUL-terminated string or null.
unsafe fn read_wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: NUL-terminated, as the caller says.
    let length = usize::try_from(unsafe { ffi::lstrlenW(text) }).unwrap_or(0);
    // SAFETY: the string is that long.
    String::from_utf16_lossy(unsafe { slice::from_raw_parts(text, length) })
}

// IExpandCollapseProvider.

static EXPAND_METHODS: ffi::Expand = ffi::Expand {
    unknown: unknown::<Element, EXPAND>(),
    expand,
    collapse,
    state: expand_state,
};

methods! { Element, EXPAND;
    act expand(this) {
        this.ask(Action::Expand)
    }
    act collapse(this) {
        this.ask(Action::Collapse)
    }
    get expand_state(this) -> i32 {
        this.node(|node| i32::from(node.expanded == Some(true)))
    }
}

// ISelectionProvider.

static SELECTION_METHODS: ffi::Selection = ffi::Selection {
    unknown: unknown::<Element, SELECTION>(),
    get: selected_elements,
    multiple: selects_several,
    required: needs_a_selection,
};

methods! { Element, SELECTION;
    get selected_elements(this) -> SafeArray {
        let tree = this.bridge.tree()?;
        let selected = |&&id: &&NodeId| tree.get(id).is_some_and(|n| n.selected == Some(true));
        let elements: Vec<_> = tree
            .children(this.id)
            .iter()
            .filter(selected)
            .map(|&id| this.bridge.element(id))
            .collect();
        this.bridge.api.objects(&elements)
    }
    get selects_several(_this) -> i32 {
        Ok(0)
    }
    get needs_a_selection(_this) -> i32 {
        Ok(0)
    }
}

// ISelectionItemProvider.

static SELECTION_ITEM_METHODS: ffi::SelectionItem = ffi::SelectionItem {
    unknown: unknown::<Element, SELECTION_ITEM>(),
    select: select_item,
    add: add_item,
    remove: remove_item,
    selected: item_is_selected,
    container: item_container,
};

methods! { Element, SELECTION_ITEM;
    act select_item(this) {
        this.ask(Action::Select)
    }
    act add_item(this) {
        // Fine for the one option that can be selected, if it is.
        match this.node(|node| node.selected)? {
            Some(true) => Ok(()),
            _ => Err(INVALID_OPERATION),
        }
    }
    act remove_item(this) {
        match this.node(|node| node.selected)? {
            Some(true) => Err(INVALID_OPERATION),
            _ => Ok(()),
        }
    }
    get item_is_selected(this) -> i32 {
        this.node(|node| i32::from(node.selected == Some(true)))
    }
    get item_container(this) -> This {
        Ok(this.give(this.bridge.tree()?.parent(this.id), SIMPLE))
    }
}

// IToggleProvider.

static TOGGLE_METHODS: ffi::Toggle = ffi::Toggle {
    unknown: unknown::<Element, TOGGLE>(),
    toggle,
    state: toggle_state,
};

methods! { Element, TOGGLE;
    act toggle(this) {
        this.ask(Action::Press)
    }
    get toggle_state(this) -> i32 {
        this.node(|node| i32::from(node.checked == Some(true)))
    }
}

// IScrollItemProvider.

static SCROLL_ITEM_METHODS: ffi::ScrollItem = ffi::ScrollItem {
    unknown: unknown::<Element, SCROLL_ITEM>(),
    scroll: scroll_into_view,
};

methods! { Element, SCROLL_ITEM;
    act scroll_into_view(this) {
        this.ask(Action::Reveal)
    }
}

// ITextProvider.

static TEXT_METHODS: ffi::Text = ffi::Text {
    unknown: unknown::<Element, TEXT>(),
    selection: text_selection,
    visible: visible_ranges,
    from_child: range_from_child,
    from_point: range_from_point,
    document: document_range,
    supported: supported_selection,
};

methods! { Element, TEXT;
    get text_selection(this) -> SafeArray {
        let text = this.text()?;
        this.bridge.api.objects(&[this.range(&text, text.selection())])
    }
    get visible_ranges(this) -> SafeArray {
        let (text, bounds) = this.node(|node| (node.text.clone(), node.bounds))?;
        let text = text.ok_or(NOT_AVAILABLE)?;
        let range = access::visible(&*text.layout, bounds);
        this.bridge.api.objects(&[this.range(&text, range)])
    }
    get range_from_child(_this, _child: This) -> This {
        // The text has no elements inside.
        Err(E_INVALIDARG)
    }
    get range_from_point(this, point: UiaPoint) -> This {
        let (x, y) = this.bridge.in_client(point.x, point.y)?;
        let text = this.text()?;
        let at = text.layout.offset_at(x, y);
        Ok(give(this.range(&text, at..at), 0))
    }
    get document_range(this) -> This {
        let text = this.text()?;
        let end = text.layout.text().len();
        Ok(give(this.range(&text, 0..end), 0))
    }
    get supported_selection(_this) -> i32 {
        Ok(ffi::SELECTS_ONE_RANGE)
    }
}

#[cfg(test)]
mod tests;
