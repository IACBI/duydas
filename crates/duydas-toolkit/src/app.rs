//! The app trait, messages from other threads, and the window loop.

use std::collections::VecDeque;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use duydas_render::{Canvas, Color, Renderer, Scene};
use duydas_sys::motion;
use duydas_sys::window::{
    self, ColorScheme, Context, Cursor, Frame, Handler, IconImage, NextNotice, Notice, Proxy,
    WindowOptions,
};

use crate::alarm::Alarm;
use crate::drawing::Drawing;
use crate::fonts::{Fonts, FontsError};
use crate::theme::Theme;
use crate::ui::UserInterface;
use crate::widget::Element;

/// An application in the Elm style: state, a view of it, and an update for each message.
pub trait App {
    /// What widgets and other threads send to the update.
    type Message: Clone + Send + 'static;

    /// Called once, before anything else: the place to start threads that send messages.
    fn started(&mut self, _cx: &mut AppCx<'_, Self::Message>) {}

    /// Changes the state in response to a message.
    fn update(&mut self, message: Self::Message, cx: &mut AppCx<'_, Self::Message>);

    /// The interface for the current state. It may borrow from the app: it is dropped before the
    /// next update.
    fn view(&self) -> Element<'_, Self::Message>;

    /// The colors to draw with.
    fn theme(&self) -> Theme {
        Theme::DARK
    }

    /// Whether things may move by themselves. If not, nothing does, whatever the system lets.
    fn may_move(&self) -> bool {
        true
    }

    /// The message, if any, for what the user set in the system for apps to look like: when it
    /// changes, and before the first frame if there is such a preference.
    fn color_scheme_changed(&self, _scheme: Option<ColorScheme>) -> Option<Self::Message> {
        None
    }

    /// Makes the message for files that the user drops on the window, while the app takes some: only
    /// then does the system let them.
    fn takes_files(&self) -> Option<fn(Vec<PathBuf>) -> Self::Message> {
        None
    }

    /// The message, if any, for whether the window has the keyboard now: only then does the user look
    /// at it for sure. It does not have it before the first such call.
    fn focus_changed(&self, _is_focused: bool) -> Option<Self::Message> {
        None
    }

    /// The message, if any, for that the user chose the notice of [`AppCx::notify`]. The window comes
    /// to the front by itself, as far as the system lets it.
    fn notice_chosen(&self) -> Option<Self::Message> {
        None
    }

    /// Called after each frame that was given to the window without an error. After the first one,
    /// other events may come before this. It has to return quickly.
    fn frame_shown(&self) {}
}

/// Text for the clipboard, and the message for whether it is there.
pub(crate) type Copied<M> = (String, fn(bool) -> M);

/// Makes the message for the files that the user chose.
pub(crate) type Chosen<M> = fn(Option<Vec<PathBuf>>) -> M;

/// What an update can ask of the toolkit.
#[derive(Debug)]
pub struct AppCx<'a, M> {
    pub(crate) sender: &'a Sender<M>,
    pub(crate) exit: &'a mut bool,
    pub(crate) title: &'a mut Option<String>,
    pub(crate) announcements: &'a mut Vec<String>,
    pub(crate) language: &'a mut Option<String>,
    pub(crate) copied: &'a mut Option<Copied<M>>,
    pub(crate) choose: &'a mut Option<(String, Chosen<M>)>,
    pub(crate) notice: &'a mut NextNotice,
}

impl<M> AppCx<'_, M> {
    /// A handle other threads can send messages through.
    pub fn sender(&self) -> Sender<M> {
        self.sender.clone()
    }

    /// Closes the window once the update returns.
    pub fn exit(&mut self) {
        *self.exit = true;
    }

