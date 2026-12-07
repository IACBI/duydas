//! Client-side decorations, for compositors that draw none (GNOME's Mutter, Weston): a title
//! bar above the window with minimize, maximize and close buttons, and an invisible margin
//! around both that resizes the window. Each is a subsurface of the window's surface, so the
//! app's frames stay the size of its content. The bar shows no title: the backend draws no
//! text.

use std::time::{Duration, Instant};

use super::super::{Event, Frame, Rect};
use super::present::{self, Buffers};
use super::protocol::*;
use super::wire::Arg;
use super::{Inner, to_i32};

/// The title bar's height, in logical pixels.
pub(super) const TITLE: u32 = 32;
/// The margin around the window that resizes it.
const MARGIN: u32 = 8;
/// How far along an edge from a corner the corner's resizing reaches.
const CORNER: i32 = 20;
/// A button's width.
const BUTTON: u32 = 40;
/// A glyph's size inside its button.
const GLYPH: f32 = 10.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// The bar's colors.
#[derive(Debug)]
pub(super) struct Colors {
    pub(super) active: u32,
    inactive: u32,
    active_glyph: u32,
    inactive_glyph: u32,
    hover: u32,
    pressed: u32,
}

const DARK: Colors = Colors {
    active: 0x0026_272b,
    inactive: 0x0033_3439,
    active_glyph: 0x00e6_e6e6,
    inactive_glyph: 0x008e_8e93,
    hover: 0x003d_3e44,
    pressed: 0x004a_4b52,
};

pub(super) const LIGHT: Colors = Colors {
    active: 0x00e3_e3e6,
    inactive: 0x00f0_f0f2,
    active_glyph: 0x0026_272b,
    inactive_glyph: 0x0076_767c,
    hover: 0x00d0_d0d5,
    pressed: 0x00c0_c0c6,
};

const CLOSE_HOVER: u32 = 0x00c4_2b1c;
const CLOSE_PRESSED: u32 = 0x009c_2216;
const CLOSE_GLYPH: u32 = 0x00ff_ffff;

#[cfg(test)]
thread_local! {
    /// Tests on compositors that decorate windows set this to draw their own.
    pub(super) static IGNORE_DECORATION_MANAGER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether to act as if the compositor had no decoration manager: only tests do.
pub(super) fn ignores_decoration_manager() -> bool {
    #[cfg(test)]
    return IGNORE_DECORATION_MANAGER.get();
    #[cfg(not(test))]
    false
}

/// What `xdg_toplevel.configure` says the window is.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct States {
    pub(super) maximized: bool,
    pub(super) fullscreen: bool,
    pub(super) activated: bool,
    /// Against a screen edge or another window on some side: no margin to resize from.
    pub(super) tiled: bool,
}

impl States {
    pub(super) fn parse(array: &[u8]) -> Self {
        let mut states = Self::default();
        for word in array.as_chunks::<4>().0 {
            match u32::from_ne_bytes(*word) {
                xdg_toplevel::STATE_MAXIMIZED => states.maximized = true,
                xdg_toplevel::STATE_FULLSCREEN => states.fullscreen = true,
                xdg_toplevel::STATE_ACTIVATED => states.activated = true,
                xdg_toplevel::STATE_TILED_LEFT
                | xdg_toplevel::STATE_TILED_RIGHT
                | xdg_toplevel::STATE_TILED_TOP
                | xdg_toplevel::STATE_TILED_BOTTOM => states.tiled = true,
                _ => {}
            }
        }
        states
    }

    /// Resizable from its margin.
    pub(super) fn floating(self) -> bool {
        !self.maximized && !self.fullscreen && !self.tiled
    }
}

/// What the compositor lets the window do (`xdg_toplevel` version 5): everything until it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Capabilities {
    menu: bool,
    maximize: bool,
    minimize: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            menu: true,
            maximize: true,
            minimize: true,
        }
    }
}

