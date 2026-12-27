//! Linux: a Wayland window when the session is Wayland and the compositor offers what the
//! backend needs, an X11 one otherwise (ADR 0036). `DUYDAS_WINDOW_BACKEND` (`wayland` or `x11`)
//! forces one.

use std::cell::Cell;

use super::{Cursor, Error, Frame, Handler, Notice, Rect, WindowOptions, wayland, x11};

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Marks the thread as running a window, whichever backend runs it, until dropped.
struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.set(false));
    }
}

/// The window, from inside the handler, on whichever backend runs it.
#[derive(Debug)]
pub(crate) enum Context {
    X11(x11::Context),
    Wayland(wayland::Context),
}

/// Wakes the loop from any thread.
#[derive(Debug, Clone)]
pub(crate) enum Proxy {
    X11(x11::Proxy),
    Wayland(wayland::Proxy),
}

/// Which backend `DUYDAS_WINDOW_BACKEND` asks for, if any.
fn forced() -> Option<&'static str> {
    match std::env::var("DUYDAS_WINDOW_BACKEND").ok()?.as_str() {
        "wayland" => Some("wayland"),
        "x11" => Some("x11"),
        _ => None,
    }
}

pub(crate) fn run<H: Handler + 'static>(options: &WindowOptions, handler: H) -> Result<H, Error> {
    // Each backend guards its own thread too; this one also keeps a handler running on one
    // backend from opening a window on the other.
    if ACTIVE.with(|active| active.replace(true)) {
        return Err(Error::AlreadyRunning);
    }
    let _running = Running;
    match forced() {
        Some("x11") => x11::run(options, handler),
        Some(_) => wayland::run(options, handler).map_err(|(_, error)| error),
        None => match wayland::run(options, handler) {
            Ok(handler) => Ok(handler),
            // No Wayland session, or a compositor without what the backend needs: XWayland,
            // or an X server, still runs the window.
            Err((Some(handler), _)) => x11::run(options, handler),
            Err((None, error)) => Err(error),
        },
    }
}

macro_rules! either {
    ($self:expr, $cx:ident => $body:expr) => {
        match $self {
            Context::X11($cx) => $body,
            Context::Wayland($cx) => $body,
        }
    };
}

impl Context {
    pub(crate) fn size(&self) -> (u32, u32) {
        either!(self, cx => cx.size())
    }
    pub(crate) fn scale_factor(&self) -> f32 {
        either!(self, cx => cx.scale_factor())
    }
    pub(crate) fn request_redraw(&mut self) {
        either!(self, cx => cx.request_redraw());
    }
    pub(crate) fn present(&mut self, frame: Frame<'_>, damage: &[Rect]) -> Result<(), Error> {
        either!(self, cx => cx.present(frame, damage))
    }
    pub(crate) fn set_visible(&mut self, visible: bool) {
        either!(self, cx => cx.set_visible(visible));
    }
    pub(crate) fn set_title(&mut self, title: &str) {
        either!(self, cx => cx.set_title(title));
    }
    pub(crate) fn set_dark_title_bar(&mut self, dark: bool) {
        either!(self, cx => cx.set_dark_title_bar(dark));
    }
    pub(crate) fn set_access_tree(&mut self, tree: crate::access::Tree) {
        either!(self, cx => cx.set_access_tree(tree));
    }
    pub(crate) fn announce(&mut self, text: &str) {
        either!(self, cx => cx.announce(text));
    }
    pub(crate) fn set_cursor(&mut self, cursor: Cursor) {
        either!(self, cx => cx.set_cursor(cursor));
    }
    pub(crate) fn set_ime_allowed(&mut self, allowed: bool) {
        either!(self, cx => cx.set_ime_allowed(allowed));
    }
    pub(crate) fn set_ime_cursor_area(&mut self, area: Rect) {
        either!(self, cx => cx.set_ime_cursor_area(area));
    }
    pub(crate) fn clipboard_text(&mut self) -> Option<String> {
        either!(self, cx => cx.clipboard_text())
    }
    pub(crate) fn set_clipboard_text(&mut self, text: &str) -> Result<(), Error> {
        either!(self, cx => cx.set_clipboard_text(text))
    }
    pub(crate) fn take_files(&mut self, take: bool) {
        either!(self, cx => cx.take_files(take));
    }
    pub(crate) fn notify(&mut self, notice: Option<&Notice>) {
        either!(self, cx => cx.notify(notice));
    }
    pub(crate) fn choose_files(&mut self, title: &str) {
        either!(self, cx => cx.choose_files(title));
    }
    pub(crate) fn proxy(&self) -> Proxy {
        match self {
            Context::X11(cx) => Proxy::X11(cx.proxy()),
            Context::Wayland(cx) => Proxy::Wayland(cx.proxy()),
        }
    }
    pub(crate) fn exit(&mut self) {
        either!(self, cx => cx.exit());
    }
}

impl Proxy {
    pub(crate) fn wake(&self) -> bool {
        match self {
            Proxy::X11(proxy) => proxy.wake(),
            Proxy::Wayland(proxy) => proxy.wake(),
        }
    }
}
