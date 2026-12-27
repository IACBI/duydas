//! What clients ask of the objects, and what the window tells them.
//!
//! The program's root object stands for the program, the window's node for its frame, and every
//! other node for itself. Text offsets are bytes in the tree and characters here.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use super::{Object, ROOT, Shared, Signal, View, null, path, reference};
use crate::access::{
    self, Action, Change, Node, NodeId, Role, TextLayout, TextUnit, Tree, character, enclosing,
};
use crate::dbus::{Body, Message, Reader, Writer};
use crate::window::Rect;

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const APPLICATION: &str = "org.a11y.atspi.Application";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const TEXT: &str = "org.a11y.atspi.Text";
const EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
const SELECTION: &str = "org.a11y.atspi.Selection";
const CACHE: &str = "org.a11y.atspi.Cache";
const CACHE_PATH: &str = "/org/a11y/atspi/cache";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PEER: &str = "org.freedesktop.DBus.Peer";
const EVENT_OBJECT: &str = "org.a11y.atspi.Event.Object";
const EVENT_WINDOW: &str = "org.a11y.atspi.Event.Window";

const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
const UNKNOWN_PROPERTY: &str = "org.freedesktop.DBus.Error.UnknownProperty";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";

/// `AtspiRole`, as `atspi-constants.h` numbers them.
mod role {
    pub(super) const CHECK_BOX: u32 = 7;
    pub(super) const COMBO_BOX: u32 = 11;
    pub(super) const FRAME: u32 = 23;
    pub(super) const IMAGE: u32 = 27;
    pub(super) const LABEL: u32 = 29;
    pub(super) const LIST: u32 = 31;
    pub(super) const LIST_ITEM: u32 = 32;
    pub(super) const MENU: u32 = 33;
    pub(super) const MENU_ITEM: u32 = 35;
    pub(super) const PASSWORD_TEXT: u32 = 40;
    pub(super) const BUTTON: u32 = 43;
    pub(super) const APPLICATION: u32 = 75;
    pub(super) const ENTRY: u32 = 79;
    pub(super) const HEADING: u32 = 83;
}

/// `AtspiStateType`, as `atspi-constants.h` numbers them: bits of a set.
mod state {
    pub(super) const ACTIVE: u32 = 1;
    pub(super) const CHECKED: u32 = 4;
    pub(super) const COLLAPSED: u32 = 5;
    pub(super) const EDITABLE: u32 = 7;
    pub(super) const ENABLED: u32 = 8;
    pub(super) const EXPANDABLE: u32 = 9;
    pub(super) const EXPANDED: u32 = 10;
    pub(super) const FOCUSABLE: u32 = 11;
    pub(super) const FOCUSED: u32 = 12;
    pub(super) const SELECTABLE: u32 = 22;
    pub(super) const SELECTED: u32 = 23;
    pub(super) const SENSITIVE: u32 = 24;
    pub(super) const SHOWING: u32 = 25;
    pub(super) const VISIBLE: u32 = 30;
    pub(super) const SELECTABLE_TEXT: u32 = 38;
    pub(super) const CHECKABLE: u32 = 41;
    pub(super) const HAS_POPUP: u32 = 42;
}

/// The states whose changes are told, by the names clients know them by. Focus is told on its
/// own, last.
const TOLD: [(u32, &str); 12] = [
    (state::ENABLED, "enabled"),
    (state::SENSITIVE, "sensitive"),
    (state::SHOWING, "showing"),
    (state::FOCUSABLE, "focusable"),
    (state::SELECTABLE, "selectable"),
    (state::SELECTED, "selected"),
    (state::CHECKABLE, "checkable"),
    (state::CHECKED, "checked"),
    (state::EXPANDABLE, "expandable"),
    (state::EXPANDED, "expanded"),
    (state::COLLAPSED, "collapsed"),
    (state::ACTIVE, "active"),
];

const COORD_SCREEN: u32 = 0;
const COORD_WINDOW: u32 = 1;
const COORD_PARENT: u32 = 2;

const LAYER_WIDGET: u32 = 3;
const LAYER_POPUP: u32 = 5;
const LAYER_WINDOW: u32 = 7;

/// `AtspiTextBoundaryType` and `AtspiTextGranularity`: how far a piece of text goes.
fn boundary(kind: u32) -> Option<TextUnit> {
    match kind {
        0 => Some(TextUnit::Character),
        1 | 2 => Some(TextUnit::Word),
        // Sentences are not told apart from paragraphs.
        3 | 4 => Some(TextUnit::Paragraph),
        5 | 6 => Some(TextUnit::Line),
        _ => None,
    }
}

fn granularity(kind: u32) -> Option<TextUnit> {
    match kind {
        0 => Some(TextUnit::Character),
        1 => Some(TextUnit::Word),
        2 | 4 => Some(TextUnit::Paragraph),
        3 => Some(TextUnit::Line),
        _ => None,
    }
}

type Answer = Result<Body, &'static str>;

/// What an object of the window is, while one view lasts.
struct Target<'a> {
    object: Object,
    id: NodeId,
    node: Cow<'a, Node>,
}

impl<'a> Target<'a> {
    fn of(view: &'a View, object: Object) -> Option<Self> {
        let (id, node) = match object {
            Object::Root => (NodeId::WINDOW, Cow::Owned(Node::new(Role::Window))),
            Object::Node(id) => (id, Cow::Borrowed(view.tree.get(id)?)),
        };
        Some(Self { object, id, node })
    }

    fn is_root(&self) -> bool {
        self.object == Object::Root
    }

    fn path(&self) -> String {
        match self.object {
            Object::Root => ROOT.to_owned(),
            Object::Node(id) => path(id),
        }
    }
}

/// Answers a call to one of the program's objects.
pub(super) fn answer(shared: &Shared, call: &Message) -> Answer {
    let (Some(path), Some(member)) = (call.path.as_deref(), call.member.as_deref()) else {
        return Err(UNKNOWN_METHOD);
    };
    let interface = call.interface.as_deref().ok_or(UNKNOWN_METHOD)?;
    if interface == PEER {
        return match member {
            "Ping" => Ok(Body::default()),
            _ => Err(UNKNOWN_METHOD),
        };
    }
    // Clients ask for a cache of every object first: an empty one has them ask the objects,
    // which answer from the tree as it is then.
    if (path, interface, member) == (CACHE_PATH, CACHE, "GetItems") {
        return Ok(Body::with("a((so)(so)(so)iiassusau)", |w| {
            w.array("((so)(so)(so)iiassusau)", |_| {});
        }));
    }
    let object = Object::of(path).ok_or(UNKNOWN_METHOD)?;
    let view = shared.view(object != Object::Root);
    let target = Target::of(&view, object).ok_or(UNKNOWN_OBJECT)?;
    match interface {
        PROPERTIES => properties(shared, &view, &target, call, member),
        INTROSPECTABLE if member == "Introspect" => {
            Ok(Body::default().str(&introspect(&view, &target)))
        }
        _ if interfaces(&view.tree, &target).contains(&interface) => match interface {
            ACCESSIBLE => accessible(&view, &target, call, member),
            APPLICATION => application(member),
            COMPONENT => component(shared, &view, &target, call, member),
            ACTION => action(shared, &view, &target, call, member),
            TEXT => text(shared, &view, &target, call, member),
            EDITABLE_TEXT => editable_text(shared, &target, call, member),
            SELECTION => selection(shared, &view, &target, call, member),
            _ => Err(UNKNOWN_METHOD),
        },
        _ => Err(UNKNOWN_METHOD),
    }
}

