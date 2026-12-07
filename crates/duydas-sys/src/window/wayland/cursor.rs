//! The pointer's cursor. Compositors with `wp_cursor_shape_v1` draw it by name; for the others the
//! window attaches an image from the user's Xcursor theme, found as libXcursor finds it, or a
//! built-in arrow when the theme has none.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::protocol::*;
use super::wire::Arg;
use super::{Inner, present};

/// The most of a cursor file read.
const FILE_LIMIT: u64 = 4 << 20;
/// Larger images are not cursors.
const IMAGE_LIMIT: u32 = 512;
const IMAGE_TYPE: u32 = 0xfffd_0002;
const DEFAULT_SIZE: u32 = 24;

/// A cursor image in a buffer.
#[derive(Debug, Clone, Copy)]
struct Image {
    buffer: u32,
    /// The hotspot, in logical pixels.
    hotspot: (i32, i32),
    scale: i32,
}

#[derive(Debug, Default)]
pub(super) struct Cursors {
    surface: u32,
    /// Images by shape and scale: theme images, or the arrow where the theme has none.
    images: HashMap<(u32, i32), Image>,
}

/// Theme names for a `wp_cursor_shape_device_v1` shape: the CSS name, then older X11 ones.
fn names(shape: u32) -> &'static [&'static str] {
    use wp_cursor_shape_device_v1 as s;
    match shape {
        s::SHAPE_TEXT => &["text", "xterm"],
        s::SHAPE_POINTER => &["pointer", "hand2", "hand1"],
        s::SHAPE_NOT_ALLOWED => &["not-allowed", "crossed_circle"],
        s::SHAPE_WAIT => &["wait", "watch"],
        s::SHAPE_EW_RESIZE => &["ew-resize", "sb_h_double_arrow"],
        s::SHAPE_NS_RESIZE => &["ns-resize", "sb_v_double_arrow"],
        s::SHAPE_N_RESIZE => &["n-resize", "top_side"],
        s::SHAPE_S_RESIZE => &["s-resize", "bottom_side"],
        s::SHAPE_E_RESIZE => &["e-resize", "right_side"],
        s::SHAPE_W_RESIZE => &["w-resize", "left_side"],
        s::SHAPE_NE_RESIZE => &["ne-resize", "top_right_corner"],
        s::SHAPE_NW_RESIZE => &["nw-resize", "top_left_corner"],
        s::SHAPE_SE_RESIZE => &["se-resize", "bottom_right_corner"],
        s::SHAPE_SW_RESIZE => &["sw-resize", "bottom_left_corner"],
        _ => &["default", "left_ptr"],
    }
}

/// Where themes are: `XCURSOR_PATH`, else libXcursor's default path.
fn theme_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let expand = |dir: &str| match (dir.strip_prefix("~/"), &home) {
        (Some(rest), Some(home)) => Some(home.join(rest)),
        (Some(_), None) => None,
        (None, _) => Some(PathBuf::from(dir)),
    };
    let path = std::env::var("XCURSOR_PATH").ok().filter(|p| !p.is_empty());
    let path = path
        .as_deref()
        .unwrap_or("~/.local/share/icons:~/.icons:/usr/share/icons:/usr/share/pixmaps");
    path.split(':')
        .filter(|d| !d.is_empty())
        .filter_map(expand)
        .collect()
}

/// The file of a cursor in a theme or the themes it inherits.
fn find(theme: &str, name: &str, dirs: &[PathBuf], seen: &mut HashSet<String>) -> Option<PathBuf> {
    if theme.is_empty() || theme.contains('/') || !seen.insert(theme.to_owned()) || seen.len() > 16
    {
        return None;
    }
    for dir in dirs {
        let file = dir.join(theme).join("cursors").join(name);
        if file.is_file() {
            return Some(file);
        }
    }
    for dir in dirs {
        let Ok(index) = std::fs::read_to_string(dir.join(theme).join("index.theme")) else {
            continue;
        };
        for parent in inherits(&index) {
            if let Some(file) = find(parent, name, dirs, seen) {
                return Some(file);
            }
        }
    }
    None
}

/// The themes an `index.theme` inherits.
fn inherits(index: &str) -> Vec<&str> {
    index
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Inherits"))
        .filter_map(|rest| rest.trim_start().strip_prefix('='))
        .flat_map(|list| list.split([',', ';', ' ']))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect()
}

/// One image of an Xcursor file: premultiplied ARGB, top row first.
#[derive(Debug, PartialEq, Eq)]
struct Xcursor {
    width: u32,
    height: u32,
    hotspot: (u32, u32),
    pixels: Vec<u32>,
}