impl Capabilities {
    pub(super) fn parse(array: &[u8]) -> Self {
        let mut capabilities = Self {
            menu: false,
            maximize: false,
            minimize: false,
        };
        for word in array.as_chunks::<4>().0 {
            match u32::from_ne_bytes(*word) {
                xdg_toplevel::WM_CAPABILITIES_WINDOW_MENU => capabilities.menu = true,
                xdg_toplevel::WM_CAPABILITIES_MAXIMIZE => capabilities.maximize = true,
                xdg_toplevel::WM_CAPABILITIES_MINIMIZE => capabilities.minimize = true,
                _ => {}
            }
        }
        capabilities
    }

    /// The bar's buttons, from the right.
    fn buttons(self) -> impl Iterator<Item = Part> {
        [
            Some(Part::Close),
            self.maximize.then_some(Part::Maximize),
            self.minimize.then_some(Part::Minimize),
        ]
        .into_iter()
        .flatten()
    }
}

/// A part of the decorations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Title,
    Minimize,
    Maximize,
    Close,
    /// The margin, with the `xdg_toplevel` resize edges it moves.
    Edge(u32),
}

/// The part of the bar at `x`, in logical pixels from its left.
fn header_part(x: f64, width: u32, capabilities: Capabilities) -> Part {
    let from_right = f64::from(width) - x;
    if from_right <= 0.0 {
        return Part::Title;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive and small"
    )]
    let slot = (from_right / f64::from(BUTTON)).ceil() as usize - 1;
    capabilities.buttons().nth(slot).unwrap_or(Part::Title)
}

/// The edges a point of the margin resizes. Coordinates are logical, from the top left of the
/// window with its bar, which is `width` by `height`; points near a corner take both of its
/// edges.
fn edges(x: f64, y: f64, width: u32, height: u32) -> u32 {
    let (w, h, corner) = (f64::from(width), f64::from(height), f64::from(CORNER));
    let (mut top, mut bottom, mut left, mut right) = (y < 0.0, y >= h, x < 0.0, x >= w);
    // In a window smaller than two corners, the nearer one.
    if top || bottom {
        left |= x < corner && x < w / 2.0;
        right |= x >= w - corner && x >= w / 2.0;
    }
    if left || right {
        top |= y < corner && y < h / 2.0;
        bottom |= y >= h - corner && y >= h / 2.0;
    }
    let mut edges = 0;
    for (on, edge) in [
        (top, xdg_toplevel::RESIZE_EDGE_TOP),
        (bottom, xdg_toplevel::RESIZE_EDGE_BOTTOM),
        (left, xdg_toplevel::RESIZE_EDGE_LEFT),
        (right, xdg_toplevel::RESIZE_EDGE_RIGHT),
    ] {
        if on {
            edges |= edge;
        }
    }
    edges
}

fn edge_cursor(edges: u32) -> u32 {
    use wp_cursor_shape_device_v1 as shape;
    match edges {
        xdg_toplevel::RESIZE_EDGE_TOP => shape::SHAPE_N_RESIZE,
        xdg_toplevel::RESIZE_EDGE_BOTTOM => shape::SHAPE_S_RESIZE,
        xdg_toplevel::RESIZE_EDGE_LEFT => shape::SHAPE_W_RESIZE,
        xdg_toplevel::RESIZE_EDGE_RIGHT => shape::SHAPE_E_RESIZE,
        xdg_toplevel::RESIZE_EDGE_TOP_LEFT => shape::SHAPE_NW_RESIZE,
        xdg_toplevel::RESIZE_EDGE_TOP_RIGHT => shape::SHAPE_NE_RESIZE,
        xdg_toplevel::RESIZE_EDGE_BOTTOM_LEFT => shape::SHAPE_SW_RESIZE,
        xdg_toplevel::RESIZE_EDGE_BOTTOM_RIGHT => shape::SHAPE_SE_RESIZE,
        _ => shape::SHAPE_DEFAULT,
    }
}