fn args<'a>(call: &'a Message, signature: &str) -> Result<Reader<'a>, &'static str> {
    call.body(signature).ok_or(INVALID_ARGS)
}

fn interfaces(tree: &Tree, target: &Target<'_>) -> Vec<&'static str> {
    if target.is_root() {
        return vec![ACCESSIBLE, APPLICATION];
    }
    let mut list = vec![ACCESSIBLE, COMPONENT];
    if !actions(tree, target.id, &target.node).is_empty() {
        list.push(ACTION);
    }
    if target.node.text.is_some() {
        list.extend([TEXT, EDITABLE_TEXT]);
    }
    if !options(tree, target.id).is_empty() {
        list.push(SELECTION);
    }
    list
}

fn introspect(view: &View, target: &Target<'_>) -> String {
    let mut xml = String::from(concat!(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" ",
        "\"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n",
    ));
    for interface in
        interfaces(&view.tree, target)
            .into_iter()
            .chain([PROPERTIES, INTROSPECTABLE, PEER])
    {
        xml.push_str(&format!("  <interface name=\"{interface}\"/>\n"));
    }
    xml.push_str("</node>\n");
    xml
}

// What an object is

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

fn role_of(tree: &Tree, target: &Target<'_>) -> (u32, &'static str) {
    if target.is_root() {
        return (role::APPLICATION, "application");
    }
    match target.node.role {
        Role::Window => (role::FRAME, "frame"),
        Role::Text => (role::LABEL, "label"),
        Role::Heading(_) => (role::HEADING, "heading"),
        Role::Image => (role::IMAGE, "image"),
        Role::Button => (role::BUTTON, "push button"),
        Role::CheckBox => (role::CHECK_BOX, "check box"),
        Role::TextInput if target.node.protected => (role::PASSWORD_TEXT, "password text"),
        Role::TextInput => (role::ENTRY, "entry"),
        Role::ComboBox => (role::COMBO_BOX, "combo box"),
        Role::List if in_menu(tree, target.id) => (role::MENU, "menu"),
        Role::List => (role::LIST, "list"),
        Role::ListItem if in_menu(tree, target.id) => (role::MENU_ITEM, "menu item"),
        Role::ListItem => (role::LIST_ITEM, "list item"),
    }
}

fn name_of(view: &View, target: &Target<'_>) -> String {
    match target.object {
        Object::Root => view.title.clone(),
        Object::Node(NodeId::WINDOW) if target.node.name.is_empty() => view.title.clone(),
        Object::Node(_) => target.node.name.clone(),
    }
}

/// The states of a node, as a set of bits.
fn states(view: &View, tree: &Tree, id: NodeId, node: &Node) -> u64 {
    let mut set = 0_u64;
    let mut add = |state: u32| set |= 1 << state;
    add(state::VISIBLE);
    if !node.offscreen {
        add(state::SHOWING);
    }
    if !node.disabled {
        add(state::ENABLED);
        add(state::SENSITIVE);
    }
    if node.focusable {
        add(state::FOCUSABLE);
    }
    if view.focused && tree.focus() == Some(id) {
        add(state::FOCUSED);
    }
    if let Some(selected) = node.selected {
        add(state::SELECTABLE);
        if selected {
            add(state::SELECTED);
        }
    }
    if let Some(checked) = node.checked {
        add(state::CHECKABLE);
        if checked {
            add(state::CHECKED);
        }
    }
    if let Some(expanded) = node.expanded {
        add(state::EXPANDABLE);
        add(if expanded {
            state::EXPANDED
        } else {
            state::COLLAPSED
        });
    }
    match node.role {
        Role::ComboBox => add(state::HAS_POPUP),
        Role::TextInput => {
            add(state::EDITABLE);
            add(state::SELECTABLE_TEXT);
        }
        Role::Window if view.focused => add(state::ACTIVE),
        _ => {}
    }
    set
}

/// What a client can have a node do, by name.
fn actions(tree: &Tree, id: NodeId, node: &Node) -> Vec<(&'static str, Action)> {
    match node.role {
        Role::Button => vec![("click", Action::Press)],
        Role::CheckBox => vec![("toggle", Action::Press)],
        Role::ComboBox if node.expanded == Some(true) => vec![("press", Action::Collapse)],
        Role::ComboBox => vec![("press", Action::Expand)],
        // An option is pressed by choosing it; an item stands for its row.
        Role::ListItem if node.selected.is_some() || !in_menu(tree, id) => {
            let action = if node.selected.is_some() {
                Action::Select
            } else {
                Action::Press
            };
            vec![("click", action)]
        }
        _ => Vec::new(),
    }
}

/// The children of a list that are options.
fn options(tree: &Tree, id: NodeId) -> Vec<NodeId> {
    if tree.get(id).is_none_or(|node| node.role != Role::List) {
        return Vec::new();
    }
    tree.children(id)
        .iter()
        .copied()
        .filter(|&child| tree.get(child).is_some_and(|node| node.selected.is_some()))
        .collect()
}

fn children_of(view: &View, target: &Target<'_>) -> Vec<NodeId> {
    match target.object {
        Object::Root => vec![NodeId::WINDOW],
        Object::Node(id) => view.tree.children(id).to_vec(),
    }
}

/// Writes a reference to a node's object.
fn node_reference(w: &mut Writer, view: &View, id: NodeId) {
    reference(w, &view.name, &path(id));
}

fn parent_reference(w: &mut Writer, view: &View, target: &Target<'_>) {
    match target.object {
        Object::Root => match &view.desktop {
            Some((name, path)) => reference(w, name, path),
            None => null(w),
        },
        Object::Node(NodeId::WINDOW) => reference(w, &view.name, ROOT),
        Object::Node(id) => match view.tree.parent(id) {
            Some(parent) => node_reference(w, view, parent),
            None => null(w),
        },
    }
}

fn index_in_parent(view: &View, target: &Target<'_>) -> i32 {
    match target.object {
        Object::Root => -1,
        Object::Node(NodeId::WINDOW) => 0,
        Object::Node(id) => view
            .tree
            .parent(id)
            .and_then(|parent| view.tree.children(parent).iter().position(|&c| c == id))
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1),
    }
}

