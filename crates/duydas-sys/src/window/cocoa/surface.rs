//! Frames into `IOSurface`s: memory the window server shows without copying it.
//!
//! Surfaces alternate: while one is on screen, the next frame goes into another. Each remembers
//! the damage it missed meanwhile, and copies it from the surface written last.

use std::ffi::c_void;
use std::marker::PhantomData;

use super::super::damage;
use super::super::{Frame, Rect};
use super::appkit::{NSMutableDictionary, NSNumber, NSString};
use super::objc::*;

/// The most surfaces one window keeps: one on screen, one on its way there, one to write.
const MAX_SURFACES: usize = 3;
/// `BGRA`, as `kCVPixelFormatType_32BGRA`.
const PIXEL_FORMAT: usize = u32::from_be_bytes(*b"BGRA") as usize;
const BYTES_PER_PIXEL: usize = 4;
/// `kIOSurfaceLockReadOnly`.
const READ_ONLY: u32 = 1;
const READ_WRITE: u32 = 0;
/// The system may blend what the window says is opaque.
const OPAQUE: u32 = 0xFF00_0000;

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    static kIOSurfaceWidth: RawId;
    static kIOSurfaceHeight: RawId;
    static kIOSurfaceBytesPerElement: RawId;
    static kIOSurfacePixelFormat: RawId;
    static kIOSurfaceColorSpace: RawId;
    fn IOSurfaceCreate(properties: RawId) -> RawId;
    fn IOSurfaceLock(surface: RawId, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(surface: RawId, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceGetBaseAddress(surface: RawId) -> *mut c_void;
    fn IOSurfaceGetBytesPerRow(surface: RawId) -> usize;
    fn IOSurfaceGetAllocSize(surface: RawId) -> usize;
    fn IOSurfaceIsInUse(surface: RawId) -> u8;
    fn IOSurfaceSetValue(surface: RawId, key: RawId, value: RawId);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: RawId;
}

classes! {
    Surface = c"IOSurface";
}

impl Surface {
    /// A surface of `size` pixels, not 0 on either side.
    fn new(size: (u32, u32)) -> Option<Self> {
        let properties = NSMutableDictionary::new();
        // SAFETY: the framework sets its constants before any code of ours runs.
        let width = unsafe { kIOSurfaceWidth };
        // SAFETY: as above.
        let height = unsafe { kIOSurfaceHeight };
        // SAFETY: as above.
        let bytes = unsafe { kIOSurfaceBytesPerElement };
        // SAFETY: as above.
        let format = unsafe { kIOSurfacePixelFormat };
        for (key, value) in [
            (width, size.0 as usize),
            (height, size.1 as usize),
            (bytes, BYTES_PER_PIXEL),
            (format, PIXEL_FORMAT),
        ] {
            // SAFETY: the constants are strings that live as long as the process.
            let key: NSString = unsafe { FromObjc::from_raw(key) };
            properties.set(&NSNumber::from_usize(value), &key);
        }
        // SAFETY: a live dictionary, which Core Foundation takes as one of its own.
        let raw = unsafe { IOSurfaceCreate(properties.id().as_ptr()) };
        // SAFETY: IOSurfaceCreate returns a reference for the caller, or null.
        let surface = Self::from_id(unsafe { Id::owned(raw) }?);
        // SAFETY: as the constants above.
        let key = unsafe { kIOSurfaceColorSpace };
        // SAFETY: as the constants above.
        let srgb = unsafe { kCGColorSpaceSRGB };
        // SAFETY: a live surface and two live strings.
        unsafe { IOSurfaceSetValue(surface.id().as_ptr(), key, srgb) };
        Some(surface)
    }

    /// Whether the window server may be showing it.
    fn in_use(&self) -> bool {
        // SAFETY: a live surface.
        unsafe { IOSurfaceIsInUse(self.id().as_ptr()) != 0 }
    }

    /// Opens the pixels of a surface of `size` to the CPU.
    fn lock(&self, size: (u32, u32), options: u32) -> Result<Pixels<'_>, (&'static str, u32)> {
        let surface = self.id().as_ptr();
        // SAFETY: a live surface; the seed is optional.
        let code = unsafe { IOSurfaceLock(surface, options, std::ptr::null_mut()) };
        if code != 0 {
            return Err(("IOSurfaceLock", code.cast_unsigned()));
        }
        // SAFETY: a live surface.
        let stride = unsafe { IOSurfaceGetBytesPerRow(surface) };
        // SAFETY: a live surface.
        let bytes = unsafe { IOSurfaceGetAllocSize(surface) };
        // SAFETY: a live, locked surface.
        let base = unsafe { IOSurfaceGetBaseAddress(surface) };
        let pixels = Pixels {
            surface: self,
            base: base.cast(),
            stride,
            size,
            options,
            _borrow: PhantomData,
        };
        let row = size.0 as usize * BYTES_PER_PIXEL;
        let fits = stride >= row
            && stride.is_multiple_of(BYTES_PER_PIXEL)
            && bytes >= stride * size.1 as usize
            && base.cast::<u32>().is_aligned();
        if base.is_null() || !fits {
            return Err(("IOSurfaceGetBaseAddress", 0));
        }
        Ok(pixels)
    }
}

