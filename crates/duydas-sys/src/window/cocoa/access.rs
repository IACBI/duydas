//! The bridge to VoiceOver and other NSAccessibility clients (ADR 0042).
//!
//! Each node but the window is an object of a class of ours under `NSAccessibilityElement`,
//! made when a client first asks for it and kept while the node is there, so that a client
//! holding one keeps the same node. The view stands for the window. AppKit asks on the main
//! thread, where the tree is, so every answer reads the tree as it is now; what a client asks
//! the window to do is queued as an event, like input. Text offsets are bytes in the tree and
//! UTF-16 units here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::ops::Range;
use std::ptr;

use super::super::{Event, Rect};
use super::appkit::*;
use super::view::{b, cstr, implement, text_of};
use super::{Inner, with};
use crate::access::{
    self, Action, Change, Node, NodeId, Role, Tree, byte, character, line_of, line_range, units,
};
use crate::objc::*;

classes! {
    Element = c"DuydasAccessibilityElement";
    NSAccessibilityElement = c"NSAccessibilityElement";
}

initializers!(Element {
    new = c"init"();
});

initializers!(NSAttributedString {
    with_string = c"initWithString:"(string: &NSString);
});

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    fn NSAccessibilityPostNotification(element: RawId, notification: RawId);
    fn NSAccessibilityPostNotificationWithUserInfo(
        element: RawId,
        notification: RawId,
        info: RawId,
    );
    fn NSAccessibilityUnignoredAncestor(element: RawId) -> RawId;
}

const YES: RawBool = 1;
const NO: RawBool = 0;

/// `NSAccessibilityPriorityMedium`: said after what is being said.
const PRIORITY_MEDIUM: usize = 50;

/// What the window keeps for its clients.
#[derive(Debug, Default)]
pub(super) struct Bridge {
    /// A client asked: the handler gives a tree whenever it changes.
    active: Cell<bool>,
    tree: RefCell<Tree>,
    /// The objects that stand for nodes.
    elements: RefCell<HashMap<NodeId, Element>>,
    /// The node each object stands for, by its address.
    nodes: RefCell<HashMap<usize, NodeId>>,
}

type Getter = extern "C" fn(RawId, RawSel) -> RawId;
type Question = extern "C" fn(RawId, RawSel) -> RawBool;
type Count = extern "C" fn(RawId, RawSel) -> isize;
type Span = extern "C" fn(RawId, RawSel) -> NSRange;