/// Attributes that say more of a node: a heading's level, an item's place, a combo box's value.
fn attributes(target: &Target<'_>) -> Vec<(&'static str, String)> {
    let node = &target.node;
    let mut list = Vec::new();
    if target.is_root() {
        return list;
    }
    if let Role::Heading(level) = node.role {
        list.push(("level", level.to_string()));
    }
    if let Some((place, count)) = node.position {
        list.push(("posinset", place.to_string()));
        list.push(("setsize", count.to_string()));
    }
    if let Some(value) = &node.value {
        list.push(("valuetext", value.clone()));
    }
    list
}

fn write_attributes(w: &mut Writer, list: &[(&str, String)]) {
    w.array("{ss}", |w| {
        for (key, value) in list {
            w.structure(|w| {
                w.str(key);
                w.str(value);
            });
        }
    });
}

// Accessible and Application

fn accessible(view: &View, target: &Target<'_>, call: &Message, member: &str) -> Answer {
    let tree = &view.tree;
    Ok(match member {
        "GetChildAtIndex" => {
            let index = args(call, "i")?.i32().ok_or(INVALID_ARGS)?;
            let children = children_of(view, target);
            let child = usize::try_from(index).ok().and_then(|i| children.get(i));
            Body::with("(so)", |w| match child {
                Some(&child) => node_reference(w, view, child),
                None => null(w),
            })
        }
        "GetChildren" => Body::with("a(so)", |w| {
            w.array("(so)", |w| {
                for child in children_of(view, target) {
                    node_reference(w, view, child);
                }
            });
        }),
        "GetIndexInParent" => Body::with("i", |w| w.i32(index_in_parent(view, target))),
        "GetRelationSet" => Body::with("a(ua(so))", |w| w.array("(ua(so))", |_| {})),
        "GetRole" => Body::default().u32(role_of(tree, target).0),
        "GetRoleName" | "GetLocalizedRoleName" => Body::default().str(role_of(tree, target).1),
        "GetState" => {
            let set = if target.is_root() {
                0
            } else {
                states(view, tree, target.id, &target.node)
            };
            Body::with("au", |w| {
                w.array("u", |w| {
                    // Truncation keeps each half of the set.
                    #[expect(clippy::cast_possible_truncation, reason = "each half of the set")]
                    for half in [set as u32, (set >> 32) as u32] {
                        w.u32(half);
                    }
                });
            })
        }
        "GetAttributes" => Body::with("a{ss}", |w| write_attributes(w, &attributes(target))),
        "GetApplication" => Body::with("(so)", |w| reference(w, &view.name, ROOT)),
        "GetInterfaces" => Body::with("as", |w| {
            w.array("s", |w| {
                for interface in interfaces(&view.tree, target) {
                    w.str(interface);
                }
            });
        }),
        _ => return Err(UNKNOWN_METHOD),
    })
}

fn application(member: &str) -> Answer {
    match member {
        // The locale of text the window shows is the app's, which the window does not know.
        "GetLocale" | "GetApplicationBusAddress" => Ok(Body::default().str("")),
        _ => Err(UNKNOWN_METHOD),
    }
}

// Properties

/// The properties of each interface that `GetAll` gives.
fn property_names(interface: &str) -> &'static [&'static str] {
    match interface {
        ACCESSIBLE => &[
            "Name",
            "Description",
            "Parent",
            "ChildCount",
            "Locale",
            "AccessibleId",
            "HelpText",
        ],
        APPLICATION => &[
            "ToolkitName",
            "Version",
            "ToolkitVersion",
            "AtspiVersion",
            "Id",
        ],
        ACTION => &["NActions"],
        TEXT => &["CharacterCount", "CaretOffset"],
        SELECTION => &["NSelectedChildren"],
        _ => &[],
    }
}

/// Writes a property as a variant; false for one the object does not have.
fn property(view: &View, target: &Target<'_>, interface: &str, name: &str, w: &mut Writer) -> bool {
    let tree = &view.tree;
    let text = |w: &mut Writer, value: &str| w.variant("s", |w| w.str(value));
    let int = |w: &mut Writer, value: usize| {
        w.variant("i", |w| w.i32(i32::try_from(value).unwrap_or(i32::MAX)));
    };
    match (interface, name) {
        (ACCESSIBLE, "Name") => text(w, &name_of(view, target)),
        (ACCESSIBLE, "Description" | "Locale" | "HelpText") => text(w, ""),
        (ACCESSIBLE, "AccessibleId") => text(w, &target.path()),
        (ACCESSIBLE, "Parent") => w.variant("(so)", |w| parent_reference(w, view, target)),
        (ACCESSIBLE, "ChildCount") => int(w, children_of(view, target).len()),
        (APPLICATION, "ToolkitName") => text(w, "Duydas"),
        (APPLICATION, "Version" | "ToolkitVersion") => text(w, env!("CARGO_PKG_VERSION")),
        (APPLICATION, "AtspiVersion") => text(w, "2.1"),
        (APPLICATION, "Id") => w.variant("i", |w| w.i32(view.id)),
        (ACTION, "NActions") => int(w, actions(tree, target.id, &target.node).len()),
        (TEXT, "CharacterCount") => match &target.node.text {
            Some(field) => int(w, field.layout.text().chars().count()),
            None => return false,
        },
        (TEXT, "CaretOffset") => match &target.node.text {
            Some(field) => w.variant("i", |w| w.i32(chars(field.layout.text(), field.focus))),
            None => return false,
        },
        (SELECTION, "NSelectedChildren") => int(w, selected_options(tree, target.id).len()),
        _ => return false,
    }
    true
}

