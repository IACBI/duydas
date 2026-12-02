//! Geometry in logical pixels, and its snapping to physical pixels.

use duydas_render::IRect;

/// A point in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    /// Horizontal position.
    pub x: f32,
    /// Vertical position, downwards.
    pub y: f32,
}

impl Point {
    /// A point from its coordinates.
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// A size in logical pixels. Either side may be infinite in layout limits.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Size {
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Size {
    /// No size.
    pub const ZERO: Self = Self::new(0.0, 0.0);
    /// No bound in either direction.
    pub const INFINITE: Self = Self::new(f32::INFINITY, f32::INFINITY);

    /// A size from its sides.
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// A rectangle in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Rect {
    /// A rectangle from its top-left corner and size.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// A rectangle at the origin.
    pub const fn from_size(size: Size) -> Self {
        Self::new(0.0, 0.0, size.width, size.height)
    }

    /// The size.
    pub const fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    /// The right edge.
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// The bottom edge.
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Whether the point lies inside: left and top edges included, right and bottom excluded.
    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    /// The rectangle with the padding taken off its sides; never negative.
    pub fn shrink(&self, padding: Padding) -> Self {
        Self::new(
            self.x + padding.left,
            self.y + padding.top,
            (self.width - padding.horizontal()).max(0.0),
            (self.height - padding.vertical()).max(0.0),
        )
    }

    /// The part of this rectangle inside `other`: empty (zero-sized, at the nearest edge of
    /// `other`) when they do not overlap.
    pub fn intersect(&self, other: Rect) -> Self {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        Rect::new(
            x0.min(other.right()),
            y0.min(other.bottom()),
            (x1 - x0).max(0.0),
            (y1 - y0).max(0.0),
        )
    }

    /// The rectangle grown by `amount` on every side.
    pub fn expand(&self, amount: f32) -> Self {
        Self::new(
            self.x - amount,
            self.y - amount,
            self.width + 2.0 * amount,
            self.height + 2.0 * amount,
        )
    }
}

/// Space inside a widget's edges, in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Padding {
    /// Above the content.
    pub top: f32,
    /// Right of the content.
    pub right: f32,
    /// Below the content.
    pub bottom: f32,
    /// Left of the content.
    pub left: f32,
}

impl Padding {
    /// No padding.
    pub const ZERO: Self = Self::all(0.0);

    /// The same padding on every side.
    pub const fn all(amount: f32) -> Self {
        Self {
            top: amount,
            right: amount,
            bottom: amount,
            left: amount,
        }
    }

    /// `vertical` above and below, `horizontal` left and right.
    pub const fn symmetric(vertical: f32, horizontal: f32) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }

    /// Left plus right.
    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    /// The smallest of the four sides.
    pub fn min(&self) -> f32 {
        self.top.min(self.right).min(self.bottom).min(self.left)
    }

    /// Top plus bottom.
    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

impl From<f32> for Padding {
    fn from(amount: f32) -> Self {
        Self::all(amount)
    }
}

impl From<[f32; 2]> for Padding {
    /// `[vertical, horizontal]`.
    fn from([vertical, horizontal]: [f32; 2]) -> Self {
        Self::symmetric(vertical, horizontal)
    }
}

/// A logical coordinate in physical pixels, rounded to the nearest pixel edge. Every edge snaps
/// from the same origin, so rectangles that share an edge in logical pixels share it on screen,
/// and moving content by whole physical pixels moves every edge alike.
/// How far from the origin snapped coordinates go, so a sum of two never overflows.
pub(crate) const SNAP_LIMIT: i32 = 1_000_000_000;

pub(crate) fn snap(value: f32, scale: f32) -> i32 {
    let v = (value * scale).round();
    // `as` saturates and maps NaN to 0; keep far geometry far without overflowing sums later.
    v.clamp(-1.0e9, 1.0e9) as i32
}

/// A logical rectangle snapped to physical pixels, each edge on its own.
pub(crate) fn snap_rect(rect: Rect, scale: f32) -> IRect {
    let x0 = snap(rect.x, scale);
    let y0 = snap(rect.y, scale);
    let x1 = snap(rect.right(), scale).max(x0);
    let y1 = snap(rect.bottom(), scale).max(y0);
    IRect::new(x0, y0, x1, y1)
}

/// The physical rectangle as the renderer's float rectangle.
pub(crate) fn to_render(rect: IRect) -> duydas_render::Rect {
    duydas_render::Rect::new(
        rect.x0 as f32,
        rect.y0 as f32,
        rect.width() as f32,
        rect.height() as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_edges_stay_shared_at_any_scale() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 3.0] {
            let mut x = 0.0;
            let mut previous = None;
            for width in [10.3, 0.4, 7.0, 13.7, 0.01, 33.3] {
                let rect = snap_rect(Rect::new(x, 0.0, width, 1.0), scale);
                if let Some(end) = previous {
                    assert_eq!(rect.x0, end, "scale {scale}");
                }
                previous = Some(rect.x1);
                x += width;
            }
        }
    }

    #[test]
    fn whole_pixel_moves_move_every_edge_alike() {
        let scale = 1.25;
        let rect = Rect::new(3.3, 7.9, 10.1, 4.4);
        let snapped = snap_rect(rect, scale);
        // 4 logical pixels are 5 physical ones at 1.25.
        let moved = snap_rect(
            Rect {
                y: rect.y + 4.0,
                ..rect
            },
            scale,
        );
        assert_eq!(moved, snapped.translate(0, 5));
    }

    #[test]
    fn far_and_invalid_geometry_stays_finite() {
        assert_eq!(snap(f32::NAN, 2.0), 0);
        assert_eq!(snap(f32::INFINITY, 2.0), 1_000_000_000);
        assert_eq!(snap(-f32::INFINITY, 2.0), -1_000_000_000);
        let r = snap_rect(Rect::new(5.0, 5.0, -3.0, f32::NAN), 1.0);
        assert!(r.x1 >= r.x0 && r.y1 >= r.y0);
    }
}
