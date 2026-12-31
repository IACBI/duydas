//! The bridge to AT-SPI, through which Orca and other assistive technology read the window and
//! act on it on Linux (ADR 0042), whichever backend runs the window.
//!
//! A thread of its own waits until the desktop has accessibility on, joins the accessibility
//! bus, puts the program in the desktop's tree, and answers what is asked of its objects from the
//! last snapshot of the window's tree. What is asked of the window goes to its thread as events.
//! The window's thread tells clients what changed, as signals.

mod serve;
#[cfg(test)]
pub(super) mod tests;

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use crate::access::{self, NodeId, Tree};
use crate::dbus::{self, BUS, Body, Connection, Target, Writer};

/// How long a client waits for the window's first tree: long enough for a busy frame, short
/// enough that a window that gives none answers without it.
const PATIENCE: Duration = Duration::from_millis(500);

/// How long a write to the bus may wait for room.
const WRITE_PATIENCE: Duration = Duration::from_secs(1);

/// Messages waiting for the writer: past that, the bus has stopped reading.
const QUEUE: usize = 1024;

/// How many times in a row the bridge tries to join the accessibility bus and fails.
const REJOINS: u32 = 4;

/// A message for the writer to send.
type Job = Box<dyn FnOnce(&mut Connection) -> io::Result<()> + Send>;

const A11Y_BUS: Target<'static> = Target {
    name: "org.a11y.Bus",
    path: "/org/a11y/bus",
    interface: "org.a11y.Bus",
};
const STATUS: Target<'static> = Target {
    name: "org.a11y.Bus",
    path: "/org/a11y/bus",
    interface: "org.freedesktop.DBus.Properties",
};
const REGISTRY: Target<'static> = Target {
    name: "org.a11y.atspi.Registry",
    path: ROOT,
    interface: "org.a11y.atspi.Socket",
};

/// The program's own object, and the desktop's.
pub(super) const ROOT: &str = "/org/a11y/atspi/accessible/root";
/// Where nodes are: their ids follow.
const NODES: &str = "/org/a11y/atspi/accessible/";
/// What refers to no object.
const NULL: &str = "/org/a11y/atspi/null";

/// Follows the window's tree for clients until dropped.
pub(in crate::window) struct Bridge {
    shared: Arc<Shared>,
}

#[derive(Default)]
pub(super) struct Shared {
    state: Mutex<State>,
    /// The handler gave a tree after it heard a client asked.
    given: Condvar,
    /// Messages for the writer's thread to send, in order: answers from the bridge's thread,
    /// signals from the window's, which never waits for the bus.
    out: Mutex<Option<Outbox>>,
}

/// What a field was asked that the window may not show yet.
#[derive(Debug)]
struct Pending {
    /// The text asked last, if any.
    text: Option<NewText>,
    /// Where the caret was asked to go last, if since the text.
    caret: Option<usize>,
    /// The number of the action that asked the last of them.
    number: u64,
}

fn is_protected(state: &State, id: NodeId) -> bool {
    state.tree.get(id).is_some_and(|node| node.protected)
}

#[derive(Debug)]
enum NewText {
    Known(String),
    /// Nobody knows what will stand for it before the window shows it.
    Secret,
}

/// Where messages go to be sent.
struct Outbox {
    queue: SyncSender<Job>,
    /// Ends the connection when a message cannot be queued: clients that lose one would keep a
    /// wrong copy of the tree, while a program that leaves and joins again is read afresh.
    stop: UnixStream,
}