/// Everything the bar's pixels depend on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    /// Buffer size, in physical pixels.
    size: (u32, u32),
    dark: bool,
    states: States,
    capabilities: Capabilities,
    hover: Option<Part>,
    pressed: Option<Part>,
}

/// How the bar's buffer maps to logical pixels: through a viewport, or by an integer scale.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Scaling {
    Viewport,
    Buffer(i32),
}

#[derive(Debug)]
pub(super) struct Decor {
    header: u32,
    header_sub: u32,
    header_viewport: u32,
    border: u32,
    border_sub: u32,
    /// The margin is a one-pixel transparent buffer stretched by a viewport: without a
    /// viewporter there is none.
    border_viewport: u32,
    border_buffer: u32,
    buffers: Buffers,
    drawn: Option<(Look, Scaling, u32)>,
    /// The margin's logical size while it is shown.
    border_size: Option<(u32, u32)>,
    hover: Option<Part>,
    pressed: Option<Part>,
    last_click: Option<Instant>,
    /// Every buffer was busy: drawn again once one is released.
    starved: bool,
}

impl Inner {
    /// The title bar's height while the window draws it.
    pub(super) fn title_height(&self) -> u32 {
        if self.decor.borrow().is_some() && !self.states.get().fullscreen {
            TITLE
        } else {
            0
        }
    }

    pub(super) fn decoration_event(&self, event: &super::wire::Event) {
        if self
            .role
            .get()
            .is_some_and(|role| role.decoration == event.object)
            && event.opcode == zxdg_toplevel_decoration_v1::event::CONFIGURE
        {
            self.pending_csd
                .set(event.uint(0) == zxdg_toplevel_decoration_v1::MODE_CLIENT_SIDE);
        }
    }

    /// Makes, updates or removes the decorations after a configure, a resize or a new scale.
    pub(super) fn update_decorations(&self) {
        let wanted = self.csd.get() && self.globals.get().subcompositor != 0;
        if !wanted {
            let decor = self.decor.borrow_mut().take();
            if let Some(decor) = decor {
                self.destroy_decor(decor);
                self.send_min_size(0);
            }
            if self.geometry.get().is_some() {
                // Once set, it no longer follows the surface by itself.
                let (w, h) = self.logical.get();
                self.set_geometry((0, 0, to_i32(w), to_i32(h)));
            }
            return;
        }
        if self.decor.borrow().is_none() {
            let decor = self.create_decor();
            *self.decor.borrow_mut() = Some(decor);
        }
        let (w, h) = self.logical.get();
        let title = self.title_height();
        self.set_geometry((0, -to_i32(title), to_i32(w), to_i32(h + title)));
        self.send_min_size(title);
        self.draw_header();
        self.show_border();
    }

    fn set_geometry(&self, geometry: (i32, i32, i32, i32)) {
        let Some(role) = self.role.get() else {
            return;
        };
        if self.geometry.replace(Some(geometry)) == Some(geometry) {
            return;
        }
        let (x, y, w, h) = geometry;
        self.request(
            role.xdg_surface,
            xdg_surface::SET_WINDOW_GEOMETRY,
            [
                Arg::Int(x),
                Arg::Int(y),
                Arg::Int(w.max(1)),
                Arg::Int(h.max(1)),
            ],
        );
    }

    /// The minimum size is the window's with its bar.
    fn send_min_size(&self, title: u32) {
        let (Some(role), Some((w, h))) = (self.role.get(), self.min_size) else {
            return;
        };
        let size = (to_i32(w), to_i32(h + title));
        if self.min_sent.replace(Some(size)) != Some(size) {
            self.request(
                role.toplevel,
                xdg_toplevel::SET_MIN_SIZE,
                [Arg::Int(size.0), Arg::Int(size.1)],
            );
        }
    }

