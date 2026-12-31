//! Clients on a private bus asking a bridge, as Orca would, and the desktop's side of it.

use std::cell::Cell;
use std::ops::Range;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;

use super::serve::{child_steps, text_edit};
use super::*;
use crate::access::{Action, Event, Node, Role, Text, TextLayout, TextUnit};
use crate::dbus::tests::Bus;
use crate::dbus::{METHOD_CALL, METHOD_RETURN, Message, Reader};
use crate::window::Rect;

thread_local! {
    /// The session bus of the next window of the thread.
    pub(super) static SESSION: Cell<Option<String>> = const { Cell::new(None) };
}

const LONG: Duration = Duration::from_secs(10);
const SHORT: Duration = Duration::from_millis(300);

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const COMPONENT: &str = "org.a11y.atspi.Component";
const TEXT: &str = "org.a11y.atspi.Text";
const EDITABLE: &str = "org.a11y.atspi.EditableText";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const PEER: &str = "org.freedesktop.DBus.Peer";

const SCREEN: u32 = 0;
const WINDOW: u32 = 1;
const WORD_START: u32 = 1;

const FOCUSED: u32 = 12;
const FOCUSABLE: u32 = 11;
const CHECKED: u32 = 4;
const COLLAPSED: u32 = 5;
const EXPANDABLE: u32 = 9;
const ENABLED: u32 = 8;
const CHECKABLE: u32 = 41;
const HAS_POPUP: u32 = 42;

/// The desktop on a private bus: its accessibility status, its accessibility bus, which is the
/// same bus, and the registry that programs put themselves in.
struct Desktop {
    bus: Bus,
    /// The names of the programs that put themselves in the desktop's tree.
    plugs: Receiver<String>,
    plug: Sender<String>,
    /// The registry's connection, to end it.
    registry: Mutex<UnixStream>,
    enabled: bool,
    screen_reader: Option<bool>,
}

impl Desktop {
    /// None without `dbus-daemon`. Accessibility is on from the start, or once a client calls
    /// `Enable` on the desktop. A desktop may also say whether a screen reader runs.
    fn start(enabled: bool, screen_reader: Option<bool>) -> Option<Self> {
        Self::refusing(enabled, screen_reader, 0)
    }

    /// A desktop whose registry turns the first programs away.
    fn refusing(enabled: bool, screen_reader: Option<bool>, refusals: u32) -> Option<Self> {
        let bus = Bus::start()?;
        let (plug, plugs) = channel();
        let registry = serve_desktop(&bus.address, &plug, enabled, screen_reader, refusals);
        Some(Self {
            bus,
            plugs,
            plug,
            registry: Mutex::new(registry),
            enabled,
            screen_reader,
        })
    }

    /// Starts the registry again, with no programs in its tree, as after a crash: at once, or
    /// once the bus told that the one before is gone.
    fn restart_registry(&self, gap: bool) {
        if gap {
            let mut watch = self.connect();
            let rule = format!(
                "type='signal',member='NameOwnerChanged',arg0='{}'",
                REGISTRY.name
            );
            let serial = watch
                .call(dbus::BUS, "AddMatch", &Body::default().str(&rule))
                .expect("sent");
            watch.reply(serial);
            let registry = self.registry.lock().expect("the registry");
            registry.shutdown(Shutdown::Both).expect("ended");
            while watch.receive().expect("the owner goes").member.as_deref()
                != Some("NameOwnerChanged")
            {}
        }
        let next = serve_desktop(
            &self.bus.address,
            &self.plug,
            self.enabled,
            self.screen_reader,
            0,
        );
        let before = std::mem::replace(&mut *self.registry.lock().expect("the registry"), next);
        let _ = before.shutdown(Shutdown::Both);
    }

    /// A connection that gives up waiting, rather than hang a test.
    fn connect(&self) -> Connection {
        let stream = dbus::connect(&self.bus.address).expect("connected");
        stream.set_read_timeout(Some(LONG)).expect("a timeout");
        Connection::open(stream).expect("joined")
    }
}

/// The desktop's side: the launcher of the accessibility bus and its registry, on one
/// connection, until it ends. Returns the connection, to end it.
fn serve_desktop(
    address: &str,
    plug: &Sender<String>,
    enabled: bool,
    screen_reader: Option<bool>,
    mut refusals: u32,
) -> UnixStream {
    let stream = dbus::connect(address).expect("connected");
    let end = stream.try_clone().expect("a copy");
    let mut desktop = Connection::open(stream).expect("joined");
    // Queued behind a registry that runs, it takes over once that one ends.
    desktop.own(A11Y_BUS.name);
    desktop.own(REGISTRY.name);
    let address = address.to_owned();
    let plug = plug.clone();
    thread::spawn(move || {
        let mut embedded = None;
        while let Ok(call) = desktop.receive() {
            if call.kind != METHOD_CALL {
                continue;
            }
            let answer = match call.member.as_deref() {
                Some("Get") => {
                    let property = call.body("ss").and_then(|mut body| {
                        body.str()?;
                        body.str().map(str::to_owned)
                    });
                    let value = match property.as_deref() {
                        Some("IsEnabled") => Some(enabled),
                        _ => screen_reader,
                    };
                    // As at-spi2-core's launcher, which has no `ScreenReaderEnabled`.
                    value
                        .map(|on| Body::with("v", |w| w.variant("b", |w| w.bool(on))))
                        .ok_or("org.freedesktop.DBus.Error.UnknownProperty")
                }
                Some("GetAddress") => Ok(Body::default().str(&address)),
                Some("Embed") if refusals > 0 => {
                    refusals -= 1;
                    Err("org.freedesktop.DBus.Error.Failed")
                }
                Some("Embed") => {
                    let name = call.body("(so)").and_then(|mut body| {
                        body.structure()?;
                        body.str().map(str::to_owned)
                    });
                    embedded = name;
                    Ok(Body::with("(so)", |w| reference(w, REGISTRY.name, ROOT)))
                }
                Some("Enable") => {
                    let changed = Body::with("sa{sv}as", |w| {
                        w.str("org.a11y.Status");
                        w.array("{sv}", |w| {
                            w.structure(|w| {
                                w.str("IsEnabled");
                                w.variant("b", |w| w.bool(true));
                            });
                        });
                        w.array("s", |_| {});
                    });
                    let signal =
                        desktop.emit(STATUS.path, STATUS.interface, "PropertiesChanged", &changed);
                    signal.map(|()| Body::default()).map_err(|_| "")
                }
                _ => Err("org.freedesktop.DBus.Error.UnknownMethod"),
            };
            if desktop
                .answer(&call, answer.as_ref().map_err(|e| *e))
                .is_err()
            {
                break;
            }
            // Told once the program has its answer.
            if let Some(name) = embedded.take() {
                let _ = plug.send(name);
            }
        }
    });
    end
}