/// Makes the class of the objects that stand for nodes.
pub(super) fn register_class() {
    let Some(class) = ClassBuilder::new::<Element, NSAccessibilityElement>() else {
        return;
    };
    implement!(class:
        c"isAccessibilityElement" = is_element as Question, cstr!(b!(), "@:");
        c"accessibilityNotifiesWhenDestroyed" = notifies as Question, cstr!(b!(), "@:");
        c"isAccessibilitySelectorAllowed:" =
            is_allowed as extern "C" fn(RawId, RawSel, RawSel) -> RawBool,
            cstr!(b!(), "@::");
        c"accessibilityRole" = role as Getter, c"@@:";
        c"accessibilitySubrole" = subrole as Getter, c"@@:";
        c"accessibilityLabel" = label as Getter, c"@@:";
        c"accessibilityValue" = value as Getter, c"@@:";
        c"accessibilityParent" = parent as Getter, c"@@:";
        c"accessibilityChildren" = children as Getter, c"@@:";
        c"accessibilityWindow" = window as Getter, c"@@:";
        c"accessibilityTopLevelUIElement" = window as Getter, c"@@:";
        c"accessibilityFrame" = frame as extern "C" fn(RawId, RawSel) -> NSRect,
            c"{CGRect={CGPoint=dd}{CGSize=dd}}@:";
        c"isAccessibilityEnabled" = is_enabled as Question, cstr!(b!(), "@:");
        c"isAccessibilityFocused" = is_focused as Question, cstr!(b!(), "@:");
        c"isAccessibilityExpanded" = is_expanded as Question, cstr!(b!(), "@:");
        c"isAccessibilitySelected" = is_selected as Question, cstr!(b!(), "@:");
        c"setAccessibilityFocused:" = set_focused as extern "C" fn(RawId, RawSel, RawBool),
            cstr!("v@:", b!());
        c"setAccessibilitySelected:" = set_selected as extern "C" fn(RawId, RawSel, RawBool),
            cstr!("v@:", b!());
        c"accessibilityPerformPress" = press as Question, cstr!(b!(), "@:");
        c"accessibilityPerformShowMenu" = show_menu as Question, cstr!(b!(), "@:");
        c"setAccessibilityValue:" = set_value as extern "C" fn(RawId, RawSel, RawId), c"v@:@";
        c"accessibilityNumberOfCharacters" = character_count as Count, c"q@:";
        c"accessibilitySelectedTextRange" = selected_range as Span, c"{_NSRange=QQ}@:";
        c"setAccessibilitySelectedTextRange:" =
            set_selected_range as extern "C" fn(RawId, RawSel, NSRange),
            c"v@:{_NSRange=QQ}";
        c"accessibilitySelectedText" = selected_text as Getter, c"@@:";
        c"accessibilityVisibleCharacterRange" = visible_range as Span, c"{_NSRange=QQ}@:";
        c"accessibilityInsertionPointLineNumber" = caret_line as Count, c"q@:";
        c"accessibilityLineForIndex:" =
            line_for_index as extern "C" fn(RawId, RawSel, isize) -> isize,
            c"q@:q";
        c"accessibilityRangeForLine:" =
            range_for_line as extern "C" fn(RawId, RawSel, isize) -> NSRange,
            c"{_NSRange=QQ}@:q";
        c"accessibilityRangeForIndex:" =
            range_for_index as extern "C" fn(RawId, RawSel, isize) -> NSRange,
            c"{_NSRange=QQ}@:q";
        c"accessibilityStyleRangeForIndex:" =
            style_range as extern "C" fn(RawId, RawSel, isize) -> NSRange,
            c"{_NSRange=QQ}@:q";
        c"accessibilityRangeForPosition:" =
            range_for_position as extern "C" fn(RawId, RawSel, NSPoint) -> NSRange,
            c"{_NSRange=QQ}@:{CGPoint=dd}";
        c"accessibilityStringForRange:" =
            string_for_range as extern "C" fn(RawId, RawSel, NSRange) -> RawId,
            c"@@:{_NSRange=QQ}";
        c"accessibilityAttributedStringForRange:" =
            attributed_string_for_range as extern "C" fn(RawId, RawSel, NSRange) -> RawId,
            c"@@:{_NSRange=QQ}";
        c"accessibilityFrameForRange:" =
            frame_for_range as extern "C" fn(RawId, RawSel, NSRange) -> NSRect,
            c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{_NSRange=QQ}";
    );
    class.register();
}

/// Adds to the view what makes it stand for the window.
pub(super) fn add_view_methods(class: &ClassBuilder) {
    implement!(class:
        c"accessibilityChildren" = view_children as Getter, c"@@:";
        c"accessibilityHitTest:" = view_hit as extern "C" fn(RawId, RawSel, NSPoint) -> RawId,
            c"@@:{CGPoint=dd}";
        c"accessibilityFocusedUIElement" = view_focused as Getter, c"@@:";
    );
}

impl Inner {
    /// A client asked for the tree. The first time, the handler hears of it and gives one
    /// before the answer goes back, unless it runs already, further up the stack.
    fn activate(&self) {
        if !self.access.active.replace(true) {
            self.push(Event::Access(access::Event::Activated));
            self.pump();
        }
    }