    fn create_decor(&self) -> Decor {
        let globals = self.globals.get();
        let surface = |above: bool, x: i32, y: i32| {
            let child = self.request(
                globals.compositor,
                wl_compositor::CREATE_SURFACE,
                [Arg::New],
            );
            let sub = self.request(
                globals.subcompositor,
                wl_subcompositor::GET_SUBSURFACE,
                [Arg::New, Arg::Object(child), Arg::Object(self.surface)],
            );
            self.request(sub, wl_subsurface::SET_POSITION, [Arg::Int(x), Arg::Int(y)]);
            if !above {
                self.request(sub, wl_subsurface::PLACE_BELOW, [Arg::Object(self.surface)]);
            }
            // Drawn on their own: a hover need not wait for the app's next frame.
            self.request(sub, wl_subsurface::SET_DESYNC, []);
            let viewport = if globals.viewporter == 0 {
                0
            } else {
                self.request(
                    globals.viewporter,
                    wp_viewporter::GET_VIEWPORT,
                    [Arg::New, Arg::Object(child)],
                )
            };
            (child, sub, viewport)
        };
        let title = to_i32(TITLE);
        let margin = to_i32(MARGIN);
        let (header, header_sub, header_viewport) = surface(true, 0, -title);
        let (border, border_sub, border_viewport) = surface(false, -margin, -title - margin);
        let border_buffer = if border_viewport == 0 {
            0
        } else {
            present::transparent(&mut self.conn.borrow_mut(), globals.shm).unwrap_or(0)
        };
        Decor {
            header,
            header_sub,
            header_viewport,
            border,
            border_sub,
            border_viewport,
            border_buffer,
            buffers: Buffers::default(),
            drawn: None,
            border_size: None,
            hover: None,
            pressed: None,
            last_click: None,
            starved: false,
        }
    }

    fn destroy_decor(&self, mut decor: Decor) {
        decor.buffers.destroy(&mut self.conn.borrow_mut());
        if decor.border_buffer != 0 {
            self.request(decor.border_buffer, wl_buffer::DESTROY, []);
        }
        for (surface, sub, viewport) in [
            (decor.header, decor.header_sub, decor.header_viewport),
            (decor.border, decor.border_sub, decor.border_viewport),
        ] {
            if viewport != 0 {
                self.request(viewport, wp_viewport::DESTROY, []);
            }
            self.request(sub, wl_subsurface::DESTROY, []);
            self.request(surface, wl_surface::DESTROY, []);
        }
    }

    pub(super) fn decor_teardown(&self) {
        let decor = self.decor.borrow_mut().take();
        if let Some(decor) = decor {
            self.destroy_decor(decor);
        }
    }

    /// Draws the bar when what it shows changed.
    pub(super) fn draw_header(&self) {
        let states = self.states.get();
        let mut guard = self.decor.borrow_mut();
        let Some(decor) = guard.as_mut() else {
            return;
        };
        if states.fullscreen {
            if decor.drawn.take().is_some() {
                self.request(
                    decor.header,
                    wl_surface::ATTACH,
                    [Arg::Object(0), Arg::Int(0), Arg::Int(0)],
                );
                self.request(decor.header, wl_surface::COMMIT, []);
                // A bar that comes back must find a free buffer: the window's next frame is
                // measured with it.
                decor.buffers.destroy(&mut self.conn.borrow_mut());
                decor.starved = false;
            }
            return;
        }
        let width = self.logical.get().0;
        let (size, scaling) = if decor.header_viewport != 0 {
            let scale = self.scale.get();
            (super::physical((width, TITLE), scale), Scaling::Viewport)
        } else {
            let scale = self.integer_scale().max(1);
            let factor = scale.unsigned_abs();
            ((width * factor, TITLE * factor), Scaling::Buffer(scale))
        };
        let look = Look {
            size,
            dark: self.dark_title_bar.get(),
            states,
            capabilities: self.capabilities.get(),
            hover: decor.hover,
            pressed: decor.pressed,
        };
        if !decor.starved && decor.drawn == Some((look, scaling, width)) {
            return;
        }
        let pixels = render(look);
        let Some(frame) = Frame::new(&pixels, size.0, size.1) else {
            return;
        };
        let whole = Rect {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        };
        let shm = self.globals.get().shm;
        let written = decor
            .buffers
            .write(&mut self.conn.borrow_mut(), shm, frame, &[whole], size);
        let Ok(Some(written)) = written else {
            decor.starved = matches!(written, Ok(None));
            return;
        };
        decor.starved = false;
        let header = decor.header;
        self.request(
            header,
            wl_surface::ATTACH,
            [Arg::Object(written.buffer), Arg::Int(0), Arg::Int(0)],
        );
        self.request(
            header,
            wl_surface::DAMAGE_BUFFER,
            [
                Arg::Int(0),
                Arg::Int(0),
                Arg::Int(i32::MAX),
                Arg::Int(i32::MAX),
            ],
        );
        match scaling {
            Scaling::Viewport => {
                let destination = [Arg::Int(to_i32(width)), Arg::Int(to_i32(TITLE))];
                self.request(
                    decor.header_viewport,
                    wp_viewport::SET_DESTINATION,
                    destination,
                );
            }
            Scaling::Buffer(scale) => {
                self.request(header, wl_surface::SET_BUFFER_SCALE, [Arg::Int(scale)]);
            }
        }
        self.request(header, wl_surface::COMMIT, []);
        decor.drawn = Some((look, scaling, width));
    }

