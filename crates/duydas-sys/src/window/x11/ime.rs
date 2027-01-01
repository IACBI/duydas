//! Input methods through XIM: an input context with on-the-spot preedit callbacks, so the app
//! draws the composition inline, as on Windows.
//!
//! The callbacks run inside Xlib calls the backend makes (`XFilterEvent`, `Xutf8ResetIC`,
//! focus changes). They only record what happened, in [`Ime::events`]; the backend moves those
//! into its event queue after each call. No `RefCell` borrow of this state is held across an
//! Xlib call.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_int, c_long, c_short};
use std::ptr;
use std::sync::{Mutex, OnceLock, PoisonError};

use super::super::ImeEvent;
use super::conn::Conn;
use super::ffi::{
    self, Display, KeySym, Window, XIC, XIM, XIMCallback, XIMProc, XIMStartProc, XIMStyle,
    XPointer, xn,
};

/// The callbacks an input context is given, kept at a fixed address while it lives.
#[derive(Debug)]
struct Callbacks {
    start: XIMCallback<XIMStartProc>,
    done: XIMCallback<XIMProc>,
    draw: XIMCallback<XIMProc>,
    caret: XIMCallback<XIMProc>,
    destroy: XIMCallback<XIMProc>,
}

/// A method and the context made with it.
#[derive(Debug, Clone, Copy)]
struct Pair {
    im: XIM,
    ic: XIC,
    /// Events the context needs to see.
    mask: c_long,
}

/// Input method state for the window: the server the environment names, while it runs, and
/// Xlib's own method, which composes accented letters with dead keys and is used whenever the
/// server's context is not (input methods disallowed, no server running).
#[derive(Debug)]
pub(super) struct Ime {
    x: &'static ffi::Xlib,
    dpy: *mut Display,
    window: Window,
    server: Cell<Option<Pair>>,
    own: Cell<Option<Pair>>,
    callbacks: RefCell<Option<Box<Callbacks>>>,
    /// The composition, by character, and the caret in it.
    preedit: RefCell<Vec<char>>,
    caret: Cell<usize>,
    pub(super) composing: Cell<bool>,
    /// The composition ended; its End waits for a commit that may follow in the same batch.
    pub(super) end_pending: Cell<bool>,
    /// What the callbacks reported, for the backend to queue.
    pub(super) events: RefCell<Vec<ImeEvent>>,
    /// Events the contexts need to see, added to the window's event mask.
    pub(super) filter_mask: Cell<c_long>,
    /// The window has keyboard focus.
    focused: Cell<bool>,
    /// The server went away since the window last looked.
    pub(super) lost: Cell<bool>,
    /// The app allows input methods.
    allowed: Cell<bool>,
    /// The context given focus, as last set; null for none.
    focus: Cell<XIC>,
    spot: Cell<Option<ffi::XPoint>>,
}

/// Makes `LC_CTYPE` a UTF-8 locale if the program never chose one, as XIM needs a locale it
/// supports. Done once for the process, before the first input method opens; the change is
/// process-wide, so no other thread may use the locale meanwhile.
pub(in crate::window) fn set_locale() {
    static LOCALE: OnceLock<()> = OnceLock::new();
    LOCALE.get_or_init(|| {
        let is_c = || {
            // SAFETY: a null locale only queries the current one.
            let current = unsafe { ffi::setlocale(ffi::LC_CTYPE, ptr::null()) };
            if current.is_null() {
                return true;
            }
            // SAFETY: setlocale returned a C string valid until the next setlocale call.
            let name = unsafe { CStr::from_ptr(current) }.to_bytes();
            matches!(name, b"C" | b"POSIX")
        };
        if is_c() {
            // SAFETY: an empty name takes the locale from the environment.
            unsafe { ffi::setlocale(ffi::LC_CTYPE, c"".as_ptr()) };
        }
        if is_c() {
            // SAFETY: a constant locale name.
            unsafe { ffi::setlocale(ffi::LC_CTYPE, c"C.UTF-8".as_ptr()) };
        }
    });
}

/// The same, and has Xlib use it.
pub(super) fn ensure_locale(x: &'static ffi::Xlib) {
    set_locale();
    static MODIFIERS: OnceLock<()> = OnceLock::new();
    MODIFIERS.get_or_init(|| {
        // SAFETY: an empty modifier list takes XMODIFIERS from the environment.
        unsafe { (x.XSetLocaleModifiers)(c"".as_ptr()) };
    });
}