/// The window's side: its bridge, and what clients asked of it.
struct Window {
    bridge: Arc<Bridge>,
    asked: Receiver<Event>,
    /// Actions taken but not handled yet, while the window holds them.
    held: Arc<Mutex<Option<u32>>>,
}

impl Window {
    /// A window that gives `tree` when a client first asks. It is in the desktop's tree once
    /// the desktop has accessibility on.
    fn open(desktop: &Desktop, tree: fn() -> Tree) -> Self {
        let address = desktop.bus.address.clone();
        let (nudge, nudges) = channel();
        let bridge = Arc::new(Bridge::with(
            move || dbus::connect(&address),
            move || {
                let _ = nudge.send(());
            },
        ));
        bridge.set_title("Duydaş");
        let window = Arc::downgrade(&bridge);
        let (tell, asked) = channel();
        let held = Arc::new(Mutex::new(None));
        let holding = Arc::clone(&held);
        // The window's loop, which the bridge wakes.
        thread::spawn(move || {
            while nudges.recv().is_ok() {
                let Some(bridge) = window.upgrade() else {
                    break;
                };
                for event in bridge.take() {
                    if event == Event::Activated {
                        bridge.set_tree(tree());
                    }
                    if matches!(event, Event::Action(..)) {
                        match holding.lock().expect("held").as_mut() {
                            Some(count) => *count += 1,
                            None => bridge.handled(),
                        }
                    }
                    let _ = tell.send(event);
                }
            }
        });
        Self {
            bridge,
            asked,
            held,
        }
    }

    fn next(&self) -> Event {
        self.asked.recv_timeout(LONG).expect("asked")
    }

    /// Takes actions without handling them, until `handle`.
    fn hold(&self) {
        *self.held.lock().expect("held") = Some(0);
    }

    /// Handles the actions held, and those after.
    fn handle(&self) {
        let held = self.held.lock().expect("held").take();
        for _ in 0..held.unwrap_or(0) {
            self.bridge.handled();
        }
    }
}

/// A screen reader: it asks the program's objects, and hears their signals.
struct Client {
    bus: Connection,
    name: String,
    heard: Vec<Message>,
}

impl Client {
    fn new(desktop: &Desktop, name: String) -> Self {
        Self {
            bus: desktop.connect(),
            name,
            heard: Vec::new(),
        }
    }

    fn call(&mut self, path: &str, interface: &str, member: &str, body: &Body) -> Message {
        let target = dbus::Target {
            name: &self.name,
            path,
            interface,
        };
        let serial = self.bus.call(target, member, body).expect("sent");
        loop {
            let message = self.bus.receive().expect("an answer");
            if message.reply_to == Some(serial) {
                return message;
            }
            if message.kind == dbus::SIGNAL {
                self.heard.push(message);
            }
        }
    }

    /// The answer to a call that succeeds, to read.
    fn ok(&mut self, path: &str, interface: &str, member: &str, body: &Body) -> Message {
        let answer = self.call(path, interface, member, body);
        assert_eq!(answer.kind, METHOD_RETURN, "{member} on {path}: {answer:?}");
        answer
    }

    fn property(&mut self, path: &str, interface: &str, name: &str) -> Message {
        let body = Body::default().str(interface).str(name);
        self.ok(path, PROPERTIES, "Get", &body)
    }

    fn listen(&mut self) {
        let rule = format!("type='signal',sender='{}'", self.name);
        let serial = self
            .bus
            .call(BUS, "AddMatch", &Body::default().str(&rule))
            .expect("sent");
        while self.bus.receive().expect("an answer").reply_to != Some(serial) {}
    }

    /// The events heard since the last call, as text: what was sent before an answer comes
    /// before it.
    fn events(&mut self) -> Vec<String> {
        self.ok(ROOT, PEER, "Ping", &Body::default());
        std::mem::take(&mut self.heard).iter().map(event).collect()
    }
}

/// An event as `member path detail one two value`.
fn event(message: &Message) -> String {
    let path = message.path.as_deref().unwrap_or_default();
    let path = path.strip_prefix(NODES).unwrap_or(path);
    if message.member.as_deref() == Some("RemoveAccessible") {
        let gone = read(message, "(so)", |body| {
            body.structure()?;
            body.str()?;
            body.str()
                .map(|path| path.strip_prefix(NODES).unwrap_or(path).to_owned())
        });
        return format!("RemoveAccessible {gone}");
    }
    let mut body = message
        .body("siiva{sv}")
        .unwrap_or_else(|| panic!("an event: {message:?}"));
    let (detail, one, two) = (body.str(), body.i32(), body.i32());
    let value = match body.variant().expect("a value") {
        "s" => body.str().map(str::to_owned),
        "i" => body.i32().map(|value| value.to_string()),
        "(so)" => {
            body.structure();
            body.str();
            body.str()
                .map(|path| path.strip_prefix(NODES).unwrap_or(path).to_owned())
        }
        other => Some(format!("<{other}>")),
    };
    // What the event tells clients to keep, if anything.
    let mut kept = String::new();
    let end = body.array("{sv}").expect("properties");
    while body.at() < end {
        body.structure().expect("an entry");
        let key = body.str().expect("a key");
        assert_eq!(body.variant(), Some("as"), "{key}");
        let names = body.array("s").expect("names");
        let mut list = Vec::new();
        while body.at() < names {
            let name = body.str().expect("a name");
            list.push(name.strip_prefix("org.a11y.atspi.").unwrap_or(name));
        }
        kept.push_str(&format!(" {key}={}", list.join(",")));
    }
    let member = message.member.as_deref().unwrap_or_default();
    format!(
        "{member} {path} {} {} {} {}{kept}",
        detail.expect("a detail"),
        one.expect("a number"),
        two.expect("a number"),
        value.expect("a value"),
    )
}