/// The first image of an Xcursor file whose nominal size is nearest `size`. Xcursor files are
/// little-endian.
fn parse(bytes: &[u8], size: u32) -> Option<Xcursor> {
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    if bytes.get(..4)? != b"Xcur" {
        return None;
    }
    let header = usize::try_from(word(4)?).ok()?;
    let count = word(12)?;
    let mut best: Option<(u32, usize)> = None;
    for index in 0..count.min(1024) {
        let entry = header.checked_add(usize::try_from(index).ok()?.checked_mul(12)?)?;
        let (kind, nominal, position) = (word(entry)?, word(entry + 4)?, word(entry + 8)?);
        if kind != IMAGE_TYPE {
            continue;
        }
        let distance = nominal.abs_diff(size);
        if best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, usize::try_from(position).ok()?));
        }
    }
    let (_, at) = best?;
    if word(at + 4)? != IMAGE_TYPE {
        return None;
    }
    let (width, height) = (word(at + 16)?, word(at + 20)?);
    if width == 0 || height == 0 || width > IMAGE_LIMIT || height > IMAGE_LIMIT {
        return None;
    }
    let hotspot = (
        word(at + 24)?.min(width - 1),
        word(at + 28)?.min(height - 1),
    );
    let start = at.checked_add(usize::try_from(word(at)?).ok()?)?;
    let count = usize::try_from(width * height).ok()?;
    let raw = bytes.get(start..start.checked_add(count * 4)?)?;
    let pixels = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u32::from_le_bytes(*p))
        .collect();
    Some(Xcursor {
        width,
        height,
        hotspot,
        pixels,
    })
}

/// The built-in arrow, drawn `scale` times: black outline, white fill.
fn arrow(scale: u32) -> Xcursor {
    const ROWS: [&str; 19] = [
        "B...........",
        "BB..........",
        "BWB.........",
        "BWWB........",
        "BWWWB.......",
        "BWWWWB......",
        "BWWWWWB.....",
        "BWWWWWWB....",
        "BWWWWWWWB...",
        "BWWWWWWWWB..",
        "BWWWWWWWWWB.",
        "BWWWWWWBBBBB",
        "BWWWBWWB....",
        "BWWBBWWB....",
        "BWB..BWWB...",
        "BB...BWWB...",
        "B.....BWWB..",
        "......BWWB..",
        ".......BB...",
    ];
    let scale = scale.max(1);
    let (width, height) = (12 * scale, 19 * scale);
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let row = ROWS[(y / scale) as usize].as_bytes();
        for x in 0..width {
            pixels.push(match row[(x / scale) as usize] {
                b'B' => 0xff00_0000,
                b'W' => 0xffff_ffff,
                _ => 0,
            });
        }
    }
    Xcursor {
        width,
        height,
        hotspot: (0, 0),
        pixels,
    }
}

/// The theme's image for a shape at a scale, else the arrow; the scale the image is for.
fn load(shape: u32, scale: i32) -> (Xcursor, i32) {
    let size = std::env::var("XCURSOR_SIZE")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&s| (1..=256).contains(&s))
        .unwrap_or(DEFAULT_SIZE);
    let factor = scale.unsigned_abs().max(1);
    let theme = std::env::var("XCURSOR_THEME")
        .ok()
        .filter(|t| !t.is_empty());
    let dirs = theme_dirs();
    for theme in theme.as_deref().into_iter().chain(["default", "Adwaita"]) {
        for name in names(shape) {
            let Some(file) = find(theme, name, &dirs, &mut HashSet::new()) else {
                continue;
            };
            if let Some(image) = read(&file).and_then(|bytes| parse(&bytes, size * factor)) {
                // A buffer scale must divide the image.
                let scale = if image.width % factor == 0 && image.height % factor == 0 {
                    scale
                } else {
                    1
                };
                return (image, scale);
            }
        }
    }
    (arrow(factor), scale)
}

