//! Copying frames to the window with `XPutImage`.
//!
//! The frame's own pixels are described to Xlib as a 32-bit ZPixmap in the machine's byte
//! order, so nothing is copied before the request. A visual whose channels are not at
//! 0x00RRGGBB gets the damaged rectangles converted first.

use std::ffi::{c_int, c_uint, c_ulong};
use std::ptr;

use super::super::{Frame, Rect};
use super::conn::Conn;
use super::ffi::{self, Drawable};

/// Where the visual keeps red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Masks {
    pub(super) red: c_ulong,
    pub(super) green: c_ulong,
    pub(super) blue: c_ulong,
}

impl Masks {
    /// The frames' own layout.
    pub(super) const FRAME: Self = Self {
        red: 0x00ff_0000,
        green: 0x0000_ff00,
        blue: 0x0000_00ff,
    };

    /// A frame pixel in this layout: each 8-bit channel moved to its mask.
    pub(super) fn convert(self, pixel: u32) -> u32 {
        let place = |value: u32, mask: c_ulong| -> u32 {
            let mask = u32::try_from(mask).unwrap_or(0);
            if mask == 0 {
                return 0;
            }
            let shift = mask.trailing_zeros();
            let bits = (mask >> shift).count_ones().min(8);
            ((value >> (8 - bits)) << shift) & mask
        };
        place((pixel >> 16) & 0xff, self.red)
            | place((pixel >> 8) & 0xff, self.green)
            | place(pixel & 0xff, self.blue)
    }
}

/// Copies the damaged rectangles of `frame` to `drawable`.
pub(super) fn put(
    conn: &Conn,
    drawable: Drawable,
    gc: ffi::GC,
    depth: c_int,
    masks: Masks,
    frame: Frame<'_>,
    damage: &[Rect],
) -> bool {
    // X coordinates are 16-bit: what lies past them would wrap around to the left.
    let rects = damage
        .iter()
        .filter_map(|r| r.clip(frame.width().min(0x7fff), frame.height().min(0x7fff)));
    if masks == Masks::FRAME {
        for rect in rects {
            let put = put_rect(
                conn,
                drawable,
                gc,
                depth,
                masks,
                frame.pixels(),
                frame.width(),
                frame.height(),
                rect,
                (rect.x, rect.y),
            );
            if !put {
                return false;
            }
        }
        return true;
    }
    for rect in rects {
        let pixels = converted(frame.pixels(), frame.width(), rect, masks);
        let local = Rect { x: 0, y: 0, ..rect };
        let put = put_rect(
            conn,
            drawable,
            gc,
            depth,
            masks,
            &pixels,
            rect.width,
            rect.height,
            local,
            (rect.x, rect.y),
        );
        if !put {
            return false;
        }
    }
    true
}

/// The pixels of `rect`, within a buffer `width` pixels wide, in the visual's layout.
fn converted(pixels: &[u32], width: u32, rect: Rect, masks: Masks) -> Vec<u32> {
    let mut out = Vec::with_capacity(rect.width as usize * rect.height as usize);
    for row in 0..rect.height {
        let start = (rect.y as usize + row as usize) * width as usize + rect.x as usize;
        out.extend(
            pixels[start..start + rect.width as usize]
                .iter()
                .map(|&p| masks.convert(p)),
        );
    }
    out
}

/// Copies `rect` of a `width` × `height` buffer to `at` in the drawable; false if Xlib
/// cannot describe the buffer.
#[allow(
    clippy::too_many_arguments,
    reason = "the parts of one XPutImage request"
)]
fn put_rect(
    conn: &Conn,
    drawable: Drawable,
    gc: ffi::GC,
    depth: c_int,
    masks: Masks,
    pixels: &[u32],
    width: u32,
    height: u32,
    rect: Rect,
    at: (i32, i32),
) -> bool {
    let (Ok(w), Ok(h), Ok(stride)) = (
        c_int::try_from(width),
        c_int::try_from(height),
        c_int::try_from(u64::from(width) * 4),
    ) else {
        return false;
    };
    let mut image = ffi::XImage {
        width: w,
        height: h,
        xoffset: 0,
        format: ffi::Z_PIXMAP,
        // Xlib only reads the pixels for XPutImage.
        data: pixels.as_ptr().cast_mut().cast(),
        byte_order: if cfg!(target_endian = "little") {
            ffi::LSB_FIRST
        } else {
            ffi::MSB_FIRST
        },
        bitmap_unit: 32,
        bitmap_bit_order: ffi::LSB_FIRST,
        bitmap_pad: 32,
        depth,
        bytes_per_line: stride,
        bits_per_pixel: 32,
        red_mask: masks.red,
        green_mask: masks.green,
        blue_mask: masks.blue,
        obdata: ptr::null_mut(),
        f: ffi::XImageFuncs::default(),
    };
    // SAFETY: the image describes a caller-owned buffer of width * height pixels; XInitImage
    // only fills in the function table.
    if unsafe { (conn.x.XInitImage)(&raw mut image) } == 0 {
        return false;
    }
    let (rw, rh): (c_uint, c_uint) = (rect.width, rect.height);
    // SAFETY: dpy, drawable and gc are live; the source rectangle lies inside the image, which
    // points at `pixels` for the duration of the call. The image is never destroyed through
    // Xlib, which would free memory it does not own.
    unsafe {
        (conn.x.XPutImage)(
            conn.dpy,
            drawable,
            gc,
            &raw mut image,
            rect.x,
            rect.y,
            at.0,
            at.1,
            rw,
            rh,
        )
    };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_move_to_the_visuals_masks() {
        assert_eq!(Masks::FRAME.convert(0x0012_3456), 0x0012_3456);
        let bgr = Masks {
            red: 0x0000_00ff,
            green: 0x0000_ff00,
            blue: 0x00ff_0000,
        };
        assert_eq!(bgr.convert(0x0012_3456), 0x0056_3412);
        let rgb565 = Masks {
            red: 0xf800,
            green: 0x07e0,
            blue: 0x001f,
        };
        assert_eq!(rgb565.convert(0x00ff_ffff), 0xffff);
        assert_eq!(rgb565.convert(0x00ff_0000), 0xf800);
    }

    #[test]
    fn damaged_rects_convert_only_their_pixels() {
        let bgr = Masks {
            red: 0x0000_00ff,
            green: 0x0000_ff00,
            blue: 0x00ff_0000,
        };
        // A 4 × 3 frame whose pixels number themselves, as red.
        let pixels: Vec<u32> = (0..12).map(|i| i << 16).collect();
        let rect = Rect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        };
        assert_eq!(converted(&pixels, 4, rect, bgr), [5, 6, 9, 10]);
    }
}