fn node(id: u64) -> String {
    path(NodeId(id))
}

fn read<'a, T>(
    message: &'a Message,
    signature: &str,
    read: impl FnOnce(&mut Reader<'a>) -> Option<T>,
) -> T {
    let mut body = message.body(signature).expect("the signature");
    read(&mut body).expect("the values")
}

fn string(message: &Message) -> String {
    read(message, "s", |body| body.str().map(str::to_owned))
}

fn boolean(message: &Message) -> bool {
    read(message, "b", Reader::bool)
}

fn number(message: &Message) -> i32 {
    read(message, "i", Reader::i32)
}

/// What a property is, as text.
fn value(message: &Message) -> String {
    read(message, "v", |body| match body.variant()? {
        "s" => body.str().map(str::to_owned),
        "i" => body.i32().map(|value| value.to_string()),
        other => Some(format!("<{other}>")),
    })
}

fn references(message: &Message) -> Vec<(String, String)> {
    read(message, "a(so)", |body| {
        let end = body.array("(so)")?;
        let mut list = Vec::new();
        while body.at() < end {
            body.structure()?;
            list.push((body.str()?.to_owned(), body.str()?.to_owned()));
        }
        Some(list)
    })
}

fn states(message: &Message) -> u64 {
    read(message, "au", |body| {
        let end = body.array("u")?;
        let (low, high) = (body.u32()?, body.u32()?);
        (body.at() == end).then_some(u64::from(low) | (u64::from(high) << 32))
    })
}

fn has(set: u64, state: u32) -> bool {
    set & (1 << state) != 0
}

fn attributes(message: &Message) -> Vec<(String, String)> {
    read(message, "a{ss}", |body| {
        let end = body.array("{ss}")?;
        let mut list = Vec::new();
        while body.at() < end {
            body.structure()?;
            list.push((body.str()?.to_owned(), body.str()?.to_owned()));
        }
        Some(list)
    })
}

fn four(message: &Message, signature: &str) -> [i32; 4] {
    read(message, signature, |body| {
        if signature.starts_with('(') {
            body.structure()?;
        }
        Some([body.i32()?, body.i32()?, body.i32()?, body.i32()?])
    })
}