    pub(super) fn set_access_tree(&self, tree: Tree) {
        let old = self.access.tree.replace(tree);
        if !self.access.active.get() {
            return;
        }
        let (changes, gone) = {
            let tree = self.access.tree.borrow();
            let mut elements = self.access.elements.borrow_mut();
            let ids: Vec<NodeId> = elements
                .keys()
                .copied()
                .filter(|&id| tree.get(id).is_none())
                .collect();
            let gone: Vec<Element> = ids.iter().filter_map(|id| elements.remove(id)).collect();
            let mut nodes = self.access.nodes.borrow_mut();
            for element in &gone {
                nodes.remove(&address(element));
            }
            (access::changes(&old, &tree), gone)
        };
        // Told with nothing borrowed: a client may ask back at once.
        for element in &gone {
            post(element.id().as_ptr(), "AXUIElementDestroyed");
        }
        drop(gone);
        let key = self.window.is_key();
        for change in changes {
            self.tell(change, key);
        }
    }

    fn tell(&self, change: Change, key: bool) {
        let made = |id: NodeId| {
            if id == NodeId::WINDOW {
                Some(self.window.id().as_ptr())
            } else {
                self.access
                    .elements
                    .borrow()
                    .get(&id)
                    .map(|element| element.id().as_ptr())
            }
        };
        let (target, name) = match change {
            Change::Children(id) => (made(id), "AXLayoutChanged"),
            Change::Name(id) => (made(id), "AXTitleChanged"),
            Change::Value(id) | Change::Text(id) | Change::Checked(id) => {
                (made(id), "AXValueChanged")
            }
            Change::Selection(id) => (made(id), "AXSelectedTextChanged"),
            Change::Selected(id) => {
                let parent = self.access.tree.borrow().parent(id);
                (parent.and_then(made), "AXSelectedChildrenChanged")
            }
            Change::Expanded(id) => {
                let menu = {
                    let tree = self.access.tree.borrow();
                    let open = tree.get(id).is_some_and(|node| node.expanded == Some(true));
                    let menu =
                        tree.children(id).iter().copied().find(|&child| {
                            tree.get(child).is_some_and(|node| node.role == Role::List)
                        });
                    menu.filter(|_| open)
                };
                match menu {
                    Some(menu) => (self.element(menu), "AXMenuOpened"),
                    None => (made(id), "AXMenuClosed"),
                }
            }
            // A client hears of focus even on a node it has not seen yet.
            Change::Focus(id) if key => (self.element(id), "AXFocusedUIElementChanged"),
            Change::Focus(_) | Change::Enabled(_) => return,
        };
        if let Some(target) = target {
            post(target, name);
        }
    }

    pub(super) fn announce(&self, text: &str) {
        if !self.access.active.get() {
            return;
        }
        let info = NSMutableDictionary::new();
        info.set_string(&NSString::new(text), &NSString::new("AXAnnouncementKey"));
        info.set(
            &NSNumber::from_usize(PRIORITY_MEDIUM),
            &NSString::new("AXPriorityKey"),
        );
        let name = NSString::new("AXAnnouncementRequested");
        // SAFETY: live objects, which the function does not keep beyond what it retains.
        unsafe {
            NSAccessibilityPostNotificationWithUserInfo(
                self.app.id().as_ptr(),
                name.id().as_ptr(),
                info.id().as_ptr(),
            );
        }
    }

    /// The window is going: its objects stand for nothing from now on.
    pub(super) fn close_access(&self) {
        self.access.active.set(false);
        self.access.nodes.borrow_mut().clear();
        self.access.tree.replace(Tree::new());
        let elements = std::mem::take(&mut *self.access.elements.borrow_mut());
        // Told with nothing borrowed, while the objects are still ours.
        for element in elements.values() {
            post(element.id().as_ptr(), "AXUIElementDestroyed");
        }
    }

    /// The object that stands for a node, made the first time; the view for the window.
    fn element(&self, id: NodeId) -> Option<RawId> {
        if id == NodeId::WINDOW {
            return Some(self.view.id().as_ptr());
        }
        self.access.tree.borrow().get(id)?;
        let mut elements = self.access.elements.borrow_mut();
        let element = elements.entry(id).or_insert_with(|| {
            let element = Element::new();
            self.access.nodes.borrow_mut().insert(address(&element), id);
            element
        });
        Some(element.id().as_ptr())
    }