fn properties(
    shared: &Shared,
    view: &View,
    target: &Target<'_>,
    call: &Message,
    member: &str,
) -> Answer {
    let has = |interface: &str| interfaces(&view.tree, target).contains(&interface);
    match member {
        "Get" => {
            let mut body = args(call, "ss")?;
            let (interface, name) = (
                body.str().ok_or(INVALID_ARGS)?,
                body.str().ok_or(INVALID_ARGS)?,
            );
            if !has(interface) {
                return Err(UNKNOWN_PROPERTY);
            }
            let mut found = false;
            let answer = Body::with("v", |w| found = property(view, target, interface, name, w));
            found.then_some(answer).ok_or(UNKNOWN_PROPERTY)
        }
        "GetAll" => {
            let interface = args(call, "s")?.str().ok_or(INVALID_ARGS)?;
            let names = if has(interface) {
                property_names(interface)
            } else {
                &[]
            };
            Ok(Body::with("a{sv}", |w| {
                w.array("{sv}", |w| {
                    for name in names {
                        w.structure(|w| {
                            w.str(name);
                            property(view, target, interface, name, w);
                        });
                    }
                });
            }))
        }
        "Set" => {
            let mut body = args(call, "ssv")?;
            let (interface, name) = (
                body.str().ok_or(INVALID_ARGS)?,
                body.str().ok_or(INVALID_ARGS)?,
            );
            // The registry gives the program an id; nothing else is written.
            if (interface, name) != (APPLICATION, "Id") || !target.is_root() {
                return Err(UNKNOWN_PROPERTY);
            }
            (body.variant() == Some("i"))
                .then_some(())
                .ok_or(INVALID_ARGS)?;
            shared.set_id(body.i32().ok_or(INVALID_ARGS)?);
            Ok(Body::default())
        }
        _ => Err(UNKNOWN_METHOD),
    }
}

// Component

fn origin(view: &View) -> (i32, i32) {
    view.origin.unwrap_or_default()
}

/// Where a corner, in the client area, is in a client's coordinates.
fn to_coords(view: &View, id: NodeId, x: i32, y: i32, coords: u32) -> (i32, i32) {
    match coords {
        COORD_SCREEN => {
            let (left, top) = origin(view);
            (x.saturating_add(left), y.saturating_add(top))
        }
        COORD_PARENT => match view.tree.parent(id).and_then(|p| view.tree.get(p)) {
            Some(parent) => (
                x.saturating_sub(parent.bounds.x),
                y.saturating_sub(parent.bounds.y),
            ),
            None => (x, y),
        },
        _ => (x, y),
    }
}

/// Where a point in a client's coordinates is in the client area.
fn from_coords(view: &View, id: NodeId, x: i32, y: i32, coords: u32) -> (i32, i32) {
    match coords {
        COORD_SCREEN => {
            let (left, top) = origin(view);
            (x.saturating_sub(left), y.saturating_sub(top))
        }
        COORD_PARENT => match view.tree.parent(id).and_then(|p| view.tree.get(p)) {
            Some(parent) => (
                x.saturating_add(parent.bounds.x),
                y.saturating_add(parent.bounds.y),
            ),
            None => (x, y),
        },
        _ => (x, y),
    }
}

/// A rectangle as `(x, y, width, height)` in a client's coordinates.
fn extents(view: &View, id: NodeId, rect: Rect, coords: u32) -> [i32; 4] {
    let (x, y) = to_coords(view, id, rect.x, rect.y, coords);
    let size = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
    [x, y, size(rect.width), size(rect.height)]
}

fn contains(rect: Rect, x: i32, y: i32) -> bool {
    let within = |at: i32, start: i32, length: u32| {
        let along = i64::from(at) - i64::from(start);
        along >= 0 && along < i64::from(length)
    };
    within(x, rect.x, rect.width) && within(y, rect.y, rect.height)
}

fn component(
    shared: &Shared,
    view: &View,
    target: &Target<'_>,
    call: &Message,
    member: &str,
) -> Answer {
    let (id, node) = (target.id, &*target.node);
    let rect = node.bounds;
    let point = |signature: &str| -> Result<(i32, i32, u32), &'static str> {
        let mut body = args(call, signature)?;
        let (x, y, coords) = (body.i32(), body.i32(), body.u32());
        Ok((
            x.ok_or(INVALID_ARGS)?,
            y.ok_or(INVALID_ARGS)?,
            coords.ok_or(INVALID_ARGS)?,
        ))
    };
    Ok(match member {
        "Contains" => {
            let (x, y, coords) = point("iiu")?;
            let (x, y) = from_coords(view, id, x, y, coords);
            Body::with("b", |w| w.bool(contains(rect, x, y)))
        }
        "GetAccessibleAtPoint" => {
            let (x, y, coords) = point("iiu")?;
            let (x, y) = from_coords(view, id, x, y, coords);
            let child = child_at(&view.tree, id, x, y);
            Body::with("(so)", |w| match child {
                Some(child) => node_reference(w, view, child),
                None => null(w),
            })
        }
        "GetExtents" => {
            let coords = args(call, "u")?.u32().ok_or(INVALID_ARGS)?;
            let [x, y, width, height] = extents(view, id, rect, coords);
            Body::with("(iiii)", |w| {
                w.structure(|w| {
                    for value in [x, y, width, height] {
                        w.i32(value);
                    }
                });
            })
        }
        "GetPosition" => {
            let coords = args(call, "u")?.u32().ok_or(INVALID_ARGS)?;
            let [x, y, ..] = extents(view, id, rect, coords);
            Body::with("ii", |w| {
                w.i32(x);
                w.i32(y);
            })
        }
        "GetSize" => {
            let [.., width, height] = extents(view, id, rect, COORD_WINDOW);
            Body::with("ii", |w| {
                w.i32(width);
                w.i32(height);
            })
        }
        "GetLayer" => Body::default().u32(match node.role {
            Role::Window => LAYER_WINDOW,
            _ if node.above => LAYER_POPUP,
            _ => LAYER_WIDGET,
        }),
        "GetMDIZOrder" => Body::with("n", |w| w.i16(0)),
        "GetAlpha" => Body::with("d", |w| w.f64(1.0)),
        "GrabFocus" => Body::with("b", |w| w.bool(shared.ask(id, Action::Focus))),
        "ScrollTo" => Body::with("b", |w| w.bool(shared.ask(id, Action::Reveal))),
        // The window scrolls a node into view, not to a point.
        "ScrollToPoint" => Body::with("b", |w| w.bool(false)),
        // The window decides where it is and how large.
        "SetExtents" | "SetPosition" | "SetSize" => Body::with("b", |w| w.bool(false)),
        _ => return Err(UNKNOWN_METHOD),
    })
}

/// The child of a node that is, or holds, the innermost node at a point.
fn child_at(tree: &Tree, id: NodeId, x: i32, y: i32) -> Option<NodeId> {
    let mut hit = tree.hit(x, y);
    while hit != id {
        let parent = tree.parent(hit)?;
        if parent == id {
            return Some(hit);
        }
        hit = parent;
    }
    None
}

// Action