/// Text of one line, every character 10 pixels wide, from (10, 90): offsets are bytes, places
/// are characters.
#[derive(Debug)]
struct Mono(&'static str);

impl Mono {
    fn starts_of(&self, unit: TextUnit) -> Vec<usize> {
        let text = self.0;
        match unit {
            TextUnit::Character => text.char_indices().map(|(at, _)| at).collect(),
            TextUnit::Word => std::iter::once(0)
                .chain(text.match_indices(' ').map(|(at, _)| at + 1))
                .collect(),
            _ => vec![0],
        }
    }

    fn column(&self, at: usize) -> i32 {
        i32::try_from(self.0[..at].chars().count()).expect("short")
    }
}

impl TextLayout for Mono {
    fn text(&self) -> &str {
        self.0
    }
    fn starts(&self, unit: TextUnit, at: usize) -> bool {
        self.starts_of(unit).contains(&at)
    }
    fn next(&self, unit: TextUnit, at: usize) -> usize {
        let starts = self.starts_of(unit).into_iter();
        starts
            .into_iter()
            .find(|&start| start > at)
            .unwrap_or(self.0.len())
    }
    fn previous(&self, unit: TextUnit, at: usize) -> usize {
        let starts = self.starts_of(unit).into_iter().rev();
        starts.into_iter().find(|&start| start < at).unwrap_or(0)
    }
    fn rects(&self, range: Range<usize>) -> Vec<Rect> {
        let (from, to) = (self.column(range.start), self.column(range.end));
        (from < to)
            .then(|| Rect {
                x: 10 + from * 10,
                y: 90,
                width: u32::try_from(to - from).expect("forward") * 10,
                height: 20,
            })
            .into_iter()
            .collect()
    }
    fn offset_at(&self, x: i32, _: i32) -> usize {
        let column = usize::try_from((x - 10).max(0) / 10).expect("positive");
        self.0
            .char_indices()
            .nth(column)
            .map_or(self.0.len(), |(at, _)| at)
    }
}

fn field(text: &'static str) -> Node {
    let mut node = Node::new(Role::TextInput).name("Mesaj");
    node.focusable = true;
    node.bounds = rect(10, 90, 300, 20);
    node.text = Some(Text {
        layout: Arc::new(Mono(text)),
        anchor: text.len(),
        focus: text.len(),
        composing: false,
    });
    node
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// A heading, a button, a field with the focus, a button that is off, a combo box, and a
/// check box that is off.
fn tree() -> Tree {
    let mut tree = Tree::new();
    let mut heading = Node::new(Role::Heading(1)).name("Duydaş");
    heading.bounds = rect(10, 10, 200, 30);
    let mut send = Node::new(Role::Button).name("Gönder");
    send.focusable = true;
    send.bounds = rect(10, 50, 80, 30);
    let mut delete = Node::new(Role::Button).name("Sil");
    delete.disabled = true;
    let mut language = Node::new(Role::ComboBox).name("Dil");
    language.focusable = true;
    language.value = Some("Türkçe".into());
    language.expanded = Some(false);
    let mut choice = Node::new(Role::CheckBox).name("Yazabilir");
    choice.checked = Some(false);
    for (id, node) in [
        (1, heading),
        (2, send),
        (3, field("ağaç ev")),
        (4, delete),
        (5, language),
        (10, choice),
    ] {
        assert!(tree.push(NodeId::WINDOW, NodeId(id), node));
    }
    tree.set_focus(Some(NodeId(3)));
    tree
}

/// A desktop with accessibility on and a window in its tree, and a screen reader for it.
fn open() -> Option<(Desktop, Window, Client)> {
    let desktop = Desktop::start(true, None)?;
    let window = Window::open(&desktop, tree);
    let name = desktop
        .plugs
        .recv_timeout(LONG)
        .expect("in the desktop's tree");
    let mut client = Client::new(&desktop, name);
    // The bridge read the registry's answer before this one's call. What the bus told the
    // client meanwhile is not the program's.
    client.ok(ROOT, PEER, "Ping", &Body::default());
    client.heard.clear();
    Some((desktop, window, client))
}

#[test]
fn screen_readers_read_the_tree() {
    let Some((_desktop, window, mut client)) = open() else {
        return;
    };
    let empty = Body::default();
    // The program, which a client reads without asking the window for its tree.
    let root = client.ok(ROOT, ACCESSIBLE, "GetChildren", &empty);
    assert_eq!(references(&root), [(client.name.clone(), node(0))]);
    let role = client.ok(ROOT, ACCESSIBLE, "GetRole", &empty);
    assert_eq!(read(&role, "u", Reader::u32), 75, "an application");
    let parent = client.property(ROOT, ACCESSIBLE, "Parent");
    assert_eq!(value(&parent), "<(so)>");
    assert!(
        window.asked.try_recv().is_err(),
        "nothing asked of the window yet"
    );

    // The window, which hears that a client asked, and gives its tree.
    let role = client.ok(&node(0), ACCESSIBLE, "GetRole", &empty);
    assert_eq!(window.next(), Event::Activated);
    assert_eq!(read(&role, "u", Reader::u32), 23, "a frame");
    let name = client.property(&node(0), ACCESSIBLE, "Name");
    assert_eq!(
        value(&name),
        "Duydaş",
        "the title, as the tree names nothing"
    );
    let children = client.ok(&node(0), ACCESSIBLE, "GetChildren", &empty);
    let paths: Vec<String> = references(&children).into_iter().map(|(_, p)| p).collect();
    assert_eq!(paths, [1, 2, 3, 4, 5, 10].map(node));
    let count = client.property(&node(0), ACCESSIBLE, "ChildCount");
    assert_eq!(value(&count), "6");
    let parent = client.ok(&node(3), ACCESSIBLE, "GetIndexInParent", &empty);
    assert_eq!(number(&parent), 2);

    let heading = client.ok(&node(1), ACCESSIBLE, "GetAttributes", &empty);
    assert!(attributes(&heading).contains(&("level".into(), "1".into())));
    let language = client.ok(&node(5), ACCESSIBLE, "GetAttributes", &empty);
    assert!(attributes(&language).contains(&("valuetext".into(), "Türkçe".into())));
    let combo = states(&client.ok(&node(5), ACCESSIBLE, "GetState", &empty));
    assert!(has(combo, EXPANDABLE) && has(combo, COLLAPSED) && has(combo, HAS_POPUP));
    let delete = states(&client.ok(&node(4), ACCESSIBLE, "GetState", &empty));
    assert!(
        !has(delete, ENABLED) && !has(delete, FOCUSABLE),
        "{delete:b}"
    );

    let role = client.ok(&node(10), ACCESSIBLE, "GetRole", &empty);
    assert_eq!(read(&role, "u", Reader::u32), 7, "a check box");
    let choice = states(&client.ok(&node(10), ACCESSIBLE, "GetState", &empty));
    assert!(has(choice, CHECKABLE) && !has(choice, CHECKED));

    // Focus is the field's only while the window has it.
    let field = states(&client.ok(&node(3), ACCESSIBLE, "GetState", &empty));
    assert!(has(field, FOCUSABLE) && !has(field, FOCUSED), "{field:b}");
    window.bridge.set_focused(true);
    let field = states(&client.ok(&node(3), ACCESSIBLE, "GetState", &empty));
    assert!(has(field, FOCUSED), "{field:b}");

    let interfaces = client.ok(&node(3), ACCESSIBLE, "GetInterfaces", &empty);
    let interfaces = read(&interfaces, "as", |body| {
        let end = body.array("s")?;
        let mut list = Vec::new();
        while body.at() < end {
            list.push(body.str()?.to_owned());
        }
        Some(list)
    });
    assert!(interfaces.contains(&TEXT.into()) && interfaces.contains(&EDITABLE.into()));

    // Text, in characters.
    let all = Body::with("ii", |w| {
        w.i32(0);
        w.i32(-1);
    });
    assert_eq!(
        string(&client.ok(&node(3), TEXT, "GetText", &all)),
        "ağaç ev"
    );
    let count = client.property(&node(3), TEXT, "CharacterCount");
    assert_eq!(value(&count), "7");
    let caret = client.property(&node(3), TEXT, "CaretOffset");
    assert_eq!(value(&caret), "7");
    let at = |offset: i32, kind: u32| {
        Body::with("iu", |w| {
            w.i32(offset);
            w.u32(kind);
        })
    };
    let word = client.ok(&node(3), TEXT, "GetTextAtOffset", &at(1, WORD_START));
    let word = read(&word, "sii", |body| {
        Some((body.str()?.to_owned(), body.i32()?, body.i32()?))
    });
    assert_eq!(word, ("ağaç ".to_owned(), 0, 5));
    let after = client.ok(&node(3), TEXT, "GetTextAfterOffset", &at(1, WORD_START));
    assert_eq!(
        read(&after, "sii", |body| body.str().map(str::to_owned)),
        "ev"
    );
    let character = client.ok(
        &node(3),
        TEXT,
        "GetCharacterAtOffset",
        &Body::with("i", |w| w.i32(1)),
    );
    assert_eq!(
        number(&character),
        i32::try_from(u32::from('ğ')).expect("small")
    );

    // Places: in the window, and on the screen once the window says where it is.
    let extents = client.ok(&node(3), TEXT, "GetCharacterExtents", &at(1, WINDOW));
    assert_eq!(four(&extents, "iiii"), [20, 90, 10, 20]);
    window.bridge.set_origin(Some((100, 200)));
    let extents = client.ok(&node(3), TEXT, "GetCharacterExtents", &at(1, SCREEN));
    assert_eq!(four(&extents, "iiii"), [120, 290, 10, 20]);
    let button = client.ok(
        &node(2),
        COMPONENT,
        "GetExtents",
        &Body::default().u32(SCREEN),
    );
    assert_eq!(four(&button, "(iiii)"), [110, 250, 80, 30]);
    let point = Body::with("iiu", |w| {
        w.i32(125);
        w.i32(295);
        w.u32(SCREEN);
    });
    let offset = client.ok(&node(3), TEXT, "GetOffsetAtPoint", &point);
    assert_eq!(number(&offset), 1);
    let hit = client.ok(&node(0), COMPONENT, "GetAccessibleAtPoint", &point);
    let hit = read(&hit, "(so)", |body| {
        body.structure()?;
        body.str()?;
        body.str().map(str::to_owned)
    });
    assert_eq!(hit, node(3));

    // No cache: clients ask the objects.
    let cache = client.ok(
        "/org/a11y/atspi/cache",
        "org.a11y.atspi.Cache",
        "GetItems",
        &empty,
    );
    let items = read(&cache, "a((so)(so)(so)iiassusau)", |body| {
        let end = body.array("((so)(so)(so)iiassusau)")?;
        Some(end - body.at())
    });
    assert_eq!(items, 0);

    // What is not there.
    let gone = client.call(&node(99), ACCESSIBLE, "GetRole", &empty);
    assert_eq!(
        gone.error.as_deref(),
        Some("org.freedesktop.DBus.Error.UnknownObject")
    );
    let no_text = client.call(&node(2), TEXT, "GetText", &all);
    assert_eq!(
        no_text.error.as_deref(),
        Some("org.freedesktop.DBus.Error.UnknownMethod")
    );
    let wrong = client.call(&node(3), TEXT, "GetText", &empty);
    assert_eq!(
        wrong.error.as_deref(),
        Some("org.freedesktop.DBus.Error.InvalidArgs")
    );
}

#[test]
fn screen_readers_ask_the_window_to_act() {
    let Some((_desktop, window, mut client)) = open() else {
        return;
    };
    let first = Body::with("i", |w| w.i32(0));
    let name = client.ok(&node(2), ACTION, "GetName", &first);
    assert_eq!(window.next(), Event::Activated);
    assert_eq!(string(&name), "click");
    assert_eq!(value(&client.property(&node(2), ACTION, "NActions")), "1");

    // Refused at once: nothing reaches the window.
    assert!(
        !boolean(&client.ok(&node(4), ACTION, "DoAction", &first)),
        "off"
    );
    let empty = Body::default();
    assert!(
        !boolean(&client.ok(&node(1), COMPONENT, "GrabFocus", &empty)),
        "a heading"
    );
    window.bridge.set_composing(true);
    let text = Body::default().str("merhaba");
    assert!(
        !boolean(&client.ok(&node(3), EDITABLE, "SetTextContents", &text)),
        "composing"
    );
    window.bridge.set_composing(false);
    let before = Body::with("i", |w| w.i32(-1));
    assert!(
        !boolean(&client.ok(&node(3), TEXT, "SetCaretOffset", &before)),
        "before the text"
    );
    let character = client.ok(&node(3), TEXT, "GetCharacterAtOffset", &before);
    assert_eq!(number(&character), 0, "no character before the text");
    let pair = |start: i32, end: i32| {
        Body::with("ii", |w| {
            w.i32(start);
            w.i32(end);
        })
    };
    let text = client.ok(&node(3), TEXT, "GetText", &pair(-1, 3));
    assert_eq!(string(&text), "", "a range from before the text");
    let text = client.ok(&node(3), TEXT, "GetText", &pair(1, -1));
    assert_eq!(string(&text), "ğaç ev", "-1 is the end");
    assert!(
        !boolean(&client.ok(&node(3), EDITABLE, "DeleteText", &pair(1, -2))),
        "a range to no end"
    );

    let mut expect = |path: String, interface: &str, member: &str, body: Body, action: Action| {
        assert!(
            boolean(&client.ok(&path, interface, member, &body)),
            "{member} on {path}"
        );
        let id = NodeId(path[NODES.len()..].parse().expect("a node"));
        assert_eq!(window.next(), Event::Action(id, action), "{member}");
    };
    expect(node(2), ACTION, "DoAction", first, Action::Press);
    expect(
        node(5),
        ACTION,
        "DoAction",
        Body::with("i", |w| w.i32(0)),
        Action::Expand,
    );
    let first_of = Body::with("i", |w| w.i32(0));
    expect(node(10), ACTION, "DoAction", first_of, Action::Press);
    expect(
        node(2),
        COMPONENT,
        "GrabFocus",
        Body::default(),
        Action::Focus,
    );
    expect(
        node(2),
        COMPONENT,
        "ScrollTo",
        Body::default().u32(6),
        Action::Reveal,
    );
    // Offsets in characters become bytes, and edits whole texts. Until the window handles an
    // edit, the next builds on it, even past a tree made before.
    window.hold();
    expect(
        node(3),
        EDITABLE,
        "SetTextContents",
        Body::default().str("merhaba"),
        Action::SetText("merhaba".into()),
    );
    // An edit that follows builds on the one before, until the window shows it.
    let more = Body::with("isi", |w| {
        w.i32(7);
        w.str("!");
        w.i32(-1);
    });
    expect(
        node(3),
        EDITABLE,
        "InsertText",
        more,
        Action::SetText("merhaba!".into()),
    );
    window.bridge.set_tree(tree());
    let after = Body::with("isi", |w| {
        w.i32(8);
        w.str("?");
        w.i32(-1);
    });
    expect(
        node(3),
        EDITABLE,
        "InsertText",
        after,
        Action::SetText("merhaba!?".into()),
    );
    // Once handled, a tree shows what the window made of an edit.
    let shown = || {
        window.handle();
        window.bridge.set_tree(tree());
        window.hold();
    };
    shown();
    let insert = Body::with("isi", |w| {
        w.i32(4);
        w.str("çok yeşil");
        w.i32(4);
    });
    expect(
        node(3),
        EDITABLE,
        "InsertText",
        insert,
        Action::SetText("ağaççok ev".into()),
    );
    shown();
    let delete = Body::with("ii", |w| {
        w.i32(0);
        w.i32(5);
    });
    expect(
        node(3),
        EDITABLE,
        "DeleteText",
        delete,
        Action::SetText("ev".into()),
    );
    shown();
    let caret = Body::with("i", |w| w.i32(2));
    let at = Action::SetSelection {
        anchor: 3,
        focus: 3,
    };
    expect(node(3), TEXT, "SetCaretOffset", caret, at);
    let select = Body::with("iii", |w| {
        w.i32(0);
        w.i32(1);
        w.i32(4);
    });
    let range = Action::SetSelection {
        anchor: 1,
        focus: 6,
    };
    expect(node(3), TEXT, "SetSelection", select, range);
    // Clearing the selection leaves the caret where it was last asked to go, not where the tree
    // still shows it.
    let collapse = Action::SetSelection {
        anchor: 6,
        focus: 6,
    };
    let first = Body::with("i", |w| w.i32(0));
    expect(node(3), TEXT, "RemoveSelection", first, collapse);
    for (start, end) in [(3, 1), (2, 2)] {
        assert!(
            !boolean(&client.ok(&node(3), EDITABLE, "DeleteText", &pair(start, end))),
            "nothing to delete from {start} to {end}"
        );
    }
    let scroll = Body::with("iiu", |w| {
        w.i32(0);
        w.i32(-2);
        w.u32(6);
    });
    assert!(
        !boolean(&client.ok(&node(3), TEXT, "ScrollSubstringTo", &scroll)),
        "a range to no end"
    );
}

#[test]
fn screen_readers_hear_what_changes() {
    let Some((_desktop, window, mut client)) = open() else {
        return;
    };
    client.listen();
    client.ok(&node(0), ACCESSIBLE, "GetRole", &Body::default());
    assert_eq!(window.next(), Event::Activated);
    assert_eq!(
        client.events(),
        Vec::<String>::new(),
        "the first tree is not a change"
    );

    window.bridge.set_focused(true);
    assert_eq!(
        client.events(),
        [
            "Activate 0  0 0 Duydaş",
            "StateChanged 0 active 1 0 0",
            "StateChanged 3 focused 1 0 0",
        ]
    );

    let mut next = tree();
    next.get_mut(NodeId(2)).expect("a button").name = "Yolla".into();
    *next.get_mut(NodeId(3)).expect("a field") = field("ağaç evi");
    next.get_mut(NodeId(5)).expect("a combo box").expanded = Some(true);
    next.get_mut(NodeId(10)).expect("a check box").checked = Some(true);
    let mut new = Node::new(Role::Text).name("Yeni");
    new.bounds = rect(0, 0, 1, 1);
    assert!(next.push(NodeId::WINDOW, NodeId(6), new));
    next.set_focus(Some(NodeId(2)));
    window.bridge.set_tree(next);
    let events = client.events();
    for expected in [
        "ChildrenChanged 0 add 6 0 6",
        "PropertyChange 2 accessible-name 0 0 Yolla",
        "TextChanged 3 insert 7 1 i",
        "TextCaretMoved 3  8 0 8",
        "StateChanged 5 expanded 1 0 0",
        "StateChanged 5 collapsed 0 0 0",
        "StateChanged 10 checked 1 0 0",
    ] {
        assert!(
            events.contains(&expected.to_owned()),
            "{expected} in {events:#?}"
        );
    }
    let focus = |what: &str| events.iter().position(|event| event == what);
    let (left, came) = (
        focus("StateChanged 3 focused 0 0 0"),
        focus("StateChanged 2 focused 1 0 0"),
    );
    assert!(left.is_some() && left < came, "{events:#?}");
    assert_eq!(
        events.first().map(String::as_str),
        Some("ChildrenChanged 0 add 6 0 6")
    );

    window.bridge.announce("Gönderildi");
    assert_eq!(client.events(), ["Announcement 0  1 0 Gönderildi"]);
    window.bridge.set_title("Sohbet");
    assert_eq!(
        client.events(),
        [
            "PropertyChange root accessible-name 0 0 Sohbet",
            "PropertyChange 0 accessible-name 0 0 Sohbet",
        ]
    );
    window.bridge.set_focused(false);
    assert_eq!(
        client.events(),
        [
            "StateChanged 2 focused 0 0 0",
            "Deactivate 0  0 0 Sohbet",
            "StateChanged 0 active 0 0 0",
        ]
    );
}

#[test]
fn screen_readers_hear_nodes_move_and_go() {
    let Some((_desktop, window, mut client)) = open() else {
        return;
    };
    client.listen();
    client.ok(&node(0), ACCESSIBLE, "GetRole", &Body::default());
    assert_eq!(window.next(), Event::Activated);
    assert_eq!(client.events(), Vec::<String>::new());

    // The heading moves into the combo box, and the button that was off goes.
    let first = tree();
    let mut next = Tree::new();
    let node_of = |id| first.get(NodeId(id)).expect("a node").clone();
    for id in [2, 3, 5, 10] {
        assert!(next.push(NodeId::WINDOW, NodeId(id), node_of(id)));
    }
    assert!(next.push(NodeId(5), NodeId(1), node_of(1)));
    next.set_focus(Some(NodeId(3)));
    window.bridge.set_tree(next.clone());
    let events = client.events();
    for expected in [
        "ChildrenChanged 0 remove 3 0 4",
        "ChildrenChanged 0 remove 0 0 1",
        "ChildrenChanged 5 add 0 0 1",
        "PropertyChange 1 accessible-parent 0 0 5",
        "RemoveAccessible 4",
    ] {
        assert!(
            events.contains(&expected.to_owned()),
            "{expected} in {events:#?}"
        );
    }
    assert_eq!(events.len(), 5, "{events:#?}");

    // A list moves into the combo box: it becomes its menu, and its item a menu item.
    let mut list = next.clone();
    let mut item = Node::new(Role::ListItem).name("English");
    item.selected = Some(false);
    assert!(list.push(NodeId::WINDOW, NodeId(6), Node::new(Role::List)));
    assert!(list.push(NodeId(6), NodeId(7), item.clone()));
    window.bridge.set_tree(list);
    client.events();
    let mut menu = next;
    assert!(menu.push(NodeId(5), NodeId(6), Node::new(Role::List)));
    assert!(menu.push(NodeId(6), NodeId(7), item));
    window.bridge.set_tree(menu.clone());
    assert_eq!(
        client.events(),
        [
            "ChildrenChanged 0 remove 4 0 6",
            "ChildrenChanged 5 add 1 0 6",
            "PropertyChange 6 accessible-role 0 0 33 interfaces=Accessible,Component,Selection",
            "PropertyChange 6 accessible-parent 0 0 5",
            "PropertyChange 7 accessible-role 0 0 35 interfaces=Accessible,Component,Action",
        ]
    );

    // A list that gets its first item can be chosen from: the role stays, the interfaces change.
    assert!(menu.push(NodeId::WINDOW, NodeId(8), Node::new(Role::List)));
    window.bridge.set_tree(menu.clone());
    client.events();
    let mut option = Node::new(Role::ListItem).name("Bir");
    option.selected = Some(false);
    assert!(menu.push(NodeId(8), NodeId(9), option));
    window.bridge.set_tree(menu);
    assert_eq!(
        client.events(),
        [
            "ChildrenChanged 8 add 0 0 9",
            "PropertyChange 8 accessible-role 0 0 31 interfaces=Accessible,Component,Selection",
        ]
    );
}

#[test]
fn a_program_joins_once_the_desktop_turns_accessibility_on() {
    let Some(desktop) = Desktop::start(false, Some(false)) else {
        return;
    };
    let window = Window::open(&desktop, tree);
    assert_eq!(
        desktop.plugs.recv_timeout(SHORT),
        Err(RecvTimeoutError::Timeout),
        "not while accessibility is off"
    );
    let mut settings = desktop.connect();
    let serial = settings
        .call(A11Y_BUS, "Enable", &Body::default())
        .expect("sent");
    while settings.receive().expect("an answer").reply_to != Some(serial) {}
    let name = desktop
        .plugs
        .recv_timeout(LONG)
        .expect("in the desktop's tree");
    let mut client = Client::new(&desktop, name);
    client.ok(&node(0), ACCESSIBLE, "GetRole", &Body::default());
    assert_eq!(window.next(), Event::Activated);
}

/// A field with more text than one message holds.
fn long_tree() -> Tree {
    let mut tree = Tree::new();
    let text: &'static str = Box::leak("a".repeat(MAX_TEXT).into_boxed_str());
    assert!(tree.push(NodeId::WINDOW, NodeId(1), field(text)));
    tree
}

const MAX_TEXT: usize = (1 << 20) + 1;

#[test]
fn an_answer_too_large_to_send_is_refused_and_the_bridge_goes_on() {
    let Some(desktop) = Desktop::start(true, None) else {
        return;
    };
    let window = Window::open(&desktop, long_tree);
    let name = desktop
        .plugs
        .recv_timeout(LONG)
        .expect("in the desktop's tree");
    let mut client = Client::new(&desktop, name);
    let all = Body::with("ii", |w| {
        w.i32(0);
        w.i32(-1);
    });
    let text = client.call(&node(1), TEXT, "GetText", &all);
    assert_eq!(window.next(), Event::Activated);
    assert_eq!(
        text.error.as_deref(),
        Some("org.freedesktop.DBus.Error.LimitsExceeded")
    );
    let count = client.property(&node(1), TEXT, "CharacterCount");
    assert_eq!(value(&count), MAX_TEXT.to_string());
}

#[test]
fn a_program_joins_while_a_screen_reader_runs() {
    let Some(desktop) = Desktop::start(false, Some(true)) else {
        return;
    };
    let _window = Window::open(&desktop, tree);
    assert!(
        desktop.plugs.recv_timeout(LONG).is_ok(),
        "in the desktop's tree"
    );
}

#[test]
fn a_field_for_a_secret_says_so() {
    let Some(desktop) = Desktop::start(true, None) else {
        return;
    };
    fn with(text: &'static str, protected: bool) -> Tree {
        let mut tree = Tree::new();
        let node = Node {
            protected,
            ..field(text)
        };
        assert!(tree.push(NodeId::WINDOW, NodeId(1), node));
        assert!(tree.push(NodeId::WINDOW, NodeId(2), field("abc")));
        tree
    }
    let secret = || with("•••", true);
    let plain = || with("sır", false);
    let window = Window::open(&desktop, secret);
    let name = desktop
        .plugs
        .recv_timeout(LONG)
        .expect("in the desktop's tree");
    let mut client = Client::new(&desktop, name);
    client.ok(ROOT, PEER, "Ping", &Body::default());
    client.heard.clear();
    let empty = Body::default();
    client.ok(&node(0), ACCESSIBLE, "GetRole", &empty);
    for (id, role, name) in [(1, 40, "password text"), (2, 79, "entry")] {
        let told = client.ok(&node(id), ACCESSIBLE, "GetRole", &empty);
        assert_eq!(read(&told, "u", Reader::u32), role);
        let told = client.ok(&node(id), ACCESSIBLE, "GetRoleName", &empty);
        assert_eq!(string(&told), name);
    }
    assert_eq!(window.next(), Event::Activated);

    // A new text is one, but no edit is made from the dots.
    window.hold();
    let insert = Body::with("isi", |w| {
        w.i32(1);
        w.str("x");
        w.i32(1);
    });
    let mut asks =
        |interface, member, body: &Body| boolean(&client.ok(&node(1), interface, member, body));
    assert!(!asks(EDITABLE, "InsertText", &insert));
    let delete = Body::with("ii", |w| {
        w.i32(0);
        w.i32(1);
    });
    assert!(!asks(EDITABLE, "DeleteText", &delete));
    let caret = Body::with("i", |w| w.i32(1));
    assert!(asks(TEXT, "SetCaretOffset", &caret));
    let text = Body::default().str("yeni");
    assert!(asks(EDITABLE, "SetTextContents", &text));
    // Nobody knows yet where that would be in the new one.
    assert!(!asks(TEXT, "SetCaretOffset", &caret));
    // Nor what it is, if the field becomes a plain one before the window handles that.
    window.bridge.set_tree(plain());
    assert!(!asks(EDITABLE, "InsertText", &insert));
    window.handle();
    window.bridge.set_tree(secret());
    assert!(asks(TEXT, "SetCaretOffset", &caret));

    // When it is shown, it is told. When it is hidden again, it is not.
    client.listen();
    window.bridge.set_tree(plain());
    let events = client.events();
    assert!(
        events.iter().any(|event| event.contains("sır")),
        "{events:#?}"
    );
    window.bridge.set_tree(secret());
    let events = client.events();
    assert!(!events.is_empty());
    assert!(
        !events.iter().any(|event| event.contains("sır")),
        "{events:#?}"
    );
}

#[test]
fn a_program_the_registry_turns_away_joins_again() {
    let Some(desktop) = Desktop::refusing(true, None, 1) else {
        return;
    };
    let window = Window::open(&desktop, tree);
    let name = desktop
        .plugs
        .recv_timeout(LONG)
        .expect("in the tree at last");
    let mut client = Client::new(&desktop, name);
    let role = client.ok(&node(0), ACCESSIBLE, "GetRole", &Body::default());
    assert_eq!(window.next(), Event::Activated);
    assert_eq!(read(&role, "u", Reader::u32), 23, "the frame");
}

/// It does not ask for as long as the window is open.
#[test]
fn a_registry_that_only_turns_away_is_left_alone() {
    let Some(desktop) = Desktop::refusing(true, None, REJOINS) else {
        return;
    };
    let _window = Window::open(&desktop, tree);
    // The next one would be let in.
    let wait = PATIENCE * (REJOINS + 4);
    assert!(desktop.plugs.recv_timeout(wait).is_err());
}

#[test]
fn a_screen_reader_hears_the_window_gain_focus_before_it_asks() {
    let Some((_desktop, window, mut client)) = open() else {
        return;
    };
    client.listen();
    // A screen reader turns to the window by these, then asks for what has focus in it.
    window.bridge.set_focused(true);
    assert_eq!(
        client.events(),
        ["Activate 0  0 0 Duydaş", "StateChanged 0 active 1 0 0"]
    );
    client.ok(&node(0), ACCESSIBLE, "GetState", &Body::default());
    assert_eq!(window.next(), Event::Activated);
    // The first tree says what has focus, which the screen reader waits to hear of.
    assert_eq!(client.events(), ["StateChanged 3 focused 1 0 0"]);
    window.bridge.set_focused(false);
    assert_eq!(
        client.events(),
        [
            "StateChanged 3 focused 0 0 0",
            "Deactivate 0  0 0 Duydaş",
            "StateChanged 0 active 0 0 0",
        ]
    );
}

#[test]
fn a_registry_that_starts_again_is_told_of_the_program() {
    let Some((desktop, _window, client)) = open() else {
        return;
    };
    for gap in [false, true] {
        desktop.restart_registry(gap);
        let again = desktop.plugs.recv_timeout(LONG).expect("told again");
        assert_eq!(again, client.name, "with a gap: {gap}");
    }
    // Told once each time, not again.
    assert!(desktop.plugs.recv_timeout(SHORT).is_err());
}

#[test]
fn a_window_without_accessibility_goes_on() {
    let bridge = Bridge::with(|| Err(io::ErrorKind::NotFound.into()), || {});
    bridge.set_title("Duydaş");
    bridge.set_tree(tree());
    bridge.set_focused(true);
    bridge.announce("Merhaba");
    assert!(bridge.take().is_empty());
    assert!(!bridge.is_active());
}

#[test]
fn paths_name_the_program_and_its_nodes() {
    assert_eq!(Object::of(ROOT), Some(Object::Root));
    assert_eq!(
        Object::of(&path(NodeId(12))),
        Some(Object::Node(NodeId(12)))
    );
    assert_eq!(
        Object::of(&path(NodeId::WINDOW)),
        Some(Object::Node(NodeId::WINDOW))
    );
    for other in [
        "/org/a11y/atspi/accessible/012",
        "/org/a11y/atspi/accessible/+1",
    ] {
        assert_eq!(Object::of(other), None, "{other}");
    }
    for other in [
        "/org/a11y/atspi/accessible/",
        "/org/a11y/atspi/accessible/a",
        NULL,
        "/",
    ] {
        assert_eq!(Object::of(other), None, "{other}");
    }
}

#[test]
fn children_change_in_steps_a_copy_can_follow() {
    let ids = |list: &[u64]| list.iter().map(|&id| NodeId(id)).collect::<Vec<_>>();
    let cases: [(&[u64], &[u64]); 7] = [
        (&[], &[1, 2]),
        (&[1, 2, 3], &[]),
        (&[1, 2, 3], &[1, 3]),
        (&[1, 2, 3], &[3, 2, 1]),
        (&[1, 2, 3, 4], &[0, 2, 5, 4, 1]),
        (&[5, 6, 7], &[1, 2, 3, 4, 5, 6, 7]),
        (&[1, 2, 3], &[1, 2, 3]),
    ];
    for (old, new) in cases {
        let (old, new) = (ids(old), ids(new));
        let mut copy = old.clone();
        // As libatspi keeps it: an addition at its index, a removal of the child it names.
        for (operation, index, child) in child_steps(&old, &new) {
            match operation {
                "add" => copy.insert(index, child),
                _ => {
                    assert_eq!(copy.get(index), Some(&child), "{old:?} to {new:?}");
                    copy.remove(index);
                }
            }
        }
        assert_eq!(copy, new, "{old:?} to {new:?}");
    }
    assert!(child_steps(&ids(&[1, 2]), &ids(&[1, 2])).is_empty());
}

#[test]
fn text_changes_are_told_in_characters() {
    assert_eq!(text_edit("ağaç ev", "ağaç evi"), (7, "", "i"));
    assert_eq!(text_edit("ağaç", "aç"), (1, "ğa", ""));
    assert_eq!(text_edit("çok", "çok"), (3, "", ""));
    assert_eq!(text_edit("ğ", "ş"), (0, "ğ", "ş"));
    // A character that repeats is not counted twice.
    assert_eq!(text_edit("aa", "aaa"), (2, "", "a"));
}