    /// Sets the window title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        *self.title = Some(title.into());
    }

    /// Has a screen reader say `text`: something happened that keyboard focus does not show,
    /// such as a message arriving.
    pub fn announce(&mut self, text: impl Into<String>) {
        self.announcements.push(text.into());
    }

    /// Sets the language text is shaped for, as a BCP 47 tag such as `ja-JP`: call it when the
    /// interface language changes, so fonts' language-specific forms follow.
    pub fn set_language(&mut self, tag: impl Into<String>) {
        *self.language = Some(tag.into());
    }

    /// Puts text on the clipboard, in place of what is there: do it only when the user asked.
    /// Then `done` makes the message for whether it worked, as another program can keep the
    /// clipboard locked.
    pub fn copy(&mut self, text: impl Into<String>, done: fn(bool) -> M) {
        *self.copied = Some((text.into(), done));
    }

    /// Has the user choose files in the system's dialog, with this title where the system shows
    /// one. The app goes on meanwhile. Then `done` makes the message for the files, which are none if
    /// the user changed their mind, and `None` if there is no such dialog. While one is open, this
    /// does nothing.
    pub fn choose_files(&mut self, title: impl Into<String>, done: Chosen<M>) {
        *self.choose = Some((title.into(), done));
    }

    /// Tells the user something outside of the window, in the system's own way, in place of the notice
    /// before. `None` takes that one back.
    pub fn notify(&mut self, notice: Option<Notice>) {
        self.notice.put(notice);
    }
}

/// Sends messages to the app from any thread. Messages are queued, then the event loop wakes
/// and runs the update for them in order.
pub struct Sender<M> {
    inner: Arc<Inner<M>>,
}

struct Inner<M> {
    queue: Mutex<Queue<M>>,
    /// There is room for more, or the loop has ended.
    taken: Condvar,
}

/// Wakes the event loop; false once its window is gone.
type Waker = Arc<dyn Fn() -> bool + Send + Sync>;

struct Queue<M> {
    messages: VecDeque<M>,
    waker: Option<Waker>,
    /// The loop has been told about the queued messages and has not drained them yet. Senders
    /// post no wake while it is set: the loop wakes itself for the rest after a frame, so a
    /// producer that never stops cannot keep a wake in the window's queue, ahead of input and
    /// painting, all the time.
    notified: bool,
    /// The loop has ended.
    closed: bool,
}

impl<M> Clone for Sender<M> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<M> fmt::Debug for Sender<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sender")
            .field("queued", &self.lock().messages.len())
            .finish()
    }
}