    /// The objects of a node's children, in an array for the pool, or null without any.
    fn children_of(&self, id: NodeId) -> RawId {
        let children = self.access.tree.borrow().children(id).to_vec();
        if children.is_empty() {
            return ptr::null_mut();
        }
        let objects: Vec<RawId> = children
            .into_iter()
            .filter_map(|id| self.element(id))
            .collect();
        let args = (objects.as_ptr(), objects.len());
        // SAFETY: as many live objects as the count says, which the array retains; the class
        // method returns one the pool holds.
        unsafe { args.send(class::<NSArray>(), sel!(c"arrayWithObjects:count:")) }
    }

    /// A rectangle of the client area, in physical pixels, on the screen.
    fn client_to_screen(&self, rect: Rect) -> NSRect {
        let scale = self.scale.get();
        let rect = NSRect {
            origin: NSPoint {
                x: f64::from(rect.x) / scale,
                y: f64::from(rect.y) / scale,
            },
            size: NSSize {
                width: f64::from(rect.width) / scale,
                height: f64::from(rect.height) / scale,
            },
        };
        self.window
            .rect_to_screen(self.view.rect_to_window(rect, None))
    }

    /// A point on the screen, in physical pixels of the client area.
    fn screen_to_client(&self, point: NSPoint) -> (i32, i32) {
        let rect = NSRect {
            origin: point,
            size: NSSize::default(),
        };
        let point = self
            .view
            .point_from(self.window.rect_from_screen(rect).origin, None);
        let scale = self.scale.get();
        (
            (point.x * scale).floor() as i32,
            (point.y * scale).floor() as i32,
        )
    }

    /// Queues what a client asks of a node, unless the node would not do it: AppKit tells the
    /// client nothing either way.
    fn ask(&self, id: NodeId, node: &Node, action: Action) -> bool {
        let composing =
            self.text.composing() || node.text.as_ref().is_some_and(|text| text.composing);
        let refused = node.disabled
            || match action {
                // An input method owns the text while it composes.
                Action::SetText(_) | Action::SetSelection { .. } => composing,
                Action::Focus => !node.focusable,
                _ => false,
            };
        if !refused {
            self.type_accent();
            self.push(Event::Access(access::Event::Action(id, action)));
        }
        !refused
    }
}

fn address(element: &Element) -> usize {
    element.id().as_ptr() as usize
}

fn post(target: RawId, name: &str) {
    let name = NSString::new(name);
    // SAFETY: a live object and a string, which the function does not keep beyond what it
    // retains.
    unsafe { NSAccessibilityPostNotification(target, name.id().as_ptr()) };
}

/// Hands AppKit an object it does not own: the pool releases it.
fn give<T: Object>(object: T) -> RawId {
    let raw = object.id().as_ptr();
    // The reference goes to the pool instead.
    std::mem::forget(object);
    // SAFETY: a live object with a reference of ours, which `autorelease` hands to the pool.
    unsafe { ().send(raw, sel!(c"autorelease")) }
}

fn string(text: &str) -> RawId {
    give(NSString::new(text))
}

/// Runs `f` with the window and the node an object stands for, while both are there.
fn with_node<R>(this: RawId, f: impl FnOnce(&Inner, NodeId, &Node) -> R) -> Option<R> {
    with(|inner| {
        let id = inner.access.nodes.borrow().get(&(this as usize)).copied()?;
        let tree = inner.access.tree.borrow();
        let node = tree.get(id)?;
        Some(f(inner, id, node))
    })
    .flatten()
}

/// Runs `f` with the text of the field an object stands for.
fn with_text<R>(this: RawId, f: impl FnOnce(&Inner, &Node, &access::Text) -> R) -> Option<R> {
    with_node(this, |inner, _, node| {
        node.text.as_ref().map(|text| f(inner, node, text))
    })
    .flatten()
}

/// Whether a list is the menu of a combo box, or an item is in one.
fn in_menu(tree: &Tree, id: NodeId) -> bool {
    let is_menu = |id: NodeId| {
        tree.get(id).is_some_and(|node| node.role == Role::List)
            && tree
                .parent(id)
                .and_then(|parent| tree.get(parent))
                .is_some_and(|parent| parent.role == Role::ComboBox)
    };
    is_menu(id) || tree.parent(id).is_some_and(is_menu)
}