fn action(
    shared: &Shared,
    view: &View,
    target: &Target<'_>,
    call: &Message,
    member: &str,
) -> Answer {
    let list = actions(&view.tree, target.id, &target.node);
    let indexed = |call: &Message| -> Result<Option<&(&'static str, Action)>, &'static str> {
        let index = args(call, "i")?.i32().ok_or(INVALID_ARGS)?;
        Ok(usize::try_from(index).ok().and_then(|i| list.get(i)))
    };
    Ok(match member {
        "GetName" | "GetLocalizedName" => {
            let name = indexed(call)?.map_or("", |(name, _)| *name);
            Body::default().str(name)
        }
        "GetDescription" | "GetKeyBinding" => {
            indexed(call)?;
            Body::default().str("")
        }
        "GetActions" => Body::with("a(sss)", |w| {
            w.array("(sss)", |w| {
                for (name, _) in &list {
                    w.structure(|w| {
                        w.str(name);
                        w.str("");
                        w.str("");
                    });
                }
            });
        }),
        "DoAction" => {
            let done = match indexed(call)? {
                Some((_, action)) => shared.ask(target.id, action.clone()),
                None => false,
            };
            Body::with("b", |w| w.bool(done))
        }
        _ => return Err(UNKNOWN_METHOD),
    })
}

// Text

/// How many characters come before a byte offset.
fn chars(text: &str, at: usize) -> i32 {
    let at = text.floor_char_boundary(at);
    i32::try_from(text[..at].chars().count()).unwrap_or(i32::MAX)
}

/// The byte offset of a character offset, within the text; none for a negative one.
fn byte(text: &str, offset: i32) -> Option<usize> {
    let offset = usize::try_from(offset).ok()?;
    Some(
        text.char_indices()
            .nth(offset)
            .map_or(text.len(), |(at, _)| at),
    )
}

/// Where a range ends: -1 is the end of the text, as is an offset past it; any other negative
/// one is no end.
fn end_of(text: &str, offset: i32) -> Option<usize> {
    match offset {
        -1 => Some(text.len()),
        ..0 => None,
        _ => Some(byte(text, offset).unwrap_or(text.len())),
    }
}

/// A byte range as character offsets.
fn char_range(text: &str, range: &Range<usize>) -> (i32, i32) {
    (chars(text, range.start), chars(text, range.end))
}

/// A piece of text and where it starts and ends, as `(sii)`.
fn piece(text: &str, range: Range<usize>) -> Body {
    let (start, end) = char_range(text, &range);
    Body::with("sii", |w| {
        w.str(text.get(range).unwrap_or_default());
        w.i32(start);
        w.i32(end);
    })
}

/// The unit around a byte offset, and those before and after it.
fn unit_at(layout: &dyn TextLayout, unit: TextUnit, at: usize) -> Range<usize> {
    if unit == TextUnit::Character {
        character(layout, at)
    } else {
        enclosing(layout, unit, at..at)
    }
}

fn unit_before(layout: &dyn TextLayout, unit: TextUnit, at: usize) -> Range<usize> {
    let current = unit_at(layout, unit, at);
    if current.start == 0 {
        return 0..0;
    }
    unit_at(layout, unit, layout.previous(unit, current.start))
}

fn unit_after(layout: &dyn TextLayout, unit: TextUnit, at: usize) -> Range<usize> {
    let current = unit_at(layout, unit, at);
    let length = layout.text().len();
    if current.end >= length {
        return length..length;
    }
    unit_at(layout, unit, current.end)
}

/// The rectangles of a range joined, or the caret's where it is empty.
fn range_rect(layout: &dyn TextLayout, range: Range<usize>) -> Option<Rect> {
    if range.is_empty() {
        return layout.caret(range.start);
    }
    layout.rects(range).into_iter().reduce(union)
}

fn union(a: Rect, b: Rect) -> Rect {
    let left = a.x.min(b.x);
    let top = a.y.min(b.y);
    let right =
        a.x.saturating_add_unsigned(a.width)
            .max(b.x.saturating_add_unsigned(b.width));
    let bottom =
        a.y.saturating_add_unsigned(a.height)
            .max(b.y.saturating_add_unsigned(b.height));
    Rect {
        x: left,
        y: top,
        width: right.abs_diff(left),
        height: bottom.abs_diff(top),
    }
}

fn four(values: [i32; 4]) -> Body {
    Body::with("iiii", |w| {
        for value in values {
            w.i32(value);
        }
    })
}

fn text(shared: &Shared, view: &View, target: &Target<'_>, call: &Message, member: &str) -> Answer {
    let field = target.node.text.as_ref().ok_or(UNKNOWN_METHOD)?;
    let layout = &*field.layout;
    let shown = layout.text();
    let id = target.id;
    let offset_and = |signature: &str| -> Result<(Option<usize>, u32), &'static str> {
        let mut body = args(call, signature)?;
        let offset = body.i32().ok_or(INVALID_ARGS)?;
        let kind = body.u32().ok_or(INVALID_ARGS)?;
        Ok((byte(shown, offset), kind))
    };
    let pair = |call: &Message| -> Result<(i32, i32), &'static str> {
        let mut body = args(call, "ii")?;
        Ok((
            body.i32().ok_or(INVALID_ARGS)?,
            body.i32().ok_or(INVALID_ARGS)?,
        ))
    };
    // Offsets are read in the text asked last, under the bridge's lock.
    let select = |start: i32, end: i32| {
        shared.with_text(id, |text, _| {
            let (anchor, focus) = (byte(text, start)?, byte(text, end)?);
            Some(Action::SetSelection { anchor, focus })
        })
    };
    Ok(match member {
        "GetStringAtOffset" => {
            let (at, kind) = offset_and("iu")?;
            let unit = granularity(kind).ok_or(INVALID_ARGS)?;
            piece(shown, at.map_or(0..0, |at| unit_at(layout, unit, at)))
        }
        "GetTextAtOffset" | "GetTextBeforeOffset" | "GetTextAfterOffset" => {
            let (at, kind) = offset_and("iu")?;
            let unit = boundary(kind).ok_or(INVALID_ARGS)?;
            let range = match (member, at) {
                (_, None) => 0..0,
                ("GetTextBeforeOffset", Some(at)) => unit_before(layout, unit, at),
                ("GetTextAfterOffset", Some(at)) => unit_after(layout, unit, at),
                (_, Some(at)) => unit_at(layout, unit, at),
            };
            piece(shown, range)
        }
        "GetText" => {
            let (start, end) = pair(call)?;
            let text = byte(shown, start)
                .zip(end_of(shown, end))
                .and_then(|(start, end)| shown.get(start..end.max(start)));
            Body::default().str(text.unwrap_or_default())
        }
        "GetCharacterAtOffset" => {
            let at = byte(shown, args(call, "i")?.i32().ok_or(INVALID_ARGS)?);
            let found = at.and_then(|at| shown[at..].chars().next());
            let found = found.map_or(0, u32::from);
            Body::with("i", |w| w.i32(found.cast_signed()))
        }
        "GetCharacterExtents" => {
            let (at, coords) = offset_and("iu")?;
            let rect = at.and_then(|at| range_rect(layout, character(layout, at)));
            let rect = rect.unwrap_or_default();
            four(extents(view, id, rect, coords))
        }
        "GetRangeExtents" => {
            let mut body = args(call, "iiu")?;
            let (start, end, coords) = (body.i32(), body.i32(), body.u32());
            let (start, end) = (start.ok_or(INVALID_ARGS)?, end.ok_or(INVALID_ARGS)?);
            let rect = byte(shown, start)
                .zip(end_of(shown, end))
                .and_then(|(start, end)| range_rect(layout, start..end.max(start)));
            let rect = rect.unwrap_or_default();
            four(extents(view, id, rect, coords.ok_or(INVALID_ARGS)?))
        }
        "GetOffsetAtPoint" => {
            let mut body = args(call, "iiu")?;
            let (x, y, coords) = (body.i32(), body.i32(), body.u32());
            let (x, y) = (x.ok_or(INVALID_ARGS)?, y.ok_or(INVALID_ARGS)?);
            let (x, y) = from_coords(view, id, x, y, coords.ok_or(INVALID_ARGS)?);
            let offset = match layout.character_at(x, y) {
                Some(under) => chars(shown, under.start),
                None if contains(target.node.bounds, x, y) => chars(shown, layout.offset_at(x, y)),
                None => -1,
            };
            Body::with("i", |w| w.i32(offset))
        }
        "GetNSelections" => {
            let count = i32::from(field.anchor != field.focus);
            Body::with("i", |w| w.i32(count))
        }
        "GetSelection" => {
            let number = args(call, "i")?.i32().ok_or(INVALID_ARGS)?;
            let (start, end) = if number == 0 && field.anchor != field.focus {
                char_range(shown, &field.selection())
            } else {
                (0, 0)
            };
            Body::with("ii", |w| {
                w.i32(start);
                w.i32(end);
            })
        }
        "SetCaretOffset" => {
            let at = args(call, "i")?.i32().ok_or(INVALID_ARGS)?;
            Body::with("b", |w| w.bool(select(at, at)))
        }
        "AddSelection" => {
            let (start, end) = pair(call)?;
            // One selection only: adding replaces it.
            Body::with("b", |w| w.bool(select(start, end)))
        }
        "SetSelection" => {
            let mut body = args(call, "iii")?;
            let (number, start, end) = (body.i32(), body.i32(), body.i32());
            let (start, end) = (start.ok_or(INVALID_ARGS)?, end.ok_or(INVALID_ARGS)?);
            let done = number == Some(0) && select(start, end);
            Body::with("b", |w| w.bool(done))
        }
        "RemoveSelection" => {
            let number = args(call, "i")?.i32().ok_or(INVALID_ARGS)?;
            let done = number == 0
                && shared.with_text(id, |_, caret| {
                    Some(Action::SetSelection {
                        anchor: caret,
                        focus: caret,
                    })
                });
            Body::with("b", |w| w.bool(done))
        }
        // One style throughout.
        "GetAttributes" | "GetAttributeRun" => Body::with("a{ss}ii", |w| {
            write_attributes(w, &[]);
            w.i32(0);
            w.i32(chars(shown, shown.len()));
        }),
        "GetAttributeValue" => Body::default().str(""),
        "GetDefaultAttributes" | "GetDefaultAttributeSet" => {
            Body::with("a{ss}", |w| write_attributes(w, &[]))
        }
        // The field comes into view, not the stretch inside it, nor to a point.
        "ScrollSubstringTo" => {
            let mut body = args(call, "iiu")?;
            let (start, end) = (
                body.i32().ok_or(INVALID_ARGS)?,
                body.i32().ok_or(INVALID_ARGS)?,
            );
            let range = byte(shown, start).zip(end_of(shown, end));
            let done =
                range.is_some_and(|(start, end)| start <= end) && shared.ask(id, Action::Reveal);
            Body::with("b", |w| w.bool(done))
        }
        "ScrollSubstringToPoint" => Body::with("b", |w| w.bool(false)),
        _ => return Err(UNKNOWN_METHOD),
    })
}