#[derive(Default)]
struct State {
    tree: Arc<Tree>,
    /// The handler heard that a client asked, and gives a tree whenever it changes.
    active: bool,
    /// `Activated` is on its way to the handler.
    activating: bool,
    /// The handler took `Activated`; its next tree is the first.
    told: bool,
    /// What is asked of the window, until its thread takes it.
    asked: Vec<access::Event>,
    /// Whether the window has keyboard focus: a node has it only then.
    focused: bool,
    /// Whether an input method is composing in the window.
    composing: bool,
    /// The client area's top-left corner on the screen, where the system says.
    origin: Option<(i32, i32)>,
    title: String,
    /// The program's name on the accessibility bus.
    name: String,
    /// The object the program is a child of: the desktop.
    desktop: Option<(String, String)>,
    /// What the registry calls the program.
    id: i32,
    stopped: bool,
    /// The connections, to end them from another thread.
    streams: Vec<UnixStream>,
    /// Wakes the window's loop.
    nudge: Option<Box<dyn Fn() + Send>>,
    /// What was last asked of each field, until a tree shows it: an edit or a selection that
    /// follows builds on it, not on what the tree before shows.
    edits: HashMap<NodeId, Pending>,
    /// How many actions the window handled, or is handling: a tree after that shows them.
    handled: u64,
    /// Counts what changes answers: trees, the window's focus and its title.
    generation: u64,
    /// The generation the bridge's thread last answered from, if it read the window.
    served: Option<u64>,
    /// Actions queued, ever: an answer that queued one is not given again.
    actions: u64,
}

/// Whether a message was refused as too large to send, before any of it was written.
fn too_large(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidInput
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing panics while holding a lock; recover the plain data if it ever did.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Hands a message to the writer, if joined, without waiting.
    fn send(&self, job: impl FnOnce(&mut Connection) -> io::Result<()> + Send + 'static) {
        if let Some(out) = lock(&self.out).as_ref()
            && let Err(TrySendError::Full(_)) = out.queue.try_send(Box::new(job))
        {
            let _ = out.stop.shutdown(Shutdown::Both);
        }
    }

    fn emit(&self, signals: Vec<Signal>) {
        if signals.is_empty() {
            return;
        }
        self.send(move |out| {
            for signal in &signals {
                match out.emit(&signal.path, signal.interface, signal.member, &signal.body) {
                    Err(error) if too_large(&error) => {}
                    other => other?,
                }
            }
            Ok(())
        });
    }
}

impl fmt::Debug for Bridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bridge").finish_non_exhaustive()
    }
}

/// A signal to send from an object.
#[derive(Debug)]
pub(super) struct Signal {
    path: String,
    interface: &'static str,
    member: &'static str,
    body: Body,
}

impl Bridge {
    /// Starts waiting for accessibility. `nudge` runs on another thread when a client asks the
    /// window for something, which [`take`](Self::take) hands over.
    pub(in crate::window) fn start(nudge: impl Fn() + Send + 'static) -> Self {
        #[cfg(test)]
        if let Some(address) = tests::SESSION.take() {
            return Self::with(move || dbus::connect(&address), nudge);
        }
        // Tests do not depend on the desktop they run on.
        if cfg!(test) {
            return Self::with(|| Err(io::ErrorKind::NotFound.into()), nudge);
        }
        // Where it names the accessibility bus, as for libatspi, it is joined at once.
        let named = std::env::var("AT_SPI_BUS_ADDRESS").ok();
        match named.filter(|address| !address.is_empty()) {
            Some(address) => Self::spawn(Source::Bus(address), nudge),
            None => Self::spawn(Source::Session(Box::new(dbus::session)), nudge),
        }
    }

    /// A bridge that finds the accessibility bus through the session bus `connect` gives.
    pub(super) fn with(
        connect: impl Fn() -> io::Result<UnixStream> + Send + 'static,
        nudge: impl Fn() + Send + 'static,
    ) -> Self {
        Self::spawn(Source::Session(Box::new(connect)), nudge)
    }