fn role_name(tree: &Tree, id: NodeId, node: &Node) -> &'static str {
    match node.role {
        Role::Window => "AXGroup",
        Role::Text => "AXStaticText",
        Role::Heading(_) => "AXHeading",
        Role::Image => "AXImage",
        Role::Button => "AXButton",
        Role::CheckBox => "AXCheckBox",
        Role::TextInput if node.protected => "AXTextField",
        Role::TextInput => "AXTextArea",
        Role::ComboBox => "AXPopUpButton",
        Role::List if in_menu(tree, id) => "AXMenu",
        Role::List => "AXList",
        Role::ListItem if in_menu(tree, id) => "AXMenuItem",
        Role::ListItem => "AXGroup",
    }
}

// The view

/// Runs `f` with the window a view is the view of, once a client has its tree: a view kept
/// from an earlier window answers for none.
fn with_view<R>(this: RawId, f: impl FnOnce(&Inner) -> R) -> Option<R> {
    with(|inner| {
        (inner.view.id().as_ptr() == this).then(|| {
            inner.activate();
            f(inner)
        })
    })
    .flatten()
}

extern "C" fn view_children(this: RawId, _: RawSel) -> RawId {
    with_view(this, |inner| inner.children_of(NodeId::WINDOW)).unwrap_or(ptr::null_mut())
}

extern "C" fn view_hit(this: RawId, _: RawSel, point: NSPoint) -> RawId {
    let hit = with_view(this, |inner| {
        let (x, y) = inner.screen_to_client(point);
        let id = inner.access.tree.borrow().hit(x, y);
        (id != NodeId::WINDOW).then(|| inner.element(id)).flatten()
    });
    // SAFETY: the view is live; the function returns it or an ancestor.
    hit.flatten()
        .unwrap_or_else(|| unsafe { NSAccessibilityUnignoredAncestor(this) })
}

extern "C" fn view_focused(this: RawId, _: RawSel) -> RawId {
    let focused = with_view(this, |inner| {
        let focus = inner.access.tree.borrow().focus();
        focus
            .filter(|_| inner.window.is_key())
            .and_then(|id| inner.element(id))
    });
    // SAFETY: the view is live; the function returns it or an ancestor.
    focused
        .flatten()
        .unwrap_or_else(|| unsafe { NSAccessibilityUnignoredAncestor(this) })
}

// What a node is

/// Each object says when its node goes, and when the window does.
extern "C" fn notifies(_: RawId, _: RawSel) -> RawBool {
    YES
}

extern "C" fn is_element(this: RawId, _: RawSel) -> RawBool {
    with_node(this, |_, _, _| YES).unwrap_or(NO)
}

/// Text attributes only for text, and each action only where a node does it.
extern "C" fn is_allowed(this: RawId, _: RawSel, selector: RawSel) -> RawBool {
    let text_only = [
        sel!(c"accessibilityNumberOfCharacters"),
        sel!(c"accessibilitySelectedTextRange"),
        sel!(c"setAccessibilitySelectedTextRange:"),
        sel!(c"accessibilitySelectedText"),
        sel!(c"accessibilityVisibleCharacterRange"),
        sel!(c"accessibilityInsertionPointLineNumber"),
        sel!(c"accessibilityLineForIndex:"),
        sel!(c"accessibilityRangeForLine:"),
        sel!(c"accessibilityRangeForIndex:"),
        sel!(c"accessibilityStyleRangeForIndex:"),
        sel!(c"accessibilityRangeForPosition:"),
        sel!(c"accessibilityStringForRange:"),
        sel!(c"accessibilityAttributedStringForRange:"),
        sel!(c"accessibilityFrameForRange:"),
        sel!(c"setAccessibilityValue:"),
    ];
    let allowed = with(|inner| {
        let id = inner.access.nodes.borrow().get(&(this as usize)).copied()?;
        let tree = inner.access.tree.borrow();
        let node = tree.get(id)?;
        let pressable = match node.role {
            Role::Button | Role::CheckBox | Role::ComboBox => true,
            Role::ListItem => in_menu(&tree, id),
            _ => false,
        };
        Some(if text_only.contains(&selector) {
            node.text.is_some()
        } else if selector == sel!(c"accessibilityPerformPress") {
            pressable
        } else if selector == sel!(c"accessibilityPerformShowMenu") {
            node.role == Role::ComboBox
        } else if selector == sel!(c"isAccessibilityExpanded") {
            node.expanded.is_some()
        } else if selector == sel!(c"isAccessibilitySelected")
            || selector == sel!(c"setAccessibilitySelected:")
        {
            node.selected.is_some()
        } else if selector == sel!(c"setAccessibilityFocused:") {
            node.focusable
        } else {
            true
        })
    });
    allowed.flatten().map_or(NO, RawBool::from)
}