fn read(file: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(FILE_LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

impl Inner {
    /// Shows a cursor while the pointer is over the window or its decorations.
    pub(super) fn show_cursor(&self, shape: u32) {
        let mut pointer = self.pointer.borrow_mut();
        let (id, serial) = (pointer.id, pointer.enter_serial);
        // The compositor scales the cursors it draws itself.
        let device = pointer.shape_device;
        let scale = if device == 0 {
            self.integer_scale().max(1)
        } else {
            1
        };
        if id == 0 || pointer.shown_cursor == Some((serial, shape, scale)) {
            return;
        }
        pointer.shown_cursor = Some((serial, shape, scale));
        drop(pointer);
        if device != 0 {
            self.request(
                device,
                wp_cursor_shape_device_v1::SET_SHAPE,
                [Arg::Uint(serial), Arg::Uint(shape)],
            );
            return;
        }
        let Some(image) = self.cursor_image(shape, scale) else {
            return;
        };
        let mut cursors = self.cursors.borrow_mut();
        if cursors.surface == 0 {
            cursors.surface = self.request(
                self.globals.get().compositor,
                wl_compositor::CREATE_SURFACE,
                [Arg::New],
            );
        }
        let surface = cursors.surface;
        drop(cursors);
        let hotspot = [Arg::Int(image.hotspot.0), Arg::Int(image.hotspot.1)];
        let [hx, hy] = hotspot;
        self.request(
            id,
            wl_pointer::SET_CURSOR,
            [Arg::Uint(serial), Arg::Object(surface), hx, hy],
        );
        self.request(
            surface,
            wl_surface::ATTACH,
            [Arg::Object(image.buffer), Arg::Int(0), Arg::Int(0)],
        );
        self.request(
            surface,
            wl_surface::SET_BUFFER_SCALE,
            [Arg::Int(image.scale)],
        );
        self.request(
            surface,
            wl_surface::DAMAGE_BUFFER,
            [
                Arg::Int(0),
                Arg::Int(0),
                Arg::Int(i32::MAX),
                Arg::Int(i32::MAX),
            ],
        );
        self.request(surface, wl_surface::COMMIT, []);
    }

    /// Shows the cursor again at a new scale.
    pub(super) fn rescale_cursor(&self) {
        let pointer = self.pointer.borrow();
        let shown = pointer.shown_cursor;
        let current = shown.filter(|&(serial, ..)| serial == pointer.enter_serial);
        drop(pointer);
        if let Some((_, shape, _)) = current {
            self.show_cursor(shape);
        }
    }

    fn cursor_image(&self, shape: u32, scale: i32) -> Option<Image> {
        if let Some(&image) = self.cursors.borrow().images.get(&(shape, scale)) {
            return Some(image);
        }
        let (xcursor, image_scale) = load(shape, scale);
        let shm = self.globals.get().shm;
        let buffer = present::argb(
            &mut self.conn.borrow_mut(),
            shm,
            (xcursor.width, xcursor.height),
            &xcursor.pixels,
        )
        .ok()?;
        let divide = |v: u32| i32::try_from(v).unwrap_or(0) / image_scale.max(1);
        let image = Image {
            buffer,
            hotspot: (divide(xcursor.hotspot.0), divide(xcursor.hotspot.1)),
            scale: image_scale,
        };
        self.cursors
            .borrow_mut()
            .images
            .insert((shape, scale), image);
        Some(image)
    }

    pub(super) fn cursor_teardown(&self) {
        let cursors = std::mem::take(&mut *self.cursors.borrow_mut());
        for image in cursors.images.into_values() {
            self.request(image.buffer, wl_buffer::DESTROY, []);
        }
        if cursors.surface != 0 {
            self.request(cursors.surface, wl_surface::DESTROY, []);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An Xcursor file with images of these nominal sizes, each 2x2 with its size as pixels.
    fn file(sizes: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let header = 16_u32;
        let count = u32::try_from(sizes.len()).expect("few sizes");
        for word in [u32::from_le_bytes(*b"Xcur"), header, 0x1_0000, count] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let first = header + 12 * count;
        let chunk = 36 + 2 * 2 * 4;
        for (index, size) in sizes.iter().enumerate() {
            let at = first + chunk * u32::try_from(index).expect("few sizes");
            for word in [IMAGE_TYPE, *size, at] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
        }
        for size in sizes {
            for word in [36, IMAGE_TYPE, *size, 1, 2, 2, 1, 9, 0] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            for _ in 0..4 {
                bytes.extend_from_slice(&size.to_le_bytes());
            }
        }
        bytes
    }

    #[test]
    fn the_nearest_size_is_chosen() {
        let bytes = file(&[24, 48, 32]);
        let image = parse(&bytes, 30).expect("an image");
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(image.hotspot, (1, 1), "clamped into the image");
        assert_eq!(image.pixels, [32; 4]);
        assert_eq!(parse(&bytes, 100).expect("an image").pixels, [48; 4]);
    }

    #[test]
    fn broken_files_are_not_cursors() {
        let bytes = file(&[24]);
        assert!(parse(&bytes[..bytes.len() - 1], 24).is_none(), "cut short");
        assert!(parse(b"Xcux", 24).is_none());
        let mut huge = bytes.clone();
        huge[16 + 12 + 16..16 + 12 + 20].copy_from_slice(&100_000_u32.to_le_bytes());
        assert!(parse(&huge, 24).is_none());
    }

    #[test]
    fn themes_inherit() {
        assert_eq!(
            inherits("[Icon Theme]\nName=X\nInherits = Adwaita, hicolor;core\n"),
            ["Adwaita", "hicolor", "core"]
        );
        assert!(inherits("[Icon Theme]\nName=X\n").is_empty());
    }

    #[test]
    fn the_arrow_scales() {
        let arrow = arrow(2);
        assert_eq!((arrow.width, arrow.height), (24, 38));
        assert_eq!(arrow.pixels[0], 0xff00_0000);
        assert_eq!(arrow.pixels[4 * 24 + 2], 0xffff_ffff, "inside");
        assert_eq!(arrow.pixels[23], 0, "outside");
    }
}