    /// Shows the margin around a floating window, and hides it otherwise.
    fn show_border(&self) {
        let mut guard = self.decor.borrow_mut();
        let Some(decor) = guard.as_mut() else {
            return;
        };
        let (w, h) = self.logical.get();
        let wanted = (self.states.get().floating() && decor.border_buffer != 0)
            .then_some((w + 2 * MARGIN, h + TITLE + 2 * MARGIN));
        if decor.border_size == wanted {
            return;
        }
        match wanted {
            Some((bw, bh)) => {
                if decor.border_size.is_none() {
                    self.request(
                        decor.border,
                        wl_surface::ATTACH,
                        [Arg::Object(decor.border_buffer), Arg::Int(0), Arg::Int(0)],
                    );
                    self.request(
                        decor.border,
                        wl_surface::DAMAGE_BUFFER,
                        [Arg::Int(0), Arg::Int(0), Arg::Int(1), Arg::Int(1)],
                    );
                }
                self.request(
                    decor.border_viewport,
                    wp_viewport::SET_DESTINATION,
                    [Arg::Int(to_i32(bw)), Arg::Int(to_i32(bh))],
                );
            }
            None => {
                self.request(
                    decor.border,
                    wl_surface::ATTACH,
                    [Arg::Object(0), Arg::Int(0), Arg::Int(0)],
                );
            }
        }
        self.request(decor.border, wl_surface::COMMIT, []);
        decor.border_size = wanted;
    }

    /// Whether `surface` is one of the decorations.
    pub(super) fn is_decor(&self, surface: u32) -> bool {
        self.decor
            .borrow()
            .as_ref()
            .is_some_and(|d| surface != 0 && (d.header == surface || d.border == surface))
    }

    /// Takes back a buffer of the bar; draws it again if it waited for one.
    pub(super) fn decor_buffer_released(&self, buffer: u32) -> bool {
        let starved = {
            let mut guard = self.decor.borrow_mut();
            let Some(decor) = guard.as_mut().filter(|d| d.buffers.owns(buffer)) else {
                return false;
            };
            decor.buffers.released(buffer);
            decor.starved
        };
        if starved {
            self.draw_header();
        }
        true
    }

    fn decor_part(&self, surface: u32, (x, y): (f64, f64)) -> Option<Part> {
        let decor = self.decor.borrow();
        let decor = decor.as_ref()?;
        let (w, h) = self.logical.get();
        if surface == decor.header {
            // A pressed button keeps the pointer on the bar wherever it goes.
            if !(0.0..f64::from(TITLE)).contains(&y) || !(0.0..f64::from(w)).contains(&x) {
                return None;
            }
            Some(header_part(x, w, self.capabilities.get()))
        } else if surface == decor.border {
            let margin = f64::from(MARGIN);
            let edges = edges(x - margin, y - margin, w, h + TITLE);
            (edges != 0).then_some(Part::Edge(edges))
        } else {
            None
        }
    }