extern "C" fn role(this: RawId, _: RawSel) -> RawId {
    let name = with(|inner| {
        let id = inner.access.nodes.borrow().get(&(this as usize)).copied()?;
        let tree = inner.access.tree.borrow();
        Some(role_name(&tree, id, tree.get(id)?))
    });
    name.flatten().map_or(ptr::null_mut(), string)
}

extern "C" fn subrole(this: RawId, _: RawSel) -> RawId {
    let is_protected = with_node(this, |_, _, node| node.protected).unwrap_or(false);
    if is_protected {
        string("AXSecureTextField")
    } else {
        ptr::null_mut()
    }
}

extern "C" fn label(this: RawId, _: RawSel) -> RawId {
    // Plain text says itself as its value.
    with_node(this, |_, _, node| {
        (node.role != Role::Text && !node.name.is_empty()).then(|| string(&node.name))
    })
    .flatten()
    .unwrap_or(ptr::null_mut())
}

extern "C" fn value(this: RawId, _: RawSel) -> RawId {
    with_node(this, |_, _, node| match node.role {
        Role::Text => Some(string(&node.name)),
        Role::Heading(level) => Some(give(NSNumber::from_usize(usize::from(level)))),
        Role::CheckBox => {
            let is_on = node.checked == Some(true);
            Some(give(NSNumber::from_usize(usize::from(is_on))))
        }
        Role::TextInput => node.text.as_ref().map(|text| string(text.layout.text())),
        Role::ComboBox => node.value.as_deref().map(string),
        _ => None,
    })
    .flatten()
    .unwrap_or(ptr::null_mut())
}

extern "C" fn parent(this: RawId, _: RawSel) -> RawId {
    with_node(this, |inner, id, _| {
        let parent = inner.access.tree.borrow().parent(id)?;
        if parent == NodeId::WINDOW {
            // SAFETY: the view is live; the function returns it or an ancestor.
            Some(unsafe { NSAccessibilityUnignoredAncestor(inner.view.id().as_ptr()) })
        } else {
            inner.element(parent)
        }
    })
    .flatten()
    .unwrap_or(ptr::null_mut())
}

extern "C" fn children(this: RawId, _: RawSel) -> RawId {
    with_node(this, |inner, id, _| inner.children_of(id)).unwrap_or(ptr::null_mut())
}

extern "C" fn window(this: RawId, _: RawSel) -> RawId {
    with_node(this, |inner, _, _| inner.window.id().as_ptr()).unwrap_or(ptr::null_mut())
}

extern "C" fn frame(this: RawId, _: RawSel) -> NSRect {
    with_node(this, |inner, _, node| inner.client_to_screen(node.bounds)).unwrap_or_default()
}

extern "C" fn is_enabled(this: RawId, _: RawSel) -> RawBool {
    with_node(this, |_, _, node| RawBool::from(!node.disabled)).unwrap_or(NO)
}

/// Only while the window is the key window: one in the background keeps its focus to itself.
extern "C" fn is_focused(this: RawId, _: RawSel) -> RawBool {
    let focused = with_node(this, |inner, id, _| {
        inner.window.is_key() && inner.access.tree.borrow().focus() == Some(id)
    });
    focused.map_or(NO, RawBool::from)
}