fn editable_text(shared: &Shared, target: &Target<'_>, call: &Message, member: &str) -> Answer {
    target.node.text.as_ref().ok_or(UNKNOWN_METHOD)?;
    let id = target.id;
    // Each edit is made from the text as it is when it is asked, under the bridge's lock.
    let done = match member {
        "SetTextContents" => {
            let text = args(call, "s")?.str().ok_or(INVALID_ARGS)?.to_owned();
            shared.set_text(id, text)
        }
        "InsertText" => {
            let mut body = args(call, "isi")?;
            let (position, text, length) = (body.i32(), body.str(), body.i32());
            let (position, text) = (position.ok_or(INVALID_ARGS)?, text.ok_or(INVALID_ARGS)?);
            // The length is in bytes; any other, or none, takes the whole text.
            let length = length
                .and_then(|l| usize::try_from(l).ok())
                .unwrap_or(text.len());
            let inserted = &text[..text.floor_char_boundary(length.min(text.len()))];
            shared.edit(id, |shown| {
                let at = byte(shown, position)?;
                Some(format!("{}{inserted}{}", &shown[..at], &shown[at..]))
            })
        }
        "DeleteText" => {
            let mut body = args(call, "ii")?;
            let (start, end) = (
                body.i32().ok_or(INVALID_ARGS)?,
                body.i32().ok_or(INVALID_ARGS)?,
            );
            shared.edit(id, |shown| {
                let (start, end) = (byte(shown, start)?, end_of(shown, end)?);
                // A range turned around, or empty, deletes nothing.
                (start < end).then(|| format!("{}{}", &shown[..start], &shown[end..]))
            })
        }
        // The clipboard is the app's to use, not a client's.
        "CutText" | "PasteText" => false,
        "CopyText" => return Ok(Body::default()),
        _ => return Err(UNKNOWN_METHOD),
    };
    Ok(Body::with("b", |w| w.bool(done)))
}

// Selection

fn selected_options(tree: &Tree, id: NodeId) -> Vec<NodeId> {
    options(tree, id)
        .into_iter()
        .filter(|&option| {
            tree.get(option)
                .is_some_and(|node| node.selected == Some(true))
        })
        .collect()
}