/// A locked surface's pixels.
struct Pixels<'a> {
    surface: &'a Surface,
    base: *mut u8,
    stride: usize,
    size: (u32, u32),
    options: u32,
    _borrow: PhantomData<&'a mut [u32]>,
}

impl Pixels<'_> {
    /// Where `count` pixels from (x, y) start.
    fn start(&self, x: usize, y: usize, count: usize) -> *mut u32 {
        assert!(x + count <= self.size.0 as usize && y < self.size.1 as usize);
        // SAFETY: `lock` checked that the allocation holds every row of the surface.
        unsafe { self.base.add(y * self.stride + x * BYTES_PER_PIXEL) }.cast()
    }

    fn row(&self, x: usize, y: usize, count: usize) -> &[u32] {
        // SAFETY: the pixels lie in the surface, aligned, and this process writes none of them
        // while `self` is borrowed.
        unsafe { std::slice::from_raw_parts(self.start(x, y, count), count) }
    }

    fn row_mut(&mut self, x: usize, y: usize, count: usize) -> &mut [u32] {
        assert_eq!(self.options, READ_WRITE);
        // SAFETY: as `row`; the surface is locked for writing, and `self` is borrowed mutably.
        unsafe { std::slice::from_raw_parts_mut(self.start(x, y, count), count) }
    }
}

impl Drop for Pixels<'_> {
    fn drop(&mut self) {
        let surface = self.surface.id().as_ptr();
        // SAFETY: a live surface, locked with the same options; the seed is optional.
        unsafe { IOSurfaceUnlock(surface, self.options, std::ptr::null_mut()) };
    }
}

#[derive(Debug)]
struct Buffer {
    surface: Surface,
    /// Areas changed since its contents were written, or `None` for all of it.
    missed: Option<Vec<Rect>>,
}

/// The window's surfaces.
#[derive(Debug, Default)]
pub(super) struct Surfaces {
    size: (u32, u32),
    list: Vec<Buffer>,
    /// The surface written last, which holds what the window shows.
    last: Option<usize>,
}

impl Surfaces {
    /// Writes a frame's damage, and what the chosen surface missed, into a surface of `size`
    /// that is not on screen. Errors name the call that failed.
    pub(super) fn write(
        &mut self,
        frame: Frame<'_>,
        damage: &[Rect],
        size: (u32, u32),
    ) -> Result<Surface, (&'static str, u32)> {
        if self.size != size {
            *self = Self {
                size,
                ..Self::default()
            };
        }
        let reach = (size.0.min(frame.width()), size.1.min(frame.height()));
        let mut damage: Vec<Rect> = damage
            .iter()
            .filter_map(|rect| rect.clip(reach.0, reach.1))
            .collect();
        if self.last.is_none() {
            // A first write that failed left a surface that was never shown.
            self.list.clear();
        }
        let index = self.pick()?;
        let mut to = self.list[index].surface.lock(size, READ_WRITE)?;
        match self.last {
            Some(last) if last != index => {
                let from = self.list[last].surface.lock(size, READ_ONLY)?;
                let whole = [whole(size)];
                let missed = self.list[index].missed.as_deref().unwrap_or(&whole);
                for (x, y, count) in missed.iter().flat_map(|rect| rows(*rect)) {
                    to.row_mut(x, y, count)
                        .copy_from_slice(from.row(x, y, count));
                }
            }
            Some(_) => {}
            None => {
                // Nothing on screen yet: the whole frame, and black past its edges.
                for (x, y, count) in rows(whole(size)) {
                    to.row_mut(x, y, count).fill(OPAQUE);
                }
                damage = Vec::from_iter(whole(size).clip(reach.0, reach.1));
            }
        }
        let width = frame.width() as usize;
        for (x, y, count) in damage.iter().flat_map(|rect| rows(*rect)) {
            let pixels = &frame.pixels()[y * width + x..][..count];
            for (to, from) in to.row_mut(x, y, count).iter_mut().zip(pixels) {
                *to = from | OPAQUE;
            }
        }
        drop(to);
        for (other, buffer) in self.list.iter_mut().enumerate() {
            if other == index {
                buffer.missed = Some(Vec::new());
            } else {
                damage::note(&mut buffer.missed, &damage);
            }
        }
        self.last = Some(index);
        Ok(self.list[index].surface.clone())
    }

