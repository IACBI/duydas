//! Damage that waits for a buffer.

use super::Rect;

/// Damage rectangles one buffer remembers before it merges them into their bounding box.
const MAX_MISSED: usize = 16;

/// The bounding box of two rectangles.
pub(super) fn union(a: Option<Rect>, b: Rect) -> Rect {
    let Some(a) = a else {
        return b;
    };
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (i64::from(a.x) + i64::from(a.width)).max(i64::from(b.x) + i64::from(b.width));
    let y1 = (i64::from(a.y) + i64::from(a.height)).max(i64::from(b.y) + i64::from(b.height));
    Rect {
        x: x0,
        y: y0,
        width: u32::try_from(x1 - i64::from(x0)).unwrap_or(u32::MAX),
        height: u32::try_from(y1 - i64::from(y0)).unwrap_or(u32::MAX),
    }
}

/// Adds damage a buffer missed, merging it once there is too much to keep apart. `None` is all
/// of the buffer.
pub(super) fn note(missed: &mut Option<Vec<Rect>>, damage: &[Rect]) {
    let Some(list) = missed else {
        return;
    };
    list.extend_from_slice(damage);
    if list.len() > MAX_MISSED {
        let bounds = list.iter().fold(None, |acc, r| Some(union(acc, *r)));
        list.clear();
        list.extend(bounds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rects_merge_into_their_bounds() {
        let a = Rect {
            x: -4,
            y: 2,
            width: 6,
            height: 3,
        };
        let b = Rect {
            x: 10,
            y: 0,
            width: 2,
            height: 2,
        };
        assert_eq!(union(None, a), a);
        assert_eq!(
            union(Some(a), b),
            Rect {
                x: -4,
                y: 0,
                width: 16,
                height: 5
            }
        );
        assert_eq!(union(Some(b), a), union(Some(a), b));
    }

    #[test]
    fn missed_damage_merges_past_its_limit() {
        let rect = |x| Rect {
            x,
            y: 0,
            width: 1,
            height: 1,
        };
        let mut missed = Some(Vec::new());
        note(&mut missed, &[rect(0)]);
        assert_eq!(missed, Some(vec![rect(0)]));
        let many: Vec<Rect> = (1..=MAX_MISSED as i32).map(rect).collect();
        note(&mut missed, &many);
        assert_eq!(
            missed,
            Some(vec![Rect {
                x: 0,
                y: 0,
                width: MAX_MISSED as u32 + 1,
                height: 1
            }])
        );
        let mut nothing = None;
        note(&mut nothing, &[rect(3)]);
        assert_eq!(
            nothing, None,
            "a buffer that holds nothing needs all of it anyway"
        );
    }
}