fn selection(
    shared: &Shared,
    view: &View,
    target: &Target<'_>,
    call: &Message,
    member: &str,
) -> Answer {
    let tree = &view.tree;
    let index = |call: &Message| -> Result<Option<usize>, &'static str> {
        let index = args(call, "i")?.i32().ok_or(INVALID_ARGS)?;
        Ok(usize::try_from(index).ok())
    };
    let children = tree.children(target.id);
    Ok(match member {
        "GetSelectedChild" => {
            let selected = selected_options(tree, target.id);
            let child = index(call)?.and_then(|i| selected.get(i).copied());
            Body::with("(so)", |w| match child {
                Some(child) => node_reference(w, view, child),
                None => null(w),
            })
        }
        "SelectChild" => {
            let child = index(call)?.and_then(|i| children.get(i).copied());
            let done = child.is_some_and(|child| shared.ask(child, Action::Select));
            Body::with("b", |w| w.bool(done))
        }
        "IsChildSelected" => {
            let child = index(call)?.and_then(|i| children.get(i).copied());
            let selected = child
                .and_then(|child| tree.get(child))
                .is_some_and(|node| node.selected == Some(true));
            Body::with("b", |w| w.bool(selected))
        }
        // One option is always chosen.
        "DeselectSelectedChild" | "DeselectChild" | "SelectAll" | "ClearSelection" => {
            Body::with("b", |w| w.bool(false))
        }
        _ => return Err(UNKNOWN_METHOD),
    })
}

// What the window tells

fn event(path: String, interface: &'static str, member: &'static str, body: Body) -> Signal {
    Signal {
        path,
        interface,
        member,
        body,
    }
}

/// The body of an event: what it is about, two numbers, and a value.
fn details(
    detail: &str,
    one: i32,
    two: i32,
    signature: &str,
    value: impl FnOnce(&mut Writer),
) -> Body {
    with_properties(detail, one, two, signature, value, |_| {})
}

/// An event's details, and properties that clients keep, as `{sv}` entries.
fn with_properties(
    detail: &str,
    one: i32,
    two: i32,
    signature: &str,
    value: impl FnOnce(&mut Writer),
    properties: impl FnOnce(&mut Writer),
) -> Body {
    Body::with("siiva{sv}", |w| {
        w.str(detail);
        w.i32(one);
        w.i32(two);
        w.variant(signature, value);
        w.array("{sv}", properties);
    })
}

fn object_event(id: NodeId, member: &'static str, body: Body) -> Signal {
    event(path(id), EVENT_OBJECT, member, body)
}

fn state_event(id: NodeId, name: &str, on: bool) -> Signal {
    object_event(
        id,
        "StateChanged",
        details(name, i32::from(on), 0, "i", |w| w.i32(0)),
    )
}

fn len(text: &str) -> i32 {
    i32::try_from(text.chars().count()).unwrap_or(i32::MAX)
}

/// The signals that tell what changed from one tree to the next.
pub(super) fn changes(view: &View, old: &Tree, new: &Tree) -> Vec<Signal> {
    let mut signals = Vec::new();
    let mut later = Vec::new();
    for change in access::changes(old, new) {
        match change {
            Change::Children(id) => {
                children_changed(view, id, old.children(id), new.children(id), &mut signals)
            }
            Change::Name(id) => {
                let target = Target::of(view, Object::Node(id));
                if let Some(target) = target {
                    let name = name_of(view, &target);
                    let body = details("accessible-name", 0, 0, "s", |w| w.str(&name));
                    later.push(object_event(id, "PropertyChange", body));
                }
            }
            // A combo box shows another option.
            Change::Value(id) => {
                later.push(object_event(
                    id,
                    "SelectionChanged",
                    details("", 0, 0, "i", |w| w.i32(0)),
                ));
            }
            Change::Selected(id) => {
                if let Some(parent) = new.parent(id) {
                    let body = details("", 0, 0, "i", |w| w.i32(0));
                    later.push(object_event(parent, "SelectionChanged", body));
                }
            }
            Change::Text(id) => {
                if let (Some(before), Some(now)) = (text_of(old, id), text_of(new, id)) {
                    let is_protected = |tree: &Tree| tree.get(id).is_some_and(|n| n.protected);
                    if is_protected(new) && !is_protected(old) {
                        // The user hid it, so it is not told once more.
                        let hidden = "\u{2022}".repeat(before.chars().count());
                        text_changed(id, &hidden, now, &mut later);
                    } else {
                        text_changed(id, before, now, &mut later);
                    }
                }
            }
            Change::Selection(id) => {
                if let (Some(before), Some(now)) = (old.get(id), new.get(id)) {
                    selection_changed(id, before, now, &mut later);
                }
            }
            // Told below, as states.
            Change::Enabled(_) | Change::Expanded(_) | Change::Checked(_) | Change::Focus(_) => {}
        }
    }
    signals.extend(moved(view, old, new));
    signals.extend(later);
    signals.extend(states_changed(view, old, new));
    signals.extend(removed(view, old, new));
    signals
}

/// Tells clients the new parent of each node that moved to another.
fn moved(view: &View, old: &Tree, new: &Tree) -> Vec<Signal> {
    let mut signals = Vec::new();
    let mut pending = vec![NodeId::WINDOW];
    while let Some(id) = pending.pop() {
        pending.extend(new.children(id).iter().rev());
        let parent = new.parent(id);
        // A list item that moves into a menu becomes a menu item, and the cached role must too;
        // libatspi also keeps the interfaces it was told with an event.
        if let (Some(before), Some(now)) = (old.get(id), new.get(id)) {
            let target = |node: &Node| Target {
                object: Object::Node(id),
                id,
                node: Cow::Owned(node.clone()),
            };
            let (before, now) = (target(before), target(now));
            let is = role_of(new, &now).0;
            let offers = interfaces(new, &now);
            if role_of(old, &before).0 != is || interfaces(old, &before) != offers {
                let role = i32::try_from(is).unwrap_or(0);
                let body = with_properties(
                    "accessible-role",
                    0,
                    0,
                    "i",
                    |w| w.i32(role),
                    |w| {
                        w.structure(|w| {
                            w.str("interfaces");
                            w.variant("as", |w| {
                                w.array("s", |w| offers.iter().for_each(|name| w.str(name)));
                            });
                        });
                    },
                );
                signals.push(object_event(id, "PropertyChange", body));
            }
        }
        if old.get(id).is_some()
            && old.parent(id) != parent
            && let Some(parent) = parent
        {
            let body = details("accessible-parent", 0, 0, "(so)", |w| {
                node_reference(w, view, parent);
            });
            signals.push(object_event(id, "PropertyChange", body));
        }
    }
    signals
}

/// Tells clients that keep objects that those of nodes gone stand for nothing now.
fn removed(view: &View, old: &Tree, new: &Tree) -> Vec<Signal> {
    let mut signals = Vec::new();
    let mut pending = vec![NodeId::WINDOW];
    while let Some(id) = pending.pop() {
        pending.extend(old.children(id).iter().rev());
        if new.get(id).is_none() {
            let body = Body::with("(so)", |w| node_reference(w, view, id));
            signals.push(event(
                CACHE_PATH.to_owned(),
                CACHE,
                "RemoveAccessible",
                body,
            ));
        }
    }
    signals
}