impl<M> Sender<M> {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                queue: Mutex::new(Queue {
                    messages: VecDeque::new(),
                    waker: None,
                    notified: false,
                    closed: false,
                }),
                taken: Condvar::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Queue<M>> {
        // A panic while holding the lock leaves a valid queue behind.
        self.inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a message and wakes the event loop. Returns false once the loop has ended; the
    /// message is dropped then.
    pub fn send(&self, message: M) -> bool {
        let waker = {
            let mut queue = self.lock();
            if queue.closed {
                return false;
            }
            queue.messages.push_back(message);
            if std::mem::replace(&mut queue.notified, true) {
                return true;
            }
            queue.waker.clone()
        };
        // Queue first, then wake: a wake that finds the queue empty is harmless, a message
        // without a wake would wait for the next event.
        if let Some(wake) = waker
            && !wake()
        {
            // Not posted: let the next send try again.
            self.lock().notified = false;
        }
        true
    }

    /// Like [`send`](Self::send), but waits while `most` messages or more wait already, so that a
    /// thread cannot fill the memory when it is faster than the app. The event loop's own thread
    /// would wait for itself, so it may not call this. Once the loop has ended nothing waits.
    pub fn send_with_room(&self, message: M, most: usize) -> bool {
        /// Another look, in case the loop could not be woken.
        const AGAIN: Duration = Duration::from_millis(100);
        let mut queue = self.lock();
        while queue.messages.len() >= most.max(1) {
            if !queue.notified
                && let Some(wake) = queue.waker.clone()
            {
                queue.notified = true;
                drop(queue);
                let woken = wake();
                queue = self.lock();
                queue.notified &= woken;
                // It may have taken them meanwhile.
                if woken {
                    continue;
                }
            }
            let waited = self.inner.taken.wait_timeout(queue, AGAIN);
            queue = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        drop(queue);
        self.send(message)
    }

    /// Lets the sender wake the loop. Returns whether messages already wait, for the loop to
    /// wake itself.
    pub(crate) fn set_proxy(&self, proxy: Proxy) -> bool {
        self.set_waker(Arc::new(move || proxy.wake()))
    }

    pub(crate) fn set_waker(&self, waker: Waker) -> bool {
        let mut queue = self.lock();
        queue.waker = Some(waker);
        !queue.messages.is_empty()
    }

    /// The loop has ended: later sends fail.
    pub(crate) fn close(&self) {
        let mut queue = self.lock();
        queue.closed = true;
        queue.waker = None;
        queue.messages.clear();
        self.inner.taken.notify_all();
    }

    /// Up to `limit` messages, oldest first, and whether more wait. Senders stay quiet until
    /// [`settle`](Self::settle): messages the updates send go into this batch's backlog.
    pub(crate) fn take(&self, limit: usize) -> (Vec<M>, bool) {
        let mut queue = self.lock();
        let n = queue.messages.len().min(limit);
        let messages = queue.messages.drain(..n).collect();
        self.inner.taken.notify_all();
        (messages, !queue.messages.is_empty())
    }

    /// Whether messages wait with no wake on its way, because posting one failed. If so, marks
    /// the loop notified, as a wake would, so senders stay quiet while it takes them itself.
    pub(crate) fn claim_stranded(&self) -> bool {
        let mut queue = self.lock();
        let stranded = !queue.notified && !queue.messages.is_empty();
        queue.notified |= stranded;
        stranded
    }

    /// After a batch and its frame: true when messages wait, for the loop to wake itself;
    /// otherwise the next send wakes it. Done under the lock, so no send falls between.
    pub(crate) fn settle(&self) -> bool {
        let mut queue = self.lock();
        let more = !queue.messages.is_empty();
        queue.notified = more;
        more
    }
}

/// How the window starts.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The title.
    pub title: String,
    /// The client size in logical pixels.
    pub size: (u32, u32),
    /// The smallest client size, in logical pixels.
    pub min_size: Option<(u32, u32)>,
    /// The fonts; the system's UI fonts when none.
    pub fonts: Option<Fonts>,
    /// The BCP 47 language of the text, for fonts' language-specific forms.
    pub language: Option<String>,
    /// What stands for the app in the title bar and the taskbar, and its color in a light and in a dark
    /// one. It is for the color scheme that the system has at the start.
    pub icon: Option<(&'static Drawing, Color, Color)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            title: String::new(),
            size: (1100, 720),
            min_size: Some((640, 480)),
            fonts: None,
            language: None,
            icon: None,
        }
    }
}

/// Why the app could not run.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The window could not be created or run.
    Window(window::Error),
    /// The fonts could not be loaded.
    Fonts(FontsError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Window(error) => write!(f, "window: {error}"),
            Self::Fonts(error) => write!(f, "fonts: {error}"),
        }
    }
}

impl std::error::Error for Error {}

/// Messages handled per wake before the window gets a frame in: a flood from another thread
/// cannot starve input and drawing.
const BATCH: usize = 256;

/// Opens a window and runs the app until it exits; returns the app.
///
/// The loop does nothing between events: no frames unless something changed, or moves and asked for one.
/// Frames present only the pixels that changed, plus whatever the system exposed.
///
/// # Errors
/// When the fonts cannot be loaded or the window cannot be created.
pub fn run<A: App + 'static>(settings: Settings, app: A) -> Result<A, Error> {
    // The app may start threads as soon as it is in the interface.
    window::prepare();
    let fonts = match settings.fonts {
        Some(fonts) => fonts,
        None => Fonts::system().map_err(Error::Fonts)?,
    };
    let dark = app.theme().dark;
    let mut ui = UserInterface::new(app, fonts, (0, 0), 1.0);
    ui.begin_unfocused();
    ui.be_smooth();
    if let Some(language) = &settings.language {
        ui.set_language(language);
    }
    let runner = Runner {
        _closing: Closing(ui.sender()),
        ui,
        renderer: Renderer::new(),
        canvas: None,
        scene: Scene::new(),
        shown: false,
        presented: false,
        announced: false,
        dark,
        cursor: Cursor::Default,
        ime_allowed: None,
        secret_input: false,
        ime_area: None,
        takes_files: false,
        pending_wake: false,
        proxied: false,
        exiting: false,
        alarm: Alarm::default(),
    };
    let icon = settings.icon.map(|(drawing, light, on_dark)| {
        let color = if dark { on_dark } else { light };
        icon_images(drawing, color)
    });
    let icon = icon.unwrap_or_default();
    let options = WindowOptions {
        title: settings.title,
        size: settings.size,
        min_size: settings.min_size,
        visible: false,
        dark_title_bar: dark,
        icon,
    };
    let result = window::run(options, runner);
    Ok(result.map_err(Error::Window)?.ui.into_app())
}