extern "C" fn is_expanded(this: RawId, _: RawSel) -> RawBool {
    with_node(this, |_, _, node| {
        RawBool::from(node.expanded == Some(true))
    })
    .unwrap_or(NO)
}

extern "C" fn is_selected(this: RawId, _: RawSel) -> RawBool {
    with_node(this, |_, _, node| {
        RawBool::from(node.selected == Some(true))
    })
    .unwrap_or(NO)
}

// What a client asks

extern "C" fn set_focused(this: RawId, _: RawSel, focused: RawBool) {
    if focused != NO {
        with_node(this, |inner, id, node| inner.ask(id, node, Action::Focus));
    }
}

extern "C" fn set_selected(this: RawId, _: RawSel, selected: RawBool) {
    if selected != NO {
        with_node(this, |inner, id, node| inner.ask(id, node, Action::Select));
    }
}

extern "C" fn press(this: RawId, _: RawSel) -> RawBool {
    let done = with_node(this, |inner, id, node| {
        // An option is pressed by choosing it.
        let action = if node.selected.is_some() {
            Action::Select
        } else {
            Action::Press
        };
        inner.ask(id, node, action)
    });
    done.map_or(NO, RawBool::from)
}

extern "C" fn show_menu(this: RawId, _: RawSel) -> RawBool {
    let done = with_node(this, |inner, id, node| inner.ask(id, node, Action::Expand));
    done.map_or(NO, RawBool::from)
}

extern "C" fn set_value(this: RawId, _: RawSel, value: RawId) {
    // Anything but a string, null included, writes nothing rather than empty the field.
    let Some(text) = string_value(value) else {
        return;
    };
    with_node(this, |inner, id, node| {
        if node.text.is_some() {
            inner.ask(id, node, Action::SetText(text));
        }
    });
}

extern "C" fn set_selected_range(this: RawId, _: RawSel, range: NSRange) {
    with_node(this, |inner, id, node| {
        let Some(text) = &node.text else {
            return;
        };
        let shown = text.layout.text();
        // A range beyond the text, or `NSNotFound`, selects nothing.
        let end = range.location.checked_add(range.length);
        if end.is_none_or(|end| end > units(shown, shown.len())) {
            return;
        }
        let range = bytes(shown, range);
        let action = Action::SetSelection {
            anchor: range.start,
            focus: range.end,
        };
        inner.ask(id, node, action);
    });
}

// Text

/// The text of a string or an attributed string, or none for anything else.
fn string_value(raw: RawId) -> Option<String> {
    // SAFETY: AppKit passes a live object, or null.
    let id = unsafe { Id::retain(raw) }?;
    (is_kind_of::<NSString>(&id) || is_kind_of::<NSAttributedString>(&id)).then(|| text_of(raw))
}

/// A UTF-16 range in bytes, within the text.
fn bytes(text: &str, range: NSRange) -> Range<usize> {
    let start = byte(text, range.location);
    let end = byte(text, range.location.saturating_add(range.length)).max(start);
    start..end
}

/// A byte range in UTF-16 units.
fn span(text: &str, range: Range<usize>) -> NSRange {
    let location = units(text, range.start);
    NSRange {
        location,
        length: units(text, range.end).saturating_sub(location),
    }
}

extern "C" fn character_count(this: RawId, _: RawSel) -> isize {
    with_text(this, |_, _, text| {
        let shown = text.layout.text();
        isize::try_from(units(shown, shown.len())).unwrap_or(isize::MAX)
    })
    .unwrap_or(0)
}

extern "C" fn selected_range(this: RawId, _: RawSel) -> NSRange {
    with_text(this, |_, _, text| {
        span(text.layout.text(), text.selection())
    })
    .unwrap_or(NSRange::NONE)
}

extern "C" fn selected_text(this: RawId, _: RawSel) -> RawId {
    with_text(this, |_, _, text| {
        let shown = text.layout.text();
        let range = text.selection();
        shown.get(range).map(string)
    })
    .flatten()
    .unwrap_or(ptr::null_mut())
}