    fn spawn(source: Source, nudge: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        shared.lock().nudge = Some(Box::new(nudge));
        let theirs = Arc::clone(&shared);
        // Without the thread, the window has no clients: nothing else changes.
        let _ = thread::Builder::new()
            .name("duydas-atspi".into())
            .spawn(move || {
                let (mut failures, mut joined) = (0, false);
                loop {
                    let outcome = run(&theirs, &source);
                    // The writer ends with its queue, and the bus forgets the program.
                    *lock(&theirs.out) = None;
                    let state = {
                        let mut state = theirs.lock();
                        for stream in state.streams.drain(..) {
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                        state
                    };
                    // A bus once found is joined again, its address asked afresh through the
                    // desktop where it came from there: clients read the program anew.
                    // Once joined, a desktop that does not answer for a while is waited for too.
                    failures = match outcome {
                        Outcome::Joined => {
                            joined = true;
                            0
                        }
                        Outcome::Found => failures + 1,
                        Outcome::Over if joined => failures + 1,
                        Outcome::Over => return,
                    };
                    if failures >= REJOINS || state.stopped {
                        return;
                    }
                    let (state, _) = theirs
                        .given
                        .wait_timeout_while(state, PATIENCE, |state| !state.stopped)
                        .unwrap_or_else(PoisonError::into_inner);
                    if state.stopped {
                        return;
                    }
                }
            });
        Self { shared }
    }

    /// Tells the bridge that the window is handling one more of the actions it took, in order:
    /// a tree it gives from then on shows what it made of it.
    pub(in crate::window) fn handled(&self) {
        self.shared.lock().handled += 1;
    }

    /// What clients asked of the window since the last call.
    pub(in crate::window) fn take(&self) -> Vec<access::Event> {
        let mut state = self.shared.lock();
        if std::mem::take(&mut state.activating) {
            state.told = true;
        }
        std::mem::take(&mut state.asked)
    }

    /// Whether a client asked for the tree: only then is the window's place on the screen worth
    /// asking the system for.
    pub(in crate::window) fn is_active(&self) -> bool {
        let state = self.shared.lock();
        state.active || state.told
    }

    /// Shows this tree from now on, and tells clients what changed.
    pub(in crate::window) fn set_tree(&self, tree: Tree) {
        let new = Arc::new(tree);
        {
            let mut state = self.shared.lock();
            let old = std::mem::replace(&mut state.tree, Arc::clone(&new));
            // A tree made after the window handled an edit shows it, or what the window made of it.
            let handled = state.handled;
            state.edits.retain(|_, pending| pending.number > handled);
            let was_active = state.active;
            if std::mem::take(&mut state.told) {
                state.active = true;
                self.shared.given.notify_all();
            }
            // Clients that waited too long for the first tree saw the one before it. What has
            // focus in it, a screen reader that turned to the window waits to hear of.
            if !was_active {
                if state.active
                    && state.focused
                    && let Some(id) = new.focus()
                {
                    self.shared.emit(serve::focused(id));
                }
                return;
            }
            let signals = serve::changes(&state.view(), &old, &new);
            // Only a change a client hears of makes an answer from before stale; trees come with
            // every frame.
            if !signals.is_empty() {
                state.generation += 1;
            }
            // Under the lock: an answer from the tree before is sent before these, or not at all.
            self.shared.emit(signals);
        }
    }

    /// The window gained or lost keyboard focus.
    pub(in crate::window) fn set_focused(&self, focused: bool) {
        let mut state = self.shared.lock();
        if std::mem::replace(&mut state.focused, focused) == focused {
            return;
        }
        state.generation += 1;
        // Even before a client asked for the tree, once in the desktop's tree: a screen reader
        // turns to the window that gains focus by these, then asks.
        if state.active || state.desktop.is_some() {
            self.shared
                .emit(serve::focus_changed(&state.view(), focused));
        }
    }

    /// An input method started or ended a composition in the window.
    pub(in crate::window) fn set_composing(&self, composing: bool) {
        // Under the lock: a write is either queued before the composition starts, or refused.
        self.shared.lock().composing = composing;
    }

    /// The window's title, which names it when the tree does not.
    pub(in crate::window) fn set_title(&self, title: &str) {
        let mut state = self.shared.lock();
        if state.title == title {
            return;
        }
        title.clone_into(&mut state.title);
        state.generation += 1;
        if state.active {
            self.shared.emit(serve::title_changed(&state.view()));
        }
    }

    /// Where the client area's top-left corner is on the screen, if the system says.
    pub(in crate::window) fn set_origin(&self, origin: Option<(i32, i32)>) {
        self.shared.lock().origin = origin;
    }

    /// Has a screen reader say this.
    pub(in crate::window) fn announce(&self, text: &str) {
        let state = self.shared.lock();
        if state.active {
            self.shared.emit(serve::announcement(text));
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.stopped = true;
        state.nudge = None;
        state.asked.clear();
        for stream in state.streams.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
        self.shared.given.notify_all();
    }
}

/// What answers read of the window, taken at once.
#[derive(Debug, Clone)]
pub(super) struct View {
    pub(super) tree: Arc<Tree>,
    pub(super) focused: bool,
    pub(super) origin: Option<(i32, i32)>,
    pub(super) title: String,
    pub(super) name: String,
    pub(super) desktop: Option<(String, String)>,
    pub(super) id: i32,
}

impl State {
    fn view(&self) -> View {
        View {
            tree: Arc::clone(&self.tree),
            focused: self.focused,
            origin: self.origin,
            title: self.title.clone(),
            name: self.name.clone(),
            desktop: self.desktop.clone(),
            id: self.id,
        }
    }
}

impl Shared {
    /// The window as it is, once a client asks for its nodes. The first time, the handler hears
    /// of it and gives a tree, which this waits for a little.
    pub(super) fn view(&self, nodes: bool) -> View {
        let mut state = self.lock();
        if nodes && !state.active {
            if !state.activating && !state.told {
                state.activating = true;
                state.asked.push(access::Event::Activated);
                if let Some(nudge) = &state.nudge {
                    nudge();
                }
            }
            state = self
                .given
                .wait_timeout_while(state, PATIENCE, |state| !state.active && !state.stopped)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            // Not again: a window that is slow, or gives no tree, answers with what it has, and
            // tells what changes from it.
            state.active = true;
        }
        state.served = Some(state.generation);
        state.view()
    }

    /// Queues what a client asks of a node, unless the window would not do it now: the caller
    /// hears so at once.
    pub(super) fn ask(&self, id: NodeId, action: access::Action) -> bool {
        Self::queue(&mut self.lock(), id, action)
    }

    /// Asks a field for this text in place of the one it has.
    pub(super) fn set_text(&self, id: NodeId, text: String) -> bool {
        Self::ask_text(&mut self.lock(), id, access::Action::SetText(text))
    }

    /// Asks a field for a new text, made from the one it has, or from the last one asked of it
    /// that it does not show yet: two edits in a row both count. None from `edit` asks nothing.
    /// A secret has none, as it would be made from what stands for it.
    pub(super) fn edit(&self, id: NodeId, edit: impl FnOnce(&str) -> Option<String>) -> bool {
        self.with_text(id, |text, _| edit(text).map(access::Action::SetText))
    }

    /// Asks a field for what `make` makes of its text, as above, and of its caret, under the
    /// lock: offsets are read in the text they are for.
    pub(super) fn with_text(
        &self,
        id: NodeId,
        make: impl FnOnce(&str, usize) -> Option<access::Action>,
    ) -> bool {
        let mut state = self.lock();
        let Some(field) = state.tree.get(id).and_then(|node| node.text.as_ref()) else {
            return false;
        };
        let pending = state.edits.get(&id);
        let text = match pending.and_then(|pending| pending.text.as_ref()) {
            None => field.layout.text(),
            Some(NewText::Known(text)) => text,
            Some(NewText::Secret) => return false,
        };
        let caret = pending
            .and_then(|pending| pending.caret)
            .unwrap_or(field.focus);
        let caret = text.floor_char_boundary(caret.min(text.len()));
        let Some(action) = make(text, caret) else {
            return false;
        };
        if is_protected(&state, id) && matches!(action, access::Action::SetText(_)) {
            return false;
        }
        Self::ask_text(&mut state, id, action)
    }

    /// Queues what a client asks of a field, and keeps it for what is asked next.
    fn ask_text(state: &mut State, id: NodeId, action: access::Action) -> bool {
        let asked = action.clone();
        if !Self::queue(state, id, action) {
            return false;
        }
        let is_protected = is_protected(state, id);
        let number = state.actions;
        let pending = state.edits.entry(id).or_insert(Pending {
            text: None,
            caret: None,
            number,
        });
        pending.number = number;
        match asked {
            access::Action::SetText(text) => {
                pending.text = Some(if is_protected {
                    NewText::Secret
                } else {
                    NewText::Known(text)
                });
                pending.caret = None;
            }
            access::Action::SetSelection { focus, .. } => pending.caret = Some(focus),
            _ => {}
        }
        true
    }

    fn queue(state: &mut State, id: NodeId, action: access::Action) -> bool {
        let Some(node) = state.tree.get(id) else {
            return false;
        };
        let composing = state.composing || node.text.as_ref().is_some_and(|text| text.composing);
        let refused = state.stopped
            || node.disabled
            || match action {
                // An input method owns the text while it composes.
                access::Action::SetText(_) | access::Action::SetSelection { .. } => composing,
                access::Action::Focus => !node.focusable,
                _ => false,
            };
        if refused {
            return false;
        }
        state.actions += 1;
        state.asked.push(access::Event::Action(id, action));
        if let Some(nudge) = &state.nudge {
            nudge();
        }
        true
    }

    pub(super) fn set_id(&self, id: i32) {
        self.lock().id = id;
    }
}

/// Where the accessibility bus is found.
enum Source {
    /// Through the desktop, on the session bus, once it turns accessibility on.
    Session(Box<dyn Fn() -> io::Result<UnixStream> + Send>),
    /// At this address.
    Bus(String),
}

/// How far the bridge got.
enum Outcome {
    /// It did not find the accessibility bus, or the window went.
    Over,
    /// It found the bus, but did not join it, or the registry turned it away.
    Found,
    /// The registry took it, and then it lost the bus.
    Joined,
}

/// Waits for accessibility, joins its bus, and serves clients until the window goes or the
/// connection ends.
fn run(shared: &Shared, source: &Source) -> Outcome {
    let mut outcome = Outcome::Over;
    let _ = serve_bus(shared, source, &mut outcome);
    outcome
}

fn serve_bus(shared: &Shared, source: &Source, outcome: &mut Outcome) -> io::Result<()> {
    if shared.lock().stopped {
        return Ok(());
    }
    let address = match source {
        Source::Bus(address) => address.clone(),
        Source::Session(connect) => {
            let stream = connect()?;
            if !keep(shared, &stream)? {
                return Ok(());
            }
            let (mut session, _) = Connection::join(stream)?;
            wait_for_accessibility(&mut session)?
        }
    };
    *outcome = Outcome::Found;
    let stream = dbus::connect(&address)?;
    // A bus that stops reading ends the bridge rather than hold up its writer for good.
    stream.set_write_timeout(Some(WRITE_PATIENCE))?;
    if !keep(shared, &stream)? {
        return Ok(());
    }
    let stop = stream.try_clone()?;
    let (mut bus, name) = Connection::join(stream)?;
    let mut incoming = bus.incoming()?;
    // A registry that starts again knows no programs: each one is told of the program anew.
    let rule = format!(
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{}'",
        REGISTRY.name
    );
    bus.call(dbus::BUS, "AddMatch", &Body::default().str(&rule))?;
    // The serial of the last Embed: answers to any before are late, and passed over.
    let embed = Arc::new(AtomicU32::new(0));
    embed.store(bus.call(REGISTRY, "Embed", &plug(&name))?, Ordering::SeqCst);
    // The registry's owner, once the bus tells; whether one went; whether Embed waits for an
    // answer, which tells who has the program.
    let (mut owner, mut lost, mut pending) = (None::<String>, false, true);
    {
        // Until the registry answers, the program is not in the desktop's tree.
        let mut state = shared.lock();
        state.name = name;
        state.desktop = None;
        state.id = 0;
    }
    let (queue, jobs) = mpsc::sync_channel(QUEUE);
    let outbox = Outbox {
        queue,
        stop: stop.try_clone()?,
    };
    thread::Builder::new()
        .name("duydas-atspi-out".into())
        .spawn(move || write(bus, &jobs, &stop))?;
    *lock(&shared.out) = Some(outbox);

    loop {
        let message = incoming.receive()?;
        match message.kind {
            dbus::METHOD_CALL => answer(shared, message),
            dbus::METHOD_RETURN if message.reply_to == Some(embed.load(Ordering::SeqCst)) => {
                let desktop = message.body("(so)").and_then(|mut body| {
                    body.structure()?;
                    Some((body.str()?.to_owned(), body.str()?.to_owned()))
                });
                pending = false;
                // A registry that went meanwhile took the program with it: the one now has not.
                if owner
                    .as_ref()
                    .is_some_and(|owner| message.sender.as_ref() != Some(owner))
                {
                    pending = true;
                    embed_again(shared, &embed);
                    continue;
                }
                *outcome = Outcome::Joined;
                let mut state = shared.lock();
                state.desktop = desktop;
                // In the desktop's tree now, a window that has focus tells it, as on gaining it.
                if state.focused {
                    shared.emit(serve::focus_changed(&state.view(), true));
                }
            }
            // Not in the desktop's tree, the program has no clients: it tries again.
            dbus::ERROR if message.reply_to == Some(embed.load(Ordering::SeqCst)) => {
                return Err(io::Error::other("the registry refused the program"));
            }
            // Only the bus tells who owns a name; anyone could send a signal that says so.
            dbus::SIGNAL
                if message.member.as_deref() == Some("NameOwnerChanged")
                    && message.sender.as_deref() == Some(dbus::BUS.name)
                    && message.path.as_deref() == Some(dbus::BUS.path)
                    && message.interface.as_deref() == Some(dbus::BUS.interface) =>
            {
                let changed = message.body("sss").and_then(|mut body| {
                    (body.str()? == REGISTRY.name).then_some(())?;
                    Some((body.str()?.to_owned(), body.str()?.to_owned()))
                });
                let Some((before, now)) = changed else {
                    continue;
                };
                if now.is_empty() {
                    // Gone: the next one to come knows nothing of the program.
                    lost = true;
                    owner = None;
                    shared.lock().desktop = None;
                    continue;
                }
                // One that comes for the first time is the one Embed started, and has it.
                let fresh = !before.is_empty() || std::mem::take(&mut lost);
                owner = Some(now);
                // An Embed on its way is checked against the owner when it is answered.
                if fresh && !pending {
                    pending = true;
                    embed_again(shared, &embed);
                }
            }
            _ => {}
        }
    }
}

/// How many times an answer is read before the tree is given up on.
const TRIES: u32 = 8;

/// Answers a call, from the window as it is when the answer is sent: one read from a tree that
/// changed meanwhile would reach the client after the signals that tell the change, and stay in
/// its cache. It is read again, unless it asked the window for something.
fn answer(shared: &Shared, call: dbus::Message) {
    for tries in 1.. {
        let actions = {
            let mut state = shared.lock();
            state.served = None;
            state.actions
        };
        let answer = serve::answer(shared, &call);
        let state = shared.lock();
        let stale = state.served.is_some_and(|seen| seen != state.generation);
        if stale && state.actions == actions && tries < TRIES {
            continue;
        }
        // A tree that keeps changing under a question gets no answer, rather than a stale one.
        let answer = match stale && state.actions == actions {
            true => Err("org.freedesktop.DBus.Error.Failed"),
            false => answer,
        };
        if call.wants_reply {
            // Under the lock, as signals are queued.
            shared.send(
                move |out| match out.answer(&call, answer.as_ref().map_err(|e| *e)) {
                    Err(error) if too_large(&error) => {
                        out.answer(&call, Err("org.freedesktop.DBus.Error.LimitsExceeded"))
                    }
                    other => other,
                },
            );
        }
        drop(state);
        return;
    }
}

/// Puts the program in the desktop's tree again, through the writer.
fn embed_again(shared: &Shared, embed: &Arc<AtomicU32>) {
    let name = shared.lock().name.clone();
    let embed = Arc::clone(embed);
    shared.send(move |out| {
        // Known before the call is written, so its answer cannot come first.
        embed.store(out.next_serial(), Ordering::SeqCst);
        out.call(REGISTRY, "Embed", &plug(&name)).map(drop)
    });
}

/// What a program gives the registry to be put in the desktop's tree.
fn plug(name: &str) -> Body {
    Body::with("(so)", |w| {
        w.structure(|w| {
            w.str(name);
            w.path(ROOT);
        });
    })
}

/// Sends what is queued until the queue ends. A write that fails may have left half a message on
/// the bus: the connection ends, and with it the bridge. A message too large to send is refused
/// before any of it is written, and only it is lost.
fn write(mut bus: Connection, jobs: &Receiver<Job>, stop: &UnixStream) {
    for job in jobs {
        if job(&mut bus).is_err_and(|error| !too_large(&error)) {
            let _ = stop.shutdown(Shutdown::Both);
            return;
        }
    }
}

/// Keeps a connection to end it from another thread, unless the window went already.
fn keep(shared: &Shared, stream: &UnixStream) -> io::Result<bool> {
    let mut state = shared.lock();
    if state.stopped {
        return Ok(false);
    }
    state.streams.push(stream.try_clone()?);
    Ok(true)
}

/// Waits on the session bus until the desktop turns accessibility on, and returns the address
/// of its bus. Ends with an error where it has none.
fn wait_for_accessibility(session: &mut Connection) -> io::Result<String> {
    // Listening first: no change is missed while the answers are on their way.
    let rule = format!(
        "type='signal',sender='{}',path='{}',interface='{}',member='PropertiesChanged',arg0='org.a11y.Status'",
        STATUS.name, STATUS.path, STATUS.interface
    );
    session.notify(BUS, "AddMatch", &Body::default().str(&rule))?;
    let get = |session: &mut Connection, property: &str| {
        let body = Body::default().str("org.a11y.Status").str(property);
        session.call(STATUS, "Get", &body)
    };
    let enabled = get(session, "IsEnabled")?;
    // Not every desktop has it: one that does not answers with an error, which says nothing.
    let screen_reader = get(session, "ScreenReaderEnabled")?;
    let mut on = false;
    while !on {
        let message = session.receive()?;
        if message.is_signal(STATUS.interface, "PropertiesChanged") {
            on = turned_on(&message);
        } else if message.reply_to == Some(enabled) && message.kind != dbus::METHOD_RETURN {
            // No accessibility bus on this desktop.
            return Err(io::ErrorKind::NotFound.into());
        } else if message
            .reply_to
            .is_some_and(|to| to == enabled || to == screen_reader)
        {
            let value = message.body("v").and_then(|mut body| {
                (body.variant()? == "b").then_some(())?;
                body.bool()
            });
            on = value == Some(true);
        }
    }
    let serial = session.call(A11Y_BUS, "GetAddress", &Body::default())?;
    loop {
        let message = session.receive()?;
        if message.reply_to != Some(serial) {
            continue;
        }
        // An error's text is no address.
        let address = (message.kind == dbus::METHOD_RETURN)
            .then(|| message.body("s").and_then(|mut body| body.str()))
            .flatten();
        return address
            .map(str::to_owned)
            .ok_or_else(|| io::ErrorKind::NotFound.into());
    }
}

/// Whether a change of the desktop's status turned accessibility on.
fn turned_on(message: &dbus::Message) -> bool {
    let changed = || {
        let mut body = message.body("sa{sv}as")?;
        (body.str()? == "org.a11y.Status").then_some(())?;
        let end = body.array("{sv}")?;
        let mut on = false;
        while body.at() < end {
            body.structure()?;
            let name = body.str()?;
            let kind = body.variant()?;
            if kind == "b" && matches!(name, "IsEnabled" | "ScreenReaderEnabled") {
                on |= body.bool()?;
            } else {
                body.pass(kind)?;
            }
            // An entry that runs past its array is no entry of it.
            (body.at() <= end).then_some(())?;
        }
        Some(on)
    };
    changed().unwrap_or(false)
}

/// The path of a node's object.
pub(super) fn path(id: NodeId) -> String {
    format!("{NODES}{}", id.0)
}

/// What a path names: the program's root, a node, or nothing of ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Object {
    Root,
    Node(NodeId),
}

impl Object {
    pub(super) fn of(path: &str) -> Option<Self> {
        if path == ROOT {
            return Some(Self::Root);
        }
        let id = path.strip_prefix(NODES)?;
        // Only the form `path` writes: no sign, no leading zeros.
        if id.is_empty() || id.starts_with('+') || (id.len() > 1 && id.starts_with('0')) {
            return None;
        }
        id.parse().ok().map(|id| Self::Node(NodeId(id)))
    }
}

/// Writes a reference to an object: its program's name and its path.
pub(super) fn reference(w: &mut Writer, name: &str, path: &str) {
    w.structure(|w| {
        w.str(name);
        w.path(path);
    });
}

/// Writes a reference to nothing.
pub(super) fn null(w: &mut Writer) {
    reference(w, "", NULL);
}