    /// A surface to write: one the window server is done with, a new one, or the one shown
    /// longest ago. Never the last one: the window server may be about to show it.
    fn pick(&mut self) -> Result<usize, (&'static str, u32)> {
        let count = self.list.len();
        let mut others = (1..count).filter_map(|step| Some((self.last? + step) % count));
        let oldest = others.clone().next();
        if let Some(free) = others.find(|&i| !self.list[i].surface.in_use()) {
            return Ok(free);
        }
        if count >= MAX_SURFACES
            && let Some(oldest) = oldest
        {
            return Ok(oldest);
        }
        let surface = Surface::new(self.size).ok_or(("IOSurfaceCreate", 0))?;
        self.list.push(Buffer {
            surface,
            missed: None,
        });
        Ok(count)
    }
}

fn whole(size: (u32, u32)) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: size.0,
        height: size.1,
    }
}

/// The rows of a rectangle inside a surface: where each starts, and its length.
fn rows(rect: Rect) -> impl Iterator<Item = (usize, usize, usize)> {
    let (x, y) = (
        rect.x.unsigned_abs() as usize,
        rect.y.unsigned_abs() as usize,
    );
    (y..y + rect.height as usize).map(move |y| (x, y, rect.width as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (u32, u32) = (64, 32);

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Every pixel of a surface, without its alpha.
    fn read(surface: &Surface) -> Vec<u32> {
        let pixels = surface.lock(SIZE, READ_ONLY).expect("lock");
        let mut all = Vec::new();
        for (x, y, count) in rows(whole(SIZE)) {
            all.extend_from_slice(pixels.row(x, y, count));
        }
        assert!(all.iter().all(|p| p & OPAQUE == OPAQUE));
        all.iter().map(|p| p & !OPAQUE).collect()
    }

    #[test]
    fn surfaces_alternate_and_catch_up() {
        let _pool = Pool::new();
        let mut surfaces = Surfaces::default();
        let mut pixels = vec![0x11_u32; (SIZE.0 * SIZE.1) as usize];
        let mut shown = Vec::new();
        for step in 0..8_u32 {
            let damage = rect(step as i32 * 4, step as i32, 8, 8);
            for (x, y, count) in rows(damage) {
                pixels[y * SIZE.0 as usize + x..][..count].fill(0x100 + step);
            }
            let frame = Frame::new(&pixels, SIZE.0, SIZE.1).expect("frame");
            let surface = surfaces.write(frame, &[damage], SIZE).expect("write");
            assert_eq!(read(&surface), pixels, "step {step}");
            assert_ne!(shown.last(), Some(&surface), "step {step}");
            shown.push(surface);
        }
    }

    #[test]
    fn past_a_small_frame_the_window_keeps_its_pixels() {
        let _pool = Pool::new();
        let mut surfaces = Surfaces::default();
        let small = vec![0x22_u32; 16 * 16];
        let frame = Frame::new(&small, 16, 16).expect("frame");
        let surface = surfaces.write(frame, &[rect(0, 0, 4, 4)], SIZE);
        let pixels = read(&surface.expect("write"));
        assert_eq!(pixels.iter().filter(|&&p| p == 0x22).count(), 16 * 16);
        assert_eq!(pixels[16], 0);

        let full = vec![0x33_u32; (SIZE.0 * SIZE.1) as usize];
        let frame = Frame::new(&full, SIZE.0, SIZE.1).expect("frame");
        surfaces.write(frame, &[whole(SIZE)], SIZE).expect("write");
        let frame = Frame::new(&small, 16, 16).expect("frame");
        let surface = surfaces.write(frame, &[rect(0, 0, 100, 100)], SIZE);
        let pixels = read(&surface.expect("write"));
        assert_eq!(pixels.iter().filter(|&&p| p == 0x22).count(), 16 * 16);
        assert_eq!(pixels[16], 0x33);
    }

    #[test]
    fn a_new_size_starts_over() {
        let _pool = Pool::new();
        let mut surfaces = Surfaces::default();
        let pixels = vec![0x44_u32; (SIZE.0 * SIZE.1) as usize];
        let frame = Frame::new(&pixels, SIZE.0, SIZE.1).expect("frame");
        surfaces
            .write(frame, &[whole((8, 8))], (8, 8))
            .expect("write");
        let surface = surfaces.write(frame, &[rect(0, 0, 1, 1)], SIZE);
        assert_eq!(read(&surface.expect("write")), pixels);
    }
}