/// The sides of the icon: what Windows wants from 100 to 200 %, and a large one.
const ICON_SIDES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 128];

fn icon_images(drawing: &Drawing, color: Color) -> Vec<IconImage> {
    let rgb = u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b);
    let image = |side| {
        let pixels = drawing.pixels(side)?.into_iter();
        let pixels = pixels.map(|alpha| u32::from(alpha) << 24 | rgb).collect();
        Some(IconImage { side, pixels })
    };
    ICON_SIDES.into_iter().filter_map(image).collect()
}

/// Closes the queue when it is dropped.
struct Closing<M>(Sender<M>);

impl<M> Drop for Closing<M> {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct Runner<A: App> {
    /// Before the app, also when the window is lost: that may wait for a thread that waits for room.
    _closing: Closing<A::Message>,
    ui: UserInterface<A>,
    renderer: Renderer,
    canvas: Option<Canvas>,
    scene: Scene,
    shown: bool,
    /// A frame reached the window.
    presented: bool,
    /// The app knows about the first one.
    announced: bool,
    /// The title bar is dark.
    dark: bool,
    cursor: Cursor,
    /// What the window was last told; none yet, so the first frame tells it either way.
    ime_allowed: Option<bool>,
    /// The window knows that a secret is typed.
    secret_input: bool,
    /// Where the window was last told the input method's caret is.
    ime_area: Option<window::Rect>,
    /// The window lets the user drop files.
    takes_files: bool,
    /// A batch of messages ran: once its frame is up, settle the queue and wake again if more
    /// wait.
    pending_wake: bool,
    /// The sender has the loop's proxy.
    proxied: bool,
    /// The window is closing: no more updates run.
    exiting: bool,
    /// For the next frame of what moves.
    alarm: Alarm,
}

impl<A: App> Runner<A> {
    fn redraw(&mut self, cx: &mut Context, exposed: Option<window::Rect>) {
        let Some(canvas) = self.canvas.as_mut() else {
            // No surface at this size (zero, or past the renderer's limit): show the window
            // anyway, and keep handling messages without frames between batches.
            if !self.shown {
                self.shown = true;
                cx.set_visible(true);
            }
            self.wake_if_more(cx);
            return;
        };
        self.ui.set_motion_welcome(motion::is_welcome());
        // Drawing can change the app, and with it the theme, which is for the next frame.
        let background = self.ui.background();
        self.ui.draw(&mut self.scene);
        self.alarm.set(self.ui.next_frame(), || {
            let proxy = cx.proxy();
            Box::new(move || proxy.wake())
        });
        self.renderer.render(&mut self.scene, canvas, background);
        if !self.shown {
            // Hidden frames expose the whole window, so this first frame goes up in full.
            self.shown = true;
            cx.set_visible(true);
        }
        let damage: Vec<window::Rect> = self
            .renderer
            .damage()
            .iter()
            .map(|r| window::Rect {
                x: r.x0,
                y: r.y0,
                width: r.width(),
                height: r.height(),
            })
            .chain(exposed)
            .collect();
        let presented = Frame::new(canvas.pixels(), canvas.width(), canvas.height())
            .is_some_and(|frame| cx.present(frame, &damage).is_ok());
        if !presented {
            // The screen missed this frame: the next one goes up in full.
            self.renderer.invalidate();
        } else if std::mem::replace(&mut self.presented, true) {
            self.announced = true;
            self.ui.app().frame_shown();
        } else if !cx.proxy().wake() {
            // The window appears once this event is handled: the app hears on the next wake.
            self.announce();
        }
        self.wake_if_more(cx);
    }

