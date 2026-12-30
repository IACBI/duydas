//! The window's own icon: in the title bar, in the taskbar, and beside notifications.

use super::ffi::{self, Handle};
use crate::window::IconImage;

/// What the third argument of `CreateIconFromResourceEx` has to be.
const VERSION: u32 = 0x0003_0000;

/// `image` as Windows keeps it in a file with icons: a bitmap with its lowest row first, and below it a
/// mask with a bit for each pixel. With alpha in the bitmap the mask is not looked at, and has to be
/// there all the same.
fn resource(image: &IconImage) -> Vec<u8> {
    let side = image.side as usize;
    let mask = side.div_ceil(32) * 4 * side;
    let mut out = Vec::with_capacity(40 + side * side * 4 + mask);
    out.extend(40u32.to_le_bytes());
    out.extend(image.side.to_le_bytes());
    // Both of them, one above the other.
    out.extend((image.side * 2).to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend([0; 24]);
    for row in image.pixels.chunks_exact(side.max(1)).rev() {
        out.extend(row.iter().flat_map(|pixel| pixel.to_le_bytes()));
    }
    out.resize(out.len() + mask, 0);
    out
}

/// The image to make an icon of this side from: the smallest that is not smaller, or the largest.
fn best(images: &[IconImage], side: u32) -> Option<&IconImage> {
    let whole = images.iter().filter(|it| it.is_whole());
    let enough = whole.clone().filter(|it| it.side >= side);
    enough
        .min_by_key(|it| it.side)
        .or_else(|| whole.max_by_key(|it| it.side))
}

/// An icon that Windows drew. It is not to be dropped while the window has it.
#[derive(Debug)]
struct Icon(Handle);

impl Icon {
    fn new(images: &[IconImage], side: i32) -> Option<Self> {
        let bytes = resource(best(images, u32::try_from(side).ok()?)?);
        let length = u32::try_from(bytes.len()).ok()?;
        // SAFETY: bytes is an icon as resources have it, of this length, and outlives the call.
        let icon = unsafe {
            ffi::CreateIconFromResourceEx(bytes.as_ptr(), length, 1, VERSION, side, side, 0)
        };
        (icon != 0).then_some(Self(icon))
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: made by CreateIconFromResourceEx without LR_SHARED, and given to nobody else.
        unsafe { ffi::DestroyIcon(self.0) };
    }
}

/// The icons of a window, for its title bar and for the taskbar.
#[derive(Debug)]
pub(super) struct Icons {
    small: Option<Icon>,
    big: Option<Icon>,
}

impl Icons {
    pub(super) fn new(images: &[IconImage], dpi: u32) -> Self {
        // SAFETY: GetSystemMetricsForDpi has no preconditions.
        let side = |metric| unsafe { ffi::GetSystemMetricsForDpi(metric, dpi) };
        Self {
            small: Icon::new(images, side(ffi::SM_CXSMICON)),
            big: Icon::new(images, side(ffi::SM_CXICON)),
        }
    }

    /// Gives them to the window. It must not outlive them, or has to get others first.
    pub(super) fn show(&self, hwnd: Handle) {
        for (kind, icon) in [(ffi::ICON_SMALL, &self.small), (ffi::ICON_BIG, &self.big)] {
            if let Some(icon) = icon {
                // SAFETY: hwnd is a live window of this thread, and the icon is alive.
                unsafe { ffi::DefWindowProcW(hwnd, ffi::WM_SETICON, kind, icon.0) };
            }
        }
    }

    /// The small one, or 0.
    pub(super) fn small(&self) -> Handle {
        self.small.as_ref().map_or(0, |icon| icon.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(side: u32) -> IconImage {
        let pixels = (0..side * side).map(|at| 0xff00_0000 | at).collect();
        IconImage { side, pixels }
    }

    #[test]
    fn the_image_that_fits_best_is_taken() {
        let images = [image(32), image(16), image(24)];
        let side = |want| best(&images, want).map(|it| it.side);
        assert_eq!(
            [16, 17, 24, 32, 99].map(side),
            [16, 24, 24, 32, 32].map(Some)
        );
        assert!(best(&[], 16).is_none());
        let broken = IconImage {
            side: 64,
            pixels: vec![0; 3],
        };
        assert!(best(&[broken], 16).is_none());
    }

    #[test]
    fn a_resource_has_its_lowest_row_first_and_a_mask() {
        let bytes = resource(&image(16));
        assert_eq!(bytes.len(), 40 + 16 * 16 * 4 + 4 * 16);
        assert_eq!(bytes[8..12], 32u32.to_le_bytes());
        assert_eq!(bytes[40..44], (0xff00_0000 | (15 * 16u32)).to_le_bytes());
    }

    #[test]
    fn windows_makes_icons_from_them() {
        let icons = Icons::new(&[image(16), image(32)], 96);
        assert!(icons.small() != 0 && icons.big.is_some());
        assert_eq!(Icons::new(&[], 96).small(), 0);
    }
}