impl Ime {
    pub(super) fn new(conn: &Conn, window: Window) -> Self {
        ensure_locale(conn.x);
        Self {
            x: conn.x,
            dpy: conn.dpy,
            window,
            server: Cell::new(None),
            own: Cell::new(None),
            callbacks: RefCell::new(None),
            preedit: RefCell::new(Vec::new()),
            caret: Cell::new(0),
            composing: Cell::new(false),
            end_pending: Cell::new(false),
            events: RefCell::new(Vec::new()),
            filter_mask: Cell::new(0),
            focused: Cell::new(false),
            lost: Cell::new(false),
            allowed: Cell::new(true),
            focus: Cell::new(ptr::null_mut()),
            spot: Cell::new(None),
        }
    }

    /// Opens the input method and creates the context. `self` must stay at this address
    /// until [`close`](Self::close): the callbacks find it there.
    pub(super) fn open(&self) {
        // SAFETY: a plain query with no preconditions.
        if unsafe { (self.x.XSupportsLocale)() } == 0 {
            return;
        }
        let client = ptr::from_ref(self).cast_mut().cast::<c_char>();
        let callbacks = Box::new(Callbacks {
            start: XIMCallback {
                client_data: client,
                callback: preedit_start,
            },
            done: XIMCallback {
                client_data: client,
                callback: preedit_done,
            },
            draw: XIMCallback {
                client_data: client,
                callback: preedit_draw,
            },
            caret: XIMCallback {
                client_data: client,
                callback: preedit_caret,
            },
            destroy: XIMCallback {
                client_data: client,
                callback: im_destroyed,
            },
        });
        *self.callbacks.borrow_mut() = Some(callbacks);
        self.own.set(self.open_pair(c"@im=none"));
        let named = server_named();
        if named {
            self.open_server();
        }
        self.sync();
    }

    /// The root's list of input method servers changed: a server the environment names may
    /// have started, or come back. Called on the window's own thread, from its own display's
    /// events: Xlib's instantiate callbacks are one list for the whole process, called with
    /// whichever display noticed, so they are not used.
    pub(super) fn servers_changed(&self) {
        if self.callbacks.borrow().is_none() || self.server.get().is_some() || !server_named() {
            return;
        }
        if self.open_server() {
            self.sync();
            self.apply_spot();
        }
    }

    /// The server's context and the events it filters, while it is open.
    #[cfg(test)]
    pub(super) fn server_context(&self) -> Option<(XIC, c_long)> {
        self.server.get().map(|pair| (pair.ic, pair.mask))
    }

    /// Opens the server the environment names, with its context; false if it is not there.
    fn open_server(&self) -> bool {
        let Some(pair) = self.open_pair(c"") else {
            return false;
        };
        // Xlib may give a new context its key filters at once: it has none until it is the
        // current one, or a password field's keys would reach the server.
        // SAFETY: the context was just made.
        unsafe { (self.x.XUnsetICFocus)(pair.ic) };
        let callbacks = self.callbacks.borrow();
        if let Some(callbacks) = callbacks.as_ref() {
            let destroy = &raw const callbacks.destroy;
            // SAFETY: im is open; the callback struct lives in a box kept until close; the list
            // ends with a null name.
            unsafe {
                (self.x.XSetIMValues)(
                    pair.im,
                    xn::DESTROY_CALLBACK.as_ptr(),
                    destroy,
                    ptr::null::<c_char>(),
                )
            };
        }
        drop(callbacks);
        self.server.set(Some(pair));
        true
    }