extern "C" fn visible_range(this: RawId, _: RawSel) -> NSRange {
    with_text(this, |_, node, text| {
        let range = access::visible(&*text.layout, node.bounds);
        span(text.layout.text(), range)
    })
    .unwrap_or(NSRange::NONE)
}

extern "C" fn caret_line(this: RawId, _: RawSel) -> isize {
    with_text(this, |_, _, text| {
        isize::try_from(line_of(&*text.layout, text.focus)).unwrap_or(isize::MAX)
    })
    .unwrap_or(0)
}

extern "C" fn line_for_index(this: RawId, _: RawSel, index: isize) -> isize {
    with_text(this, |_, _, text| {
        let at = byte(text.layout.text(), usize::try_from(index).unwrap_or(0));
        isize::try_from(line_of(&*text.layout, at)).unwrap_or(isize::MAX)
    })
    .unwrap_or(0)
}

extern "C" fn range_for_line(this: RawId, _: RawSel, line: isize) -> NSRange {
    with_text(this, |_, _, text| {
        let line = usize::try_from(line).ok()?;
        let range = line_range(&*text.layout, line)?;
        Some(span(text.layout.text(), range))
    })
    .flatten()
    .unwrap_or(NSRange::NONE)
}

extern "C" fn range_for_index(this: RawId, _: RawSel, index: isize) -> NSRange {
    with_text(this, |_, _, text| {
        let shown = text.layout.text();
        let at = byte(shown, usize::try_from(index).unwrap_or(0));
        span(shown, character(&*text.layout, at))
    })
    .unwrap_or(NSRange::NONE)
}

/// The text has one style throughout.
extern "C" fn style_range(this: RawId, _: RawSel, _index: isize) -> NSRange {
    with_text(this, |_, _, text| {
        let shown = text.layout.text();
        span(shown, 0..shown.len())
    })
    .unwrap_or(NSRange::NONE)
}

extern "C" fn range_for_position(this: RawId, _: RawSel, point: NSPoint) -> NSRange {
    with_text(this, |inner, _, text| {
        let (x, y) = inner.screen_to_client(point);
        let under = text.layout.character_at(x, y)?;
        Some(span(text.layout.text(), under))
    })
    .flatten()
    .unwrap_or(NSRange::NONE)
}

extern "C" fn string_for_range(this: RawId, _: RawSel, range: NSRange) -> RawId {
    with_text(this, |_, _, text| {
        let shown = text.layout.text();
        string(&shown[bytes(shown, range)])
    })
    .unwrap_or(ptr::null_mut())
}

extern "C" fn attributed_string_for_range(this: RawId, _: RawSel, range: NSRange) -> RawId {
    with_text(this, |_, _, text| {
        let shown = text.layout.text();
        let plain = NSString::new(&shown[bytes(shown, range)]);
        give(NSAttributedString::with_string(&plain))
    })
    .unwrap_or(ptr::null_mut())
}

extern "C" fn frame_for_range(this: RawId, _: RawSel, range: NSRange) -> NSRect {
    with_text(this, |inner, _, text| {
        let layout = &*text.layout;
        let range = bytes(layout.text(), range);
        let rects = if range.is_empty() {
            layout.caret(range.start).into_iter().collect()
        } else {
            layout.rects(range)
        };
        let whole = rects.into_iter().reduce(union)?;
        Some(inner.client_to_screen(whole))
    })
    .flatten()
    .unwrap_or_default()
}

fn union(a: Rect, b: Rect) -> Rect {
    let right = |r: &Rect| i64::from(r.x) + i64::from(r.width);
    let bottom = |r: &Rect| i64::from(r.y) + i64::from(r.height);
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let width = right(&a).max(right(&b)) - i64::from(x);
    let height = bottom(&a).max(bottom(&b)) - i64::from(y);
    Rect {
        x,
        y,
        width: u32::try_from(width).unwrap_or(u32::MAX),
        height: u32::try_from(height).unwrap_or(u32::MAX),
    }
}