fn text_of(tree: &Tree, id: NodeId) -> Option<&str> {
    tree.get(id)?.text.as_ref().map(|text| text.layout.text())
}

/// Tells the children that went and came.
fn children_changed(
    view: &View,
    id: NodeId,
    old: &[NodeId],
    new: &[NodeId],
    signals: &mut Vec<Signal>,
) {
    for (operation, index, child) in child_steps(old, new) {
        let index = i32::try_from(index).unwrap_or(i32::MAX);
        let body = details(operation, index, 0, "(so)", |w| {
            node_reference(w, view, child);
        });
        signals.push(object_event(id, "ChildrenChanged", body));
    }
}

/// Removals and additions that turn one list of children into the other, each at the index it
/// has when told: clients that keep a copy of the list apply them in order.
pub(super) fn child_steps(old: &[NodeId], new: &[NodeId]) -> Vec<(&'static str, usize, NodeId)> {
    let kept: HashSet<NodeId> = new.iter().copied().collect();
    let mut steps = Vec::new();
    let mut list: Vec<NodeId> = Vec::with_capacity(old.len());
    // From the end, so the indices of those still to go do not move.
    for (index, &child) in old.iter().enumerate().rev() {
        if !kept.contains(&child) {
            steps.push(("remove", index, child));
        }
    }
    list.extend(old.iter().copied().filter(|child| kept.contains(child)));
    for (index, &child) in new.iter().enumerate() {
        if list.get(index) == Some(&child) {
            continue;
        }
        // Before `index`, the list is already the new one: a child that moved is after it.
        if let Some(at) = list.iter().skip(index).position(|&c| c == child) {
            steps.push(("remove", index + at, child));
            list.remove(index + at);
        }
        steps.push(("add", index, child));
        list.insert(index, child);
    }
    steps
}

/// Tells what was deleted and inserted.
fn text_changed(id: NodeId, before: &str, now: &str, signals: &mut Vec<Signal>) {
    let (start, deleted, inserted) = text_edit(before, now);
    for (detail, text) in [("delete", deleted), ("insert", inserted)] {
        if !text.is_empty() {
            let body = details(detail, start, len(text), "s", |w| w.str(text));
            signals.push(object_event(id, "TextChanged", body));
        }
    }
}

/// Where two texts start to differ, in characters, and what stands there in each: the stretch
/// between what they have in common at the start and at the end.
pub(super) fn text_edit<'a>(before: &'a str, now: &'a str) -> (i32, &'a str, &'a str) {
    let prefix: usize = before
        .chars()
        .zip(now.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let suffix: usize = before[prefix..]
        .chars()
        .rev()
        .zip(now[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    (
        chars(before, prefix),
        &before[prefix..before.len() - suffix],
        &now[prefix..now.len() - suffix],
    )
}

fn selection_changed(id: NodeId, before: &Node, now: &Node, signals: &mut Vec<Signal>) {
    let (Some(old), Some(new)) = (&before.text, &now.text) else {
        return;
    };
    let (old_text, new_text) = (old.layout.text(), new.layout.text());
    let caret = chars(new_text, new.focus);
    if caret != chars(old_text, old.focus) || old_text != new_text {
        let body = details("", caret, 0, "i", |w| w.i32(caret));
        signals.push(object_event(id, "TextCaretMoved", body));
    }
    let (old_range, new_range) = (old.selection(), new.selection());
    let was = char_range(old_text, &old_range);
    let is = char_range(new_text, &new_range);
    if was != is && (!old_range.is_empty() || !new_range.is_empty()) {
        let body = details("", 0, 0, "i", |w| w.i32(0));
        signals.push(object_event(id, "TextSelectionChanged", body));
    }
}

/// Tells the states that changed on nodes in both trees, then focus: where it left, then where
/// it went.
fn states_changed(view: &View, old: &Tree, new: &Tree) -> Vec<Signal> {
    let mut signals = Vec::new();
    let focus = 1 << state::FOCUSED;
    let mut pending = vec![NodeId::WINDOW];
    while let Some(id) = pending.pop() {
        pending.extend(new.children(id).iter().rev());
        let (Some(before), Some(now)) = (old.get(id), new.get(id)) else {
            continue;
        };
        let (was, is) = (states(view, old, id, before), states(view, new, id, now));
        let changed = (was ^ is) & !focus;
        for (state, name) in TOLD {
            if changed & (1 << state) != 0 {
                signals.push(state_event(id, name, is & (1 << state) != 0));
            }
        }
    }
    let (left, came) = (old.focus(), new.focus());
    if view.focused && left != came {
        if let Some(left) = left.filter(|&id| new.get(id).is_some()) {
            signals.push(state_event(left, "focused", false));
        }
        if let Some(came) = came {
            signals.push(state_event(came, "focused", true));
        }
    }
    signals
}

/// What tells that the window gained or lost keyboard focus.
pub(super) fn focus_changed(view: &View, focused: bool) -> Vec<Signal> {
    let window = path(NodeId::WINDOW);
    let member = if focused { "Activate" } else { "Deactivate" };
    let title = view.title.clone();
    let mut signals = vec![
        event(
            window.clone(),
            EVENT_WINDOW,
            member,
            details("", 0, 0, "s", |w| w.str(&title)),
        ),
        state_event(NodeId::WINDOW, "active", focused),
    ];
    if let Some(id) = view.tree.focus() {
        let signal = state_event(id, "focused", focused);
        if focused {
            signals.push(signal);
        } else {
            signals.insert(0, signal);
        }
    }
    signals
}

/// What tells that a node has focus.
pub(super) fn focused(id: NodeId) -> Vec<Signal> {
    vec![state_event(id, "focused", true)]
}

/// What tells that the window has another title.
pub(super) fn title_changed(view: &View) -> Vec<Signal> {
    let title = view.title.clone();
    let name = |path: String| {
        let body = details("accessible-name", 0, 0, "s", |w| w.str(&title));
        event(path, EVENT_OBJECT, "PropertyChange", body)
    };
    let mut signals = vec![name(ROOT.to_owned())];
    if view
        .tree
        .get(NodeId::WINDOW)
        .is_none_or(|node| node.name.is_empty())
    {
        signals.push(name(path(NodeId::WINDOW)));
    }
    signals
}

/// What has a screen reader say something, after what it is saying.
pub(super) fn announcement(text: &str) -> Vec<Signal> {
    // 1: polite, as `AtspiLive` numbers it.
    let body = details("", 1, 0, "s", |w| w.str(text));
    vec![object_event(NodeId::WINDOW, "Announcement", body)]
}