    /// Opens the method `modifiers` choose (empty: the environment's) and a context with it.
    fn open_pair(&self, modifiers: &CStr) -> Option<Pair> {
        let x = self.x;
        // The modifiers are the process's: windows on other threads must not see this choice.
        static MODIFIERS: Mutex<()> = Mutex::new(());
        let guard = MODIFIERS.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: a modifier string that lives for the call.
        unsafe { (x.XSetLocaleModifiers)(modifiers.as_ptr()) };
        // SAFETY: dpy is open; null database and names take the defaults.
        let im =
            unsafe { (x.XOpenIM)(self.dpy, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
        // SAFETY: back to the environment's choice, for a server that appears later.
        unsafe { (x.XSetLocaleModifiers)(c"".as_ptr()) };
        drop(guard);
        if im.is_null() {
            return None;
        }
        let style = self.choose_style(im);
        let ic = self.create_ic(im, style);
        if ic.is_null() {
            // SAFETY: im is the method opened above, closed once.
            unsafe { (x.XCloseIM)(im) };
            return None;
        }
        let mut mask: c_long = 0;
        // SAFETY: ic is live; the value pointer points to a live long; the list ends with null.
        unsafe {
            (x.XGetICValues)(
                ic,
                xn::FILTER_EVENTS.as_ptr(),
                &raw mut mask,
                ptr::null::<c_char>(),
            )
        };
        Some(Pair { im, ic, mask })
    }

    /// The context keys go through: the server's while input methods are allowed, Xlib's own
    /// otherwise or while no server runs.
    fn current(&self) -> Option<Pair> {
        let server = self.server.get().filter(|_| self.allowed.get());
        server.or(self.own.get())
    }

    /// Brings focus and the event mask in line with which context is current. Called after
    /// Xlib calls, never from inside a callback that a context's end runs.
    pub(super) fn sync(&self) {
        let mask = [self.server.get(), self.own.get()]
            .into_iter()
            .flatten()
            .fold(0, |mask, pair| mask | pair.mask);
        self.filter_mask.set(mask);
        self.sync_focus();
    }

    /// The best input style the method offers: inline preedit if it can.
    fn choose_style(&self, im: XIM) -> XIMStyle {
        let mut styles: *mut ffi::XIMStyles = ptr::null_mut();
        // SAFETY: im is open; the out-pointer points to a live local; the list ends with null.
        let failed = unsafe {
            (self.x.XGetIMValues)(
                im,
                xn::QUERY_INPUT_STYLE.as_ptr(),
                &raw mut styles,
                ptr::null::<c_char>(),
            )
        };
        // None offered if the query failed: the plainest style.
        let mut offered: Vec<XIMStyle> = Vec::new();
        if let Some(list) = ptr::NonNull::new(styles).filter(|_| failed.is_null()) {
            // SAFETY: Xlib returned a live XIMStyles.
            let list = unsafe { list.as_ref() };
            if !list.supported_styles.is_null() {
                // SAFETY: the list holds count_styles styles.
                let supported = unsafe {
                    std::slice::from_raw_parts(
                        list.supported_styles,
                        usize::from(list.count_styles),
                    )
                };
                offered = supported.to_vec();
            }
            // SAFETY: the styles came from XGetIMValues and are freed once.
            unsafe { (self.x.XFree)(styles.cast()) };
        }
        preferred_style(&offered)
    }

    fn create_ic(&self, im: XIM, style: XIMStyle) -> XIC {
        let x = self.x;
        let window = self.window;
        if style & ffi::XIM_PREEDIT_CALLBACKS == 0 {
            // SAFETY: im is open; the values have the types the names take; the list ends null.
            return unsafe {
                (x.XCreateIC)(
                    im,
                    xn::INPUT_STYLE.as_ptr(),
                    style,
                    xn::CLIENT_WINDOW.as_ptr(),
                    window,
                    xn::FOCUS_WINDOW.as_ptr(),
                    window,
                    ptr::null::<c_char>(),
                )
            };
        }
        let guard = self.callbacks.borrow();
        let Some(callbacks) = guard.as_ref() else {
            return ptr::null_mut();
        };
        // SAFETY: the callback structs live in a box kept until close; the list ends with null.
        let preedit = unsafe {
            (x.XVaCreateNestedList)(
                0,
                xn::PREEDIT_START.as_ptr(),
                &raw const callbacks.start,
                xn::PREEDIT_DONE.as_ptr(),
                &raw const callbacks.done,
                xn::PREEDIT_DRAW.as_ptr(),
                &raw const callbacks.draw,
                xn::PREEDIT_CARET.as_ptr(),
                &raw const callbacks.caret,
                ptr::null::<c_char>(),
            )
        };
        // The box stays put while the Ime lives: the pointers outlast the borrow.
        drop(guard);
        if preedit.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: im is open; the values have the types the names take; the list ends null.
        let ic = unsafe {
            (x.XCreateIC)(
                im,
                xn::INPUT_STYLE.as_ptr(),
                style,
                xn::CLIENT_WINDOW.as_ptr(),
                window,
                xn::FOCUS_WINDOW.as_ptr(),
                window,
                xn::PREEDIT_ATTRIBUTES.as_ptr(),
                preedit,
                ptr::null::<c_char>(),
            )
        };
        // SAFETY: the nested list came from XVaCreateNestedList and is freed once.
        unsafe { (x.XFree)(preedit) };
        ic
    }

    /// Asks Xlib to call back when an input method server starts.
    /// The context keys go through, if there is one.
    pub(super) fn ic(&self) -> Option<XIC> {
        self.current().map(|pair| pair.ic)
    }

    /// Whether keys go through a context.
    pub(super) fn active(&self) -> bool {
        self.current().is_some()
    }

    /// Whether keys go through the server's context, which may take them for a composition.
    pub(super) fn serving(&self) -> bool {
        self.allowed.get() && self.server.get().is_some()
    }

    /// The contexts that may hold text a keycode-0 event carries: the server's commit, or the
    /// letter Xlib's own method composed. The second says whether it is the server's.
    pub(super) fn carrier_contexts(&self) -> impl Iterator<Item = (XIC, bool)> {
        let server = self.server.get().map(|pair| (pair.ic, true));
        let own = self.own.get().map(|pair| (pair.ic, false));
        server.into_iter().chain(own)
    }

    /// The window gained or lost keyboard focus.
    pub(super) fn set_focus(&self, focused: bool) {
        self.focused.set(focused);
        self.sync_focus();
    }

    /// The app allowed input methods or stopped allowing them.
    pub(super) fn set_allowed(&self, allowed: bool) {
        self.allowed.set(allowed);
        self.sync_focus();
    }

    /// Gives the current context focus while the window has it, and takes it from the other.
    fn sync_focus(&self) {
        let want = if self.focused.get() {
            self.ic().unwrap_or(ptr::null_mut())
        } else {
            ptr::null_mut()
        };
        let had = self.focus.replace(want);
        if had == want {
            return;
        }
        if !had.is_null() {
            // SAFETY: `focus` only holds a live context: closing one clears it.
            unsafe { (self.x.XUnsetICFocus)(had) };
        }
        if !want.is_null() {
            // SAFETY: the current context is live.
            unsafe { (self.x.XSetICFocus)(want) };
        }
    }

    /// Ends a composition and gives back what it held, so the user's text is kept.
    pub(super) fn reset(&self) -> Option<String> {
        let ic = self.server.get()?.ic;
        // SAFETY: ic is live.
        let text = unsafe { (self.x.Xutf8ResetIC)(ic) };
        if text.is_null() {
            return None;
        }
        // SAFETY: Xlib returned a C string, valid until freed.
        let owned = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: the string came from Xutf8ResetIC and is freed once.
        unsafe { (self.x.XFree)(text.cast()) };
        Some(owned)
    }

    /// Where the candidate window should open: below the text cursor.
    pub(super) fn set_spot(&self, x: i32, y: i32) {
        let clamp = |v: i32| {
            c_short::try_from(v.clamp(i32::from(c_short::MIN), i32::from(c_short::MAX)))
                .unwrap_or(0)
        };
        self.spot.set(Some(ffi::XPoint {
            x: clamp(x),
            y: clamp(y),
        }));
        self.apply_spot();
    }

    fn apply_spot(&self) {
        let (Some(pair), Some(mut spot)) = (self.server.get(), self.spot.get()) else {
            return;
        };
        let x = self.x;
        // SAFETY: the point is a live local; the list ends with null.
        let list = unsafe {
            (x.XVaCreateNestedList)(
                0,
                xn::SPOT_LOCATION.as_ptr(),
                &raw mut spot,
                ptr::null::<c_char>(),
            )
        };
        if list.is_null() {
            return;
        }
        // SAFETY: the context is live; the nested list is valid; the list ends with null.
        unsafe {
            (x.XSetICValues)(
                pair.ic,
                xn::PREEDIT_ATTRIBUTES.as_ptr(),
                list,
                ptr::null::<c_char>(),
            )
        };
        // SAFETY: the nested list came from XVaCreateNestedList and is freed once.
        unsafe { (x.XFree)(list) };
    }

    /// The keysym and text of a key press, through the input context.
    pub(super) fn lookup(&self, ic: XIC, key: &mut ffi::XKeyEvent) -> (c_int, KeySym, String) {
        let mut buffer = vec![0_u8; 64];
        loop {
            let mut keysym: KeySym = 0;
            let mut status: c_int = 0;
            let len = c_int::try_from(buffer.len()).unwrap_or(c_int::MAX);
            // SAFETY: ic is live; the event is a live key press; the buffer's length is passed.
            let written = unsafe {
                (self.x.Xutf8LookupString)(
                    ic,
                    key,
                    buffer.as_mut_ptr().cast(),
                    len,
                    &raw mut keysym,
                    &raw mut status,
                )
            };
            let written = usize::try_from(written).unwrap_or(0);
            if status == ffi::X_BUFFER_OVERFLOW && written > buffer.len() {
                buffer.resize(written, 0);
                continue;
            }
            let text = String::from_utf8_lossy(&buffer[..written.min(buffer.len())]).into_owned();
            return (status, keysym, text);
        }
    }

    /// Destroys the contexts and closes the methods, unless the server already did.
    pub(super) fn close(&self) {
        self.focus.set(ptr::null_mut());
        for pair in [self.server.take(), self.own.take()].into_iter().flatten() {
            // SAFETY: the context is live and destroyed once.
            unsafe { (self.x.XDestroyIC)(pair.ic) };
            // SAFETY: the method is open and closed once.
            unsafe { (self.x.XCloseIM)(pair.im) };
        }
        self.filter_mask.set(0);
    }

    fn report_preedit(&self) {
        let text: String = self.preedit.borrow().iter().collect();
        let caret = self.caret.get();
        let cursor = text
            .char_indices()
            .nth(caret)
            .map_or(text.len(), |(at, _)| at);
        self.events.borrow_mut().push(ImeEvent::Preedit {
            text,
            cursor: Some(cursor),
        });
    }
}

/// Applies a preedit draw: `length` characters from `first` replaced by `text` (deleted if
/// none). Out-of-range positions are clamped.
pub(super) fn apply_draw(
    buffer: &mut Vec<char>,
    first: usize,
    length: usize,
    text: Option<&[char]>,
) {
    let first = first.min(buffer.len());
    let end = first.saturating_add(length).min(buffer.len());
    let insert = text.unwrap_or(&[]);
    buffer.splice(first..end, insert.iter().copied());
}

/// The caret after a caret callback.
pub(super) fn move_caret(caret: usize, len: usize, direction: c_int, position: c_int) -> usize {
    let target = match direction {
        ffi::XIM_FORWARD_CHAR => caret.saturating_add(1),
        ffi::XIM_BACKWARD_CHAR => caret.saturating_sub(1),
        ffi::XIM_LINE_START => 0,
        ffi::XIM_LINE_END => len,
        ffi::XIM_ABSOLUTE_POSITION => usize::try_from(position).unwrap_or(0),
        ffi::XIM_DONT_CHANGE => caret,
        _ => caret,
    };
    target.min(len)
}

/// The state a callback's client data points to.
///
/// # Safety
/// `client` must be the pointer `Ime::open` gave Xlib, and the Ime must be alive.
unsafe fn state<'a>(client: XPointer) -> Option<&'a Ime> {
    // SAFETY: the caller's contract; the Ime is only read through shared references.
    unsafe { client.cast::<Ime>().as_ref() }
}

unsafe extern "C" fn preedit_start(_ic: XIC, client: XPointer, _call: XPointer) -> c_int {
    // SAFETY: Xlib passes back the client data Ime::open registered.
    let Some(ime) = (unsafe { state(client) }) else {
        return -1;
    };
    ime.preedit.borrow_mut().clear();
    ime.caret.set(0);
    if ime.end_pending.replace(false) {
        ime.events.borrow_mut().push(ImeEvent::End);
    }
    ime.composing.set(true);
    ime.events.borrow_mut().push(ImeEvent::Start);
    // No limit on the composition's length.
    -1
}

unsafe extern "C" fn preedit_done(_ic: XIC, client: XPointer, _call: XPointer) {
    // SAFETY: Xlib passes back the client data Ime::open registered.
    let Some(ime) = (unsafe { state(client) }) else {
        return;
    };
    if ime.composing.replace(false) {
        ime.preedit.borrow_mut().clear();
        ime.end_pending.set(true);
    }
}

unsafe extern "C" fn preedit_draw(_ic: XIC, client: XPointer, call: XPointer) {
    // SAFETY: Xlib passes back the client data Ime::open registered.
    let Some(ime) = (unsafe { state(client) }) else {
        return;
    };
    // SAFETY: for a draw callback, call data is a live XIMPreeditDrawCallbackStruct or null.
    let Some(draw) = (unsafe { call.cast::<ffi::XIMPreeditDrawCallbackStruct>().as_ref() }) else {
        return;
    };
    // SAFETY: the text pointer is null or points to a live XIMText.
    let text = unsafe { draw.text.as_ref() }.map(decode);
    if !ime.composing.get() {
        // Some methods draw without starting.
        ime.composing.set(true);
        ime.events.borrow_mut().push(ImeEvent::Start);
    }
    let first = usize::try_from(draw.chg_first).unwrap_or(0);
    let length = usize::try_from(draw.chg_length).unwrap_or(0);
    {
        let mut buffer = ime.preedit.borrow_mut();
        match &text {
            // Only the styling changed.
            Some(None) => {}
            Some(Some(chars)) => apply_draw(&mut buffer, first, length, Some(chars)),
            None => apply_draw(&mut buffer, first, length, None),
        }
        let len = buffer.len();
        ime.caret
            .set(usize::try_from(draw.caret).unwrap_or(0).min(len));
    }
    ime.report_preedit();
}

/// The characters of an XIMText; None when only its feedback is given.
fn decode(text: &ffi::XIMText) -> Option<Vec<char>> {
    let len = usize::from(text.length);
    if text.encoding_is_wchar != 0 {
        // SAFETY: with encoding_is_wchar set, the union holds the wide-character pointer.
        let wide = unsafe { text.string.wide_char };
        if wide.is_null() {
            return None;
        }
        // SAFETY: the method gives `length` wide characters.
        let units = unsafe { std::slice::from_raw_parts(wide, len) };
        Some(
            units
                .iter()
                .filter_map(|&u| u32::try_from(u).ok().and_then(char::from_u32))
                .collect(),
        )
    } else {
        // SAFETY: otherwise the union holds the multibyte pointer.
        let bytes = unsafe { text.string.multi_byte };
        if bytes.is_null() {
            return None;
        }
        // The text is in the locale's encoding, which need not be UTF-8 (EUC-JP, say): the C
        // library converts it under the same locale.
        // SAFETY: a NUL-terminated string; a null destination only counts.
        let count = unsafe { ffi::mbstowcs(ptr::null_mut(), bytes, 0) };
        if count == usize::MAX {
            // Not valid in the locale's encoding.
            return Some(Vec::new());
        }
        let mut wide = vec![0_i32; count + 1];
        // SAFETY: the buffer has room for count characters and the terminator.
        unsafe { ffi::mbstowcs(wide.as_mut_ptr(), bytes, count + 1) };
        Some(
            wide[..count]
                .iter()
                .filter_map(|&u| u32::try_from(u).ok().and_then(char::from_u32))
                .take(len)
                .collect(),
        )
    }
}

unsafe extern "C" fn preedit_caret(_ic: XIC, client: XPointer, call: XPointer) {
    // SAFETY: Xlib passes back the client data Ime::open registered.
    let Some(ime) = (unsafe { state(client) }) else {
        return;
    };
    // SAFETY: for a caret callback, call data is a live XIMPreeditCaretCallbackStruct or null.
    let Some(caret) = (unsafe { call.cast::<ffi::XIMPreeditCaretCallbackStruct>().as_mut() })
    else {
        return;
    };
    let len = ime.preedit.borrow().len();
    let moved = move_caret(ime.caret.get(), len, caret.direction, caret.position);
    ime.caret.set(moved);
    caret.position = c_int::try_from(moved).unwrap_or(c_int::MAX);
    if ime.composing.get() {
        ime.report_preedit();
    }
}

unsafe extern "C" fn im_destroyed(_im: XIC, client: XPointer, _call: XPointer) {
    // SAFETY: Xlib passes back the client data Ime::open registered.
    let Some(ime) = (unsafe { state(client) }) else {
        return;
    };
    // The server is gone, and with it the method and the context: never touch them again.
    if let Some(pair) = ime.server.take()
        && ime.focus.get() == pair.ic
    {
        ime.focus.set(ptr::null_mut());
    }
    if ime.composing.replace(false) {
        ime.preedit.borrow_mut().clear();
        ime.events.borrow_mut().push(ImeEvent::End);
    }
    // Xlib's own method takes over at the next sync, outside this callback, until the server
    // registers again; a replacement may have already.
    ime.lost.set(true);
}

/// The style to ask for of those a method offers: inline preedit if it can, else none drawn
/// by the method in the window.
fn preferred_style(offered: &[XIMStyle]) -> XIMStyle {
    [
        ffi::XIM_PREEDIT_CALLBACKS | ffi::XIM_STATUS_NOTHING,
        ffi::XIM_PREEDIT_CALLBACKS | ffi::XIM_STATUS_NONE,
        ffi::XIM_PREEDIT_NOTHING | ffi::XIM_STATUS_NOTHING,
        ffi::XIM_PREEDIT_NOTHING | ffi::XIM_STATUS_NONE,
        ffi::XIM_PREEDIT_NONE | ffi::XIM_STATUS_NONE,
    ]
    .into_iter()
    .find(|style| offered.contains(style))
    .unwrap_or(ffi::XIM_PREEDIT_NOTHING | ffi::XIM_STATUS_NOTHING)
}

/// Whether XMODIFIERS names an input method server, which may start after the window. Xlib
/// takes the first `@im=` it finds; `none` and `local` are its own method.
pub(super) fn server_named() -> bool {
    std::env::var("XMODIFIERS").is_ok_and(|modifiers| named_server(&modifiers))
}

fn named_server(modifiers: &str) -> bool {
    modifiers
        .split('@')
        .find_map(|part| part.strip_prefix("im="))
        .is_some_and(|name| !name.is_empty() && name != "none" && name != "local")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// `cargo test` runs these on threads of one process, and setlocale is process-wide:
    /// its returned string is only valid until the next call.
    static LOCALE: Mutex<()> = Mutex::new(());

    /// A program that never chose a locale runs in "C", where XIM has no multibyte text.
    #[test]
    fn the_locale_becomes_one_xim_has_text_in() {
        let Some(x) = ffi::xlib() else { return };
        let _locale = LOCALE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ensure_locale(x);
        // SAFETY: a null locale only queries the current one.
        let current = unsafe { ffi::setlocale(ffi::LC_CTYPE, ptr::null()) };
        assert!(!current.is_null());
        // SAFETY: setlocale returned a C string valid until the next setlocale call.
        let name = unsafe { CStr::from_ptr(current) }.to_bytes();
        assert!(
            !matches!(name, b"C" | b"POSIX"),
            "LC_CTYPE stayed {}",
            String::from_utf8_lossy(name)
        );
    }

    #[test]
    fn inline_preedit_is_preferred() {
        let callbacks = ffi::XIM_PREEDIT_CALLBACKS | ffi::XIM_STATUS_NOTHING;
        let callbacks_no_status = ffi::XIM_PREEDIT_CALLBACKS | ffi::XIM_STATUS_NONE;
        let nothing = ffi::XIM_PREEDIT_NOTHING | ffi::XIM_STATUS_NOTHING;
        let nothing_no_status = ffi::XIM_PREEDIT_NOTHING | ffi::XIM_STATUS_NONE;
        let none = ffi::XIM_PREEDIT_NONE | ffi::XIM_STATUS_NONE;
        // What IBus and fcitx5 offer, with styles this window cannot draw for.
        let position = 0x0004 | ffi::XIM_STATUS_NOTHING;
        let offered = [position, nothing, callbacks_no_status, callbacks, none];
        assert_eq!(preferred_style(&offered), callbacks);
        // Each one a method may offer without the ones before it.
        let ranked = [
            callbacks,
            callbacks_no_status,
            nothing,
            nothing_no_status,
            none,
        ];
        for (at, &style) in ranked.iter().enumerate() {
            assert_eq!(preferred_style(&ranked[at..]), style);
            assert_eq!(preferred_style(&[position, style]), style);
        }
        // A method that offers none of them gets the plainest style.
        assert_eq!(preferred_style(&[position]), nothing);
        assert_eq!(preferred_style(&[]), nothing);
    }

    #[test]
    fn preedit_draws_replace_and_delete() {
        let mut buffer: Vec<char> = Vec::new();
        apply_draw(&mut buffer, 0, 0, Some(&['か']));
        apply_draw(&mut buffer, 1, 0, Some(&['ん']));
        assert_eq!(buffer, ['か', 'ん']);
        apply_draw(&mut buffer, 0, 2, Some(&['漢']));
        assert_eq!(buffer, ['漢']);
        apply_draw(&mut buffer, 0, 5, None);
        assert!(buffer.is_empty());
        apply_draw(&mut buffer, 9, 1, Some(&['a']));
        assert_eq!(buffer, ['a'], "a position past the end appends");
    }

    #[test]
    fn preedit_text_decodes_wide_and_multibyte() {
        let text = |wide: bool, string: ffi::XIMTextString, length| ffi::XIMText {
            length,
            feedback: ptr::null_mut(),
            encoding_is_wchar: ffi::Bool::from(wide),
            string,
        };
        let mut units = ['ğ' as i32, '日' as i32, 0];
        let wide = ffi::XIMTextString {
            wide_char: units.as_mut_ptr(),
        };
        assert_eq!(decode(&text(true, wide, 2)), Some(vec!['ğ', '日']));
        let none = ffi::XIMTextString {
            wide_char: ptr::null_mut(),
        };
        assert_eq!(decode(&text(true, none, 0)), None);
        // Multibyte text is in the locale's encoding: UTF-8 here, as the window sets it when
        // the environment names none.
        let _locale = LOCALE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: a C string that lives for the call; LC_CTYPE only.
        unsafe { ffi::setlocale(ffi::LC_CTYPE, c"C.UTF-8".as_ptr()) };
        let mut utf8 = *b"\xc4\x9f\xe6\x97\xa5x\0";
        let multi = ffi::XIMTextString {
            multi_byte: utf8.as_mut_ptr().cast(),
        };
        assert_eq!(decode(&text(false, multi, 3)), Some(vec!['ğ', '日', 'x']));
        // At most `length` characters.
        assert_eq!(decode(&text(false, multi, 2)), Some(vec!['ğ', '日']));
        let mut invalid = *b"\xff\0";
        let invalid = ffi::XIMTextString {
            multi_byte: invalid.as_mut_ptr().cast(),
        };
        assert_eq!(decode(&text(false, invalid, 1)), Some(Vec::new()));
        let none = ffi::XIMTextString {
            multi_byte: ptr::null_mut(),
        };
        assert_eq!(decode(&text(false, none, 0)), None);
    }

    #[test]
    fn servers_are_named_by_the_first_im_modifier() {
        assert!(named_server("@im=ibus"));
        assert!(named_server("@im=fcitx@foo=bar"));
        assert!(!named_server(""));
        assert!(!named_server("@im="));
        assert!(!named_server("@im=none"));
        assert!(!named_server("@im=local"));
        assert!(!named_server("@im=none@im=ibus"), "Xlib takes the first");
    }

    /// XIMCaretDirection's values in Xlib.h, counted from XIMForwardChar.
    #[test]
    fn caret_directions_match_xlib() {
        assert_eq!(
            [
                ffi::XIM_FORWARD_CHAR,
                ffi::XIM_BACKWARD_CHAR,
                ffi::XIM_LINE_START,
                ffi::XIM_LINE_END,
                ffi::XIM_ABSOLUTE_POSITION,
                ffi::XIM_DONT_CHANGE,
            ],
            [0, 1, 8, 9, 10, 11]
        );
    }

    #[test]
    fn carets_move_within_the_composition() {
        assert_eq!(move_caret(1, 3, ffi::XIM_FORWARD_CHAR, 0), 2);
        assert_eq!(move_caret(3, 3, ffi::XIM_FORWARD_CHAR, 0), 3);
        assert_eq!(move_caret(0, 3, ffi::XIM_BACKWARD_CHAR, 0), 0);
        assert_eq!(move_caret(2, 3, ffi::XIM_BACKWARD_CHAR, 0), 1);
        assert_eq!(move_caret(2, 3, ffi::XIM_LINE_START, 0), 0);
        assert_eq!(move_caret(0, 3, ffi::XIM_LINE_END, 0), 3);
        assert_eq!(move_caret(0, 3, ffi::XIM_ABSOLUTE_POSITION, 2), 2);
        assert_eq!(move_caret(0, 3, ffi::XIM_ABSOLUTE_POSITION, 9), 3);
        assert_eq!(move_caret(1, 3, ffi::XIM_DONT_CHANGE, 0), 1);
    }
}