    /// The pointer moved over the decorations.
    pub(super) fn decor_motion(&self, surface: u32, position: (f64, f64)) {
        let part = self.decor_part(surface, position);
        let changed = {
            let mut guard = self.decor.borrow_mut();
            let Some(decor) = guard.as_mut() else {
                return;
            };
            let hover = part.filter(|p| matches!(p, Part::Close | Part::Maximize | Part::Minimize));
            std::mem::replace(&mut decor.hover, hover) != hover
        };
        if changed {
            self.draw_header();
        }
        self.show_cursor(match part {
            Some(Part::Edge(edges)) => edge_cursor(edges),
            _ => wp_cursor_shape_device_v1::SHAPE_DEFAULT,
        });
    }

    pub(super) fn decor_leave(&self) {
        let changed = {
            let mut guard = self.decor.borrow_mut();
            let Some(decor) = guard.as_mut() else {
                return;
            };
            decor.hover.take().is_some() | decor.pressed.take().is_some()
        };
        if changed {
            self.draw_header();
        }
    }

    /// A button went down or up over the decorations.
    pub(super) fn decor_button(
        &self,
        surface: u32,
        position: (f64, f64),
        code: u32,
        pressed: bool,
        serial: u32,
    ) {
        // linux/input-event-codes.h: BTN_LEFT, BTN_RIGHT.
        const LEFT: u32 = 0x110;
        const RIGHT: u32 = 0x111;
        let part = self.decor_part(surface, position);
        let (Some(role), seat) = (self.role.get(), self.globals.get().seat) else {
            return;
        };
        if code == LEFT && !pressed {
            let released = self
                .decor
                .borrow_mut()
                .as_mut()
                .and_then(|d| d.pressed.take());
            self.draw_header();
            match released.filter(|_| released == part) {
                Some(Part::Close) => self.push(Event::CloseRequested),
                Some(Part::Maximize) => self.toggle_maximized(role.toplevel),
                Some(Part::Minimize) => {
                    self.request(role.toplevel, xdg_toplevel::SET_MINIMIZED, []);
                }
                _ => {}
            }
            return;
        }
        let Some(part) = part else {
            return;
        };
        match (code, pressed, part) {
            (LEFT, true, Part::Title) => {
                let now = Instant::now();
                let double = {
                    let mut guard = self.decor.borrow_mut();
                    let Some(decor) = guard.as_mut() else {
                        return;
                    };
                    let last = decor.last_click.replace(now);
                    last.is_some_and(|last| now.duration_since(last) < DOUBLE_CLICK)
                };
                if double {
                    if let Some(decor) = self.decor.borrow_mut().as_mut() {
                        decor.last_click = None;
                    }
                    self.toggle_maximized(role.toplevel);
                } else {
                    self.request(
                        role.toplevel,
                        xdg_toplevel::MOVE,
                        [Arg::Object(seat), Arg::Uint(serial)],
                    );
                }
            }
            (LEFT, true, Part::Edge(edges)) => {
                self.request(
                    role.toplevel,
                    xdg_toplevel::RESIZE,
                    [Arg::Object(seat), Arg::Uint(serial), Arg::Uint(edges)],
                );
            }
            (LEFT, true, button) => {
                if let Some(decor) = self.decor.borrow_mut().as_mut() {
                    decor.pressed = Some(button);
                }
                self.draw_header();
            }
            (RIGHT, true, Part::Title) if self.capabilities.get().menu => {
                // Surface-local: the bar sits above the window's surface.
                let (x, y) = position;
                #[allow(clippy::cast_possible_truncation, reason = "positions are small")]
                let (x, y) = (x as i32, y as i32 - to_i32(TITLE));
                self.request(
                    role.toplevel,
                    xdg_toplevel::SHOW_WINDOW_MENU,
                    [
                        Arg::Object(seat),
                        Arg::Uint(serial),
                        Arg::Int(x),
                        Arg::Int(y),
                    ],
                );
            }
            _ => {}
        }
    }