    fn announce(&mut self) {
        if self.presented && !std::mem::replace(&mut self.announced, true) {
            self.ui.app().frame_shown();
        }
    }

    /// After a batch's frame: wake for the next batch if messages wait. When the wake cannot
    /// be posted (the window's queue is full), the next batch runs now instead, and its frame,
    /// which needs no posted message, brings the next try.
    fn wake_if_more(&mut self, cx: &mut Context) {
        if std::mem::take(&mut self.pending_wake)
            && !self.exiting
            && self.ui.settle_messages()
            && !cx.proxy().wake()
        {
            self.run_batch();
        }
    }

    fn run_batch(&mut self) {
        if self.exiting {
            return;
        }
        self.ui.process_messages(BATCH);
        // Senders stay quiet until the frame is up: the loop wakes itself then if more wait,
        // so input and painting get their turn between batches.
        self.pending_wake = true;
    }

    /// Passes what the interface wants on to the window.
    fn apply(&mut self, cx: &mut Context) {
        if self.ui.take_exit() {
            self.exiting = true;
        }
        if self.exiting {
            cx.exit();
            return;
        }
        // A sender's wake failed to post: the loop takes the messages itself, one batch a frame
        // as with wakes.
        if !self.pending_wake && self.ui.claim_stranded_messages() {
            self.run_batch();
            if self.ui.take_exit() {
                self.exiting = true;
                cx.exit();
                return;
            }
        }
        if self.ui.take_redraw() || self.pending_wake {
            cx.request_redraw();
        }
        let cursor = self.ui.cursor();
        if cursor != self.cursor {
            self.cursor = cursor;
            cx.set_cursor(cursor);
        }
        let ime = self.ui.ime_allowed();
        if self.ime_allowed != Some(ime) {
            self.ime_allowed = Some(ime);
            cx.set_ime_allowed(ime);
        }
        let takes_files = self.ui.app().takes_files().is_some();
        if takes_files != self.takes_files {
            self.takes_files = takes_files;
            cx.take_files(takes_files);
        }
        let secret = self.ui.is_secret_focused();
        if secret != self.secret_input {
            self.secret_input = secret;
            cx.set_secret_input(secret);
        }
        if let Some(area) = self.ui.ime_cursor_area()
            && self.ime_area != Some(area)
        {
            self.ime_area = Some(area);
            cx.set_ime_cursor_area(area);
        }
        let dark = self.ui.app().theme().dark;
        if dark != self.dark {
            self.dark = dark;
            cx.set_dark_title_bar(dark);
        }
        if let Some(title) = self.ui.take_title() {
            cx.set_title(&title);
        }
        if let Some(tree) = self.ui.take_access_tree() {
            cx.set_access_tree(tree);
        }
        for text in self.ui.take_announcements() {
            cx.announce(&text);
        }
        if let Some(title) = self.ui.take_choose_files() {
            cx.choose_files(&title);
        }
        if let Some(notice) = self.ui.take_notice() {
            cx.notify(notice.as_ref());
        }
    }
}

impl<A: App> Handler for Runner<A> {
    fn event(&mut self, cx: &mut Context, event: window::Event) {
        if !self.proxied {
            self.proxied = true;
            if self.ui.sender().set_proxy(cx.proxy()) {
                cx.proxy().wake();
            }
        }
        match event {
            window::Event::RedrawRequested { exposed } => self.redraw(cx, exposed),
            window::Event::CloseRequested => {
                self.exiting = true;
                cx.exit();
                return;
            }
            window::Event::Resized { width, height } => {
                self.ui.event(event);
                let background = self.ui.background();
                self.canvas = Canvas::new(width, height, background);
            }
            window::Event::Wake => {
                self.announce();
                self.run_batch();
            }
            other => self.ui.event(other),
        }
        // A clipboard another program keeps locked loses a copy, and a cut keeps its text.
        self.ui
            .write_clipboard_with(|text| cx.set_clipboard_text(text).is_ok());
        self.ui.paste_with(|| cx.clipboard_text());
        self.apply(cx);
    }
}