    fn toggle_maximized(&self, toplevel: u32) {
        if !self.capabilities.get().maximize {
            return;
        }
        let opcode = if self.states.get().maximized {
            xdg_toplevel::UNSET_MAXIMIZED
        } else {
            xdg_toplevel::SET_MAXIMIZED
        };
        self.request(toplevel, opcode, []);
    }
}

/// The bar's pixels.
fn render(look: Look) -> Vec<u32> {
    let (width, height) = look.size;
    let active = look.states.activated;
    let colors = if look.dark { DARK } else { LIGHT };
    let background = if active {
        colors.active
    } else {
        colors.inactive
    };
    let mut canvas = Canvas {
        pixels: vec![background; width as usize * height as usize],
        width,
        height,
    };
    #[allow(clippy::cast_precision_loss, reason = "sizes are small")]
    let scale = height as f32 / TITLE as f32;
    let round = |v: f32| -> i32 {
        #[allow(clippy::cast_possible_truncation, reason = "sizes are small")]
        let r = v.round() as i32;
        r
    };
    let thickness = round(scale).max(1);
    let glyph = round(GLYPH * scale).max(3);
    let right = to_i32(width);
    #[allow(clippy::cast_precision_loss, reason = "slots are few")]
    for (slot, part) in look.capabilities.buttons().enumerate() {
        let x1 = right - round(slot as f32 * BUTTON as f32 * scale);
        let x0 = (right - round((slot + 1) as f32 * BUTTON as f32 * scale)).max(0);
        if x1 <= 0 {
            break;
        }
        let close = part == Part::Close;
        let fill = match (look.pressed == Some(part), look.hover == Some(part), close) {
            (true, _, true) => Some(CLOSE_PRESSED),
            (true, _, false) => Some(colors.pressed),
            (false, true, true) => Some(CLOSE_HOVER),
            (false, true, false) => Some(colors.hover),
            _ => None,
        };
        let back = fill.unwrap_or(background);
        canvas.fill(x0, 0, x1 - x0, to_i32(height), back);
        let color = if close && fill.is_some() {
            CLOSE_GLYPH
        } else if active {
            colors.active_glyph
        } else {
            colors.inactive_glyph
        };
        let (cx, cy) = ((x0 + x1) / 2, to_i32(height) / 2);
        let (left, top) = (cx - glyph / 2, cy - glyph / 2);
        match part {
            Part::Close => {
                for i in 0..glyph - thickness + 1 {
                    canvas.fill(left + i, top + i, thickness, thickness, color);
                    canvas.fill(
                        left + glyph - thickness - i,
                        top + i,
                        thickness,
                        thickness,
                        color,
                    );
                }
            }
            Part::Maximize if look.states.maximized => {
                // Restore: a window behind another.
                let step = round(2.0 * scale).max(2);
                canvas.outline(
                    left + step,
                    top,
                    glyph - step,
                    glyph - step,
                    thickness,
                    color,
                );
                canvas.fill(left, top + step, glyph - step, glyph - step, back);
                canvas.outline(
                    left,
                    top + step,
                    glyph - step,
                    glyph - step,
                    thickness,
                    color,
                );
            }
            Part::Maximize => canvas.outline(left, top, glyph, glyph, thickness, color),
            Part::Minimize => canvas.fill(left, top + glyph - thickness, glyph, thickness, color),
            Part::Title | Part::Edge(_) => {}
        }
    }
    canvas.pixels
}

struct Canvas {
    pixels: Vec<u32>,
    width: u32,
    height: u32,
}

impl Canvas {
    /// Fills a rectangle, clipped to the canvas.
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let (cw, ch) = (to_i32(self.width), to_i32(self.height));
        let (x0, y0) = (x.clamp(0, cw), y.clamp(0, ch));
        let (x1, y1) = (
            x.saturating_add(w).clamp(0, cw),
            y.saturating_add(h).clamp(0, ch),
        );
        for row in y0..y1 {
            let start = row as usize * self.width as usize;
            self.pixels[start + x0 as usize..start + x1 as usize].fill(color);
        }
    }

    fn outline(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: u32) {
        self.fill(x, y, w, thickness, color);
        self.fill(x, y + h - thickness, w, thickness, color);
        self.fill(x, y, thickness, h, color);
        self.fill(x + w - thickness, y, thickness, h, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn states_and_capabilities_come_from_arrays() {
        let states = States::parse(&words(&[
            xdg_toplevel::STATE_ACTIVATED,
            xdg_toplevel::STATE_TILED_LEFT,
            99,
        ]));
        assert!(states.activated && states.tiled && !states.maximized);
        assert!(!states.floating());
        let capabilities = Capabilities::parse(&words(&[xdg_toplevel::WM_CAPABILITIES_MINIMIZE]));
        assert_eq!(
            capabilities.buttons().collect::<Vec<_>>(),
            [Part::Close, Part::Minimize]
        );
    }

    #[test]
    fn buttons_sit_at_the_right_of_the_bar() {
        let all = Capabilities::default();
        assert_eq!(header_part(999.0, 1000, all), Part::Close);
        assert_eq!(header_part(960.0, 1000, all), Part::Close);
        assert_eq!(header_part(959.0, 1000, all), Part::Maximize);
        assert_eq!(header_part(900.0, 1000, all), Part::Minimize);
        assert_eq!(header_part(879.0, 1000, all), Part::Title);
        assert_eq!(header_part(10.0, 1000, all), Part::Title);
        let none = Capabilities::parse(&[]);
        assert_eq!(header_part(959.0, 1000, none), Part::Title);
    }

    #[test]
    fn the_margin_resizes_from_its_edges_and_corners() {
        use xdg_toplevel as t;
        assert_eq!(edges(-3.0, 300.0, 800, 600), t::RESIZE_EDGE_LEFT);
        assert_eq!(edges(400.0, 603.0, 800, 600), t::RESIZE_EDGE_BOTTOM);
        assert_eq!(edges(-3.0, -3.0, 800, 600), t::RESIZE_EDGE_TOP_LEFT);
        assert_eq!(
            edges(10.0, -3.0, 800, 600),
            t::RESIZE_EDGE_TOP_LEFT,
            "near the corner"
        );
        assert_eq!(edges(805.0, 590.0, 800, 600), t::RESIZE_EDGE_BOTTOM_RIGHT);
        assert_eq!(edges(400.0, 300.0, 800, 600), 0, "inside the window");
        // Never both sides: the compositor would end the connection.
        assert_eq!(edges(14.0, -3.0, 30, 30), t::RESIZE_EDGE_TOP_LEFT);
        assert_eq!(edges(15.0, -3.0, 30, 30), t::RESIZE_EDGE_TOP_RIGHT);
    }

    #[test]
    fn the_bar_draws_its_buttons_and_hover() {
        let look = Look {
            size: (400, 32),
            dark: true,
            states: States {
                activated: true,
                ..States::default()
            },
            capabilities: Capabilities::default(),
            hover: Some(Part::Close),
            pressed: None,
        };
        let pixels = render(look);
        let at = |x: usize, y: usize| pixels[y * 400 + x];
        assert_eq!(at(10, 10), DARK.active, "the title area");
        assert_eq!(at(362, 2), CLOSE_HOVER, "the hovered close button");
        assert_eq!(at(380, 16), CLOSE_GLYPH, "the cross's middle");
        assert_eq!(at(322, 2), DARK.active, "maximize, not hovered");
        let light = render(Look {
            dark: false,
            ..look
        });
        assert_eq!(light[10 * 400 + 10], LIGHT.active);
        let hidpi = render(Look {
            size: (800, 64),
            ..look
        });
        assert_eq!(hidpi[2 * 800 + 724], CLOSE_HOVER);
    }
}
