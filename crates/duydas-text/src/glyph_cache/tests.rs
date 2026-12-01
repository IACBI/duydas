//! Glyph cache tests, on a hand-built font of squares.

use std::rc::Rc;

use super::*;
use crate::font::tests::{simple_glyph, tt_font};

/// Glyph 1 a 500-unit square, glyph 2 a 1,000-unit one, glyph 3 nothing, glyph 4 a 500-unit
/// square 500 units right of the pen, glyph 5 a bar 4 units wide and 1,000 tall.
fn squares() -> Font {
    let rect = |x0: i16, x1: i16, y1: i16| {
        simple_glyph(&[&[(x0, 0, true), (x0, y1, true), (x1, y1, true), (x1, 0, true)]])
    };
    let glyphs = [
        Vec::new(),
        rect(0, 500, 500),
        rect(0, 1000, 1000),
        Vec::new(),
        rect(500, 1000, 500),
        rect(0, 4, 1000),
    ];
    let metrics = [
        (500, 0),
        (600, 0),
        (1100, 0),
        (250, 0),
        (1100, 500),
        (100, 0),
    ];
    let data = tt_font(&glyphs, &metrics, &[]);
    Font::from_data(data, 0).expect("the font parses")
}

/// What one glyph costs at `size`, with the pen on a pixel.
fn cost(font: &Font, glyph: u16, size: f32) -> usize {
    let image = Rasterizer::new()
        .rasterize(font, GlyphId(glyph), size, 0.0, 0.0)
        .expect("rasterizes")
        .expect("has ink");
    image.data.len() + ENTRY_COST
}

#[test]
fn glyphs_are_rasterized_once_and_shared() {
    let font = squares();
    let mut cache: GlyphCache<Rc<GlyphImage>> = GlyphCache::default();
    let mut made = 0;
    let mut get = |cache: &mut GlyphCache<Rc<GlyphImage>>, x: f32| {
        cache
            .get(&font, GlyphId(1), 16.0, x, 20.0, |image| {
                made += 1;
                Rc::new(image)
            })
            .expect("has ink")
    };
    let first = get(&mut cache, 10.0);
    let again = get(&mut cache, 10.0);
    // Another pen in the same quarter pixel, and one whole pixels away, share the image.
    let near = get(&mut cache, 10.1);
    let far = get(&mut cache, 30.0);
    assert!(Rc::ptr_eq(&first.image, &again.image));
    assert!(Rc::ptr_eq(&first.image, &near.image));
    assert!(Rc::ptr_eq(&first.image, &far.image));
    assert_eq!((first.x + 20, first.y), (far.x, far.y));
    assert_eq!(made, 1);
    let stats = cache.stats();
    assert_eq!((stats.hits, stats.misses, stats.entries), (3, 1, 1));
    assert_eq!(stats.bytes, cost(&font, 1, 16.0));
}

#[test]
fn pens_round_to_quarter_pixels_and_whole_rows() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::default();
    let mut rasterizer = Rasterizer::new();
    // (pen x, pen y, the pen's pixel, its offset in quarters, the baseline's row)
    for (x, y, column, quarter, row) in [
        (10.0, 20.0, 10, 0, 20),
        (10.3, 20.4, 10, 1, 20),
        (10.5, 20.5, 10, 2, 21),
        (10.9, 19.6, 11, 0, 20),
        (-0.3, -2.5, -1, 3, -3),
        (-2.0, 0.0, -2, 0, 0),
    ] {
        let glyph = cache
            .get(&font, GlyphId(1), 16.0, x, y, |image| image)
            .expect("has ink");
        let image = rasterizer
            .rasterize(&font, GlyphId(1), 16.0, quarter as f32 / 4.0, 0.0)
            .expect("rasterizes")
            .expect("has ink");
        assert_eq!(
            (glyph.x, glyph.y),
            (column + image.left, row + image.top),
            "{x}, {y}"
        );
        assert_eq!(glyph.image, image, "{x}, {y}");
    }
}

#[test]
fn glyphs_without_ink_and_failures_are_cached_as_nothing() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::default();
    for _ in 0..2 {
        assert!(
            cache
                .get(&font, GlyphId(3), 16.0, 0.0, 0.0, |_| unreachable!())
                .is_none()
        );
        // Glyph 9 is past the end of the font.
        assert!(
            cache
                .get(&font, GlyphId(9), 16.0, 0.0, 0.0, |_| unreachable!())
                .is_none()
        );
    }
    let stats = cache.stats();
    assert_eq!((stats.hits, stats.misses, stats.failures), (2, 2, 1));
    assert_eq!((stats.entries, stats.bytes), (2, 2 * ENTRY_COST));
}

#[test]
fn bad_sizes_and_pens_give_nothing() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::default();
    for (size, x, y) in [
        (0.0, 0.0, 0.0),
        (-1.0, 0.0, 0.0),
        (f32::NAN, 0.0, 0.0),
        (MAX_GLYPH_SIZE * 2.0, 0.0, 0.0),
        (16.0, f32::NAN, 0.0),
        (16.0, 0.0, f32::INFINITY),
    ] {
        assert!(
            cache
                .get(&font, GlyphId(1), size, x, y, |image| image)
                .is_none()
        );
    }
    // Pens 2^31 px or more away, which could not be placed in i32 pixels.
    for (x, y) in [
        (1e30, 0.0),
        (0.0, -1e30),
        (2_147_483_648.0, 0.0),
        (0.0, -2_147_483_648.0),
    ] {
        assert!(
            cache
                .get(&font, GlyphId(1), 16.0, x, y, |image| image)
                .is_none()
        );
    }
    assert_eq!(cache.stats(), CacheStats::default());
}

/// The size at which `glyph` has its left (`left` true) or top at `edge`, found by trying.
fn size_with(font: &Font, glyph: u16, left: bool, edge: i32) -> f32 {
    (1..2048)
        .map(|s| s as f32 / 4.0)
        .find(|&size| {
            Rasterizer::new()
                .rasterize(font, GlyphId(glyph), size, 0.0, 0.0)
                .ok()
                .flatten()
                .is_some_and(|image| if left { image.left } else { image.top } == edge)
        })
        .expect("some size reaches the edge")
}

#[test]
fn glyphs_near_the_edge_of_i32_are_placed_exactly_or_not_at_all() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::default();
    // The largest f32 below 2^31: 2^31 - 128.
    let far = 2_147_483_520.0;
    let mut corner = |glyph: u16, size: f32, x: f32, y: f32| {
        cache
            .get(&font, GlyphId(glyph), size, x, y, |image| image)
            .map(|g| (g.x, g.y))
    };
    // Tops of -128 and -129 below a baseline at -(2^31 - 128): i32::MIN exactly, and past it.
    let (top128, top129) = (
        size_with(&font, 1, false, -128),
        size_with(&font, 1, false, -129),
    );
    assert_eq!(corner(1, top128, 0.0, -far), Some((0, i32::MIN)));
    assert_eq!(corner(1, top129, 0.0, -far), None);
    // Left bearings of 127 and 128 right of a pen at 2^31 - 128: i32::MAX exactly, and past it.
    let (left127, left128) = (
        size_with(&font, 4, true, 127),
        size_with(&font, 4, true, 128),
    );
    assert_eq!(corner(4, left127, far, 0.0).map(|c| c.0), Some(i32::MAX));
    assert_eq!(corner(4, left128, far, 0.0), None);
}

#[test]
fn the_least_recently_used_glyph_goes_first() {
    let font = squares();
    // An offset can widen the image by a column, so each quarter costs its own.
    let at = |step: usize| {
        let image = Rasterizer::new()
            .rasterize(&font, GlyphId(1), 16.0, step as f32 / 4.0, 0.0)
            .expect("rasterizes")
            .expect("has ink");
        image.data.len() + ENTRY_COST
    };
    let c: Vec<usize> = (0..4).map(at).collect();
    // Room for steps 0 to 2, and for 0, 2 and 3, but not for all four.
    let budget = (c[0] + c[1] + c[2]).max(c[0] + c[2] + c[3]);
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::new(budget);
    let get = |cache: &mut GlyphCache<GlyphImage>, step: usize| {
        cache.get(&font, GlyphId(1), 16.0, step as f32 / 4.0, 0.0, |image| {
            image
        });
    };
    for step in [0, 1, 2, 0, 3] {
        get(&mut cache, step);
    }
    // Step 1 was used least recently, so step 3 pushed it out.
    let stats = cache.stats();
    assert_eq!((stats.misses, stats.evictions, stats.entries), (4, 1, 3));
    assert_eq!(stats.bytes, c[0] + c[2] + c[3]);
    for (step, hit) in [(0, true), (2, true), (3, true), (1, false)] {
        let before = cache.stats().hits;
        get(&mut cache, step);
        assert_eq!(cache.stats().hits > before, hit, "step {step}");
    }
    assert!(cache.stats().bytes <= budget);
}

#[test]
fn a_glyph_larger_than_the_budget_is_not_kept() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::new(cost(&font, 1, 16.0));
    for _ in 0..2 {
        assert!(
            cache
                .get(&font, GlyphId(2), 16.0, 0.0, 0.0, |image| image)
                .is_some()
        );
    }
    let stats = cache.stats();
    assert_eq!((stats.misses, stats.entries, stats.bytes), (2, 0, 0));
}

#[test]
fn a_smaller_budget_evicts_at_once_and_clear_empties() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::default();
    for glyph in [1, 2] {
        cache.get(&font, GlyphId(glyph), 16.0, 0.0, 0.0, |image| image);
    }
    cache.set_budget(cost(&font, 2, 16.0));
    // The small square was used first, so it goes and the large one stays.
    let stats = cache.stats();
    assert_eq!((stats.entries, stats.evictions), (1, 1));
    assert_eq!(cache.budget(), cost(&font, 2, 16.0));
    for (glyph, misses) in [(2, 2), (1, 3)] {
        cache.set_budget(DEFAULT_BUDGET);
        cache.get(&font, GlyphId(glyph), 16.0, 0.0, 0.0, |image| image);
        assert_eq!(cache.stats().misses, misses, "glyph {glyph}");
    }
    cache.clear();
    assert_eq!(cache.stats(), CacheStats::default());
    assert!(
        cache
            .get(&font, GlyphId(1), 16.0, 0.0, 0.0, |image| image)
            .is_some()
    );
    assert_eq!(cache.stats().misses, 1);
}

#[test]
fn fonts_and_sizes_are_kept_apart() {
    let (a, b) = (squares(), squares());
    let mut cache: GlyphCache<Rc<GlyphImage>> = GlyphCache::default();
    let mut get = |font: &Font, size: f32| {
        cache
            .get(font, GlyphId(1), size, 0.0, 0.0, Rc::new)
            .expect("has ink")
            .image
    };
    let (a16, b16, a17) = (get(&a, 16.0), get(&b, 16.0), get(&a, 17.0));
    assert!(!Rc::ptr_eq(&a16, &b16) && !Rc::ptr_eq(&a16, &a17));
    assert_ne!(a16.width, a17.width);
}

/// Every glyph of a font at every step, hashed under fixed and random seeds: the low bits pick a
/// bucket and the top seven tell keys in a bucket apart, so both have to spread.
#[test]
fn keys_spread_over_the_hash() {
    // Fixed seeds first: zero, all ones, and one that cancels the font's id.
    let fixed = [SeededKeys(0, 0), SeededKeys(!0, !0), SeededKeys(0, 3)];
    for keys in fixed.into_iter().chain((0..5).map(|_| SeededKeys::new())) {
        let (mut low, mut top) = (vec![0u32; 1 << 12], vec![0u32; 1 << 7]);
        for glyph in 0..=u16::MAX {
            for step in 0..SUBPIXEL_STEPS {
                let hash = keys.hash_one(Key {
                    font: 3,
                    glyph,
                    size: 16f32.to_bits(),
                    step,
                });
                low[(hash & 0xFFF) as usize] += 1;
                // The table's tag: the top seven bits of a pointer-sized hash.
                top[(hash as usize >> (usize::BITS - 7)) & 0x7F] += 1;
            }
        }
        // 262,144 keys: 64 a bucket (a standard deviation of 8) and 2,048 a tag (45).
        let (low_range, top_range) = (range(&low), range(&top));
        assert!(low_range.0 >= 16 && low_range.1 <= 128, "{low_range:?}");
        assert!(
            top_range.0 >= 1_700 && top_range.1 <= 2_400,
            "{top_range:?}"
        );
    }
}

fn range(counts: &[u32]) -> (u32, u32) {
    let min = counts.iter().copied().min().unwrap_or(0);
    (min, counts.iter().copied().max().unwrap_or(0))
}

/// Random lookups over a small budget, against a plain list in recency order.
#[test]
fn random_lookups_match_a_simple_model() {
    let font = squares();
    let costs: Vec<usize> = (0..4)
        .flat_map(|step| {
            [1u16, 2].map(|glyph| {
                Rasterizer::new()
                    .rasterize(&font, GlyphId(glyph), 12.0, step as f32 / 4.0, 0.0)
                    .expect("rasterizes")
                    .map_or(ENTRY_COST, |i| i.data.len() + ENTRY_COST)
            })
        })
        .collect();
    let budget = costs.iter().sum::<usize>() / 2;
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::new(budget);
    // Keys as (glyph, step), most recent last.
    let mut model: Vec<(u16, u8)> = Vec::new();
    let cost_of = |(glyph, step): (u16, u8)| costs[usize::from(step) * 2 + usize::from(glyph - 1)];
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..5_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let key = ((state % 2) as u16 + 1, ((state >> 8) % 4) as u8);
        let before = cache.stats();
        cache.get(
            &font,
            GlyphId(key.0),
            12.0,
            f32::from(key.1) / 4.0,
            0.0,
            |image| image,
        );
        let hit = cache.stats().hits > before.hits;
        match model.iter().position(|&k| k == key) {
            Some(i) => {
                assert!(hit);
                model.remove(i);
            }
            None => assert!(!hit),
        }
        model.push(key);
        while model.iter().map(|&k| cost_of(k)).sum::<usize>() > budget {
            model.remove(0);
        }
        let stats = cache.stats();
        assert_eq!(stats.entries, model.len());
        assert_eq!(
            stats.bytes,
            model.iter().map(|&k| cost_of(k)).sum::<usize>()
        );
        assert!(stats.bytes <= budget);
    }
}

/// An image whose drops panic while `armed` is set.
#[derive(Clone)]
struct Fragile(Rc<std::cell::Cell<bool>>);

impl Drop for Fragile {
    fn drop(&mut self) {
        if self.0.replace(false) {
            panic!("dropping an image");
        }
    }
}

/// A panic while an evicted or cleared image is dropped leaves the cache consistent.
#[test]
fn a_panicking_drop_leaves_the_cache_consistent() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let font = squares();
    let armed = Rc::new(std::cell::Cell::new(false));
    let mut cache: GlyphCache<Fragile> = GlyphCache::default();
    let fill = |cache: &mut GlyphCache<Fragile>| {
        for glyph in [1, 2] {
            cache.get(&font, GlyphId(glyph), 16.0, 0.0, 0.0, |_| {
                Fragile(Rc::clone(&armed))
            });
        }
    };
    fill(&mut cache);
    armed.set(true);
    assert!(catch_unwind(AssertUnwindSafe(|| cache.set_budget(0))).is_err());
    // The first eviction finished before its image was dropped, and the old budget still
    // holds, as the cache does not fit the new one yet.
    assert_eq!((cache.stats().entries, cache.stats().evictions), (1, 1));
    assert_eq!(cache.budget(), DEFAULT_BUDGET);
    cache.set_budget(0);
    assert_eq!((cache.stats().entries, cache.stats().bytes), (0, 0));
    cache.set_budget(DEFAULT_BUDGET);
    fill(&mut cache);
    armed.set(true);
    assert!(catch_unwind(AssertUnwindSafe(|| cache.clear())).is_err());
    assert_eq!(cache.stats(), CacheStats::default());
    fill(&mut cache);
    fill(&mut cache);
    assert_eq!((cache.stats().hits, cache.stats().entries), (2, 2));
}

/// Glyphs that leave the rasterizer holding more than 256 KiB do not leave it behind.
#[test]
fn large_glyphs_do_not_keep_the_rasterizer_s_buffers() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::new(0);
    cache.get(&font, GlyphId(1), 16.0, 0.0, 0.0, |image| image);
    assert!(cache.rasterizer.retained() > 0);
    // A 2,048 px square needs 16 MiB of cells while it is rasterized.
    let square = cache.get(&font, GlyphId(2), 2048.0, 0.0, 0.0, |image| image);
    assert!(square.is_some());
    assert!(cache.rasterizer.retained() <= KEEP_SCRATCH);
    // A bar 16 px wide and 4,000 tall has 64,000 pixels, but its rows take 281 KiB.
    let bar = cache.get(&font, GlyphId(5), 4000.0, 0.0, 0.0, |image| image);
    assert_eq!(
        bar.map(|b| (b.image.width, b.image.height)),
        Some((16, 4000))
    );
    assert!(cache.rasterizer.retained() <= KEEP_SCRATCH);
    cache.get(&font, GlyphId(1), 16.0, 0.0, 0.0, |image| image);
    cache.clear();
    assert_eq!(cache.rasterizer.retained(), 0);
}

/// Tests run with room for 8 slots: past them, the oldest entry makes room.
#[test]
fn a_full_slab_evicts_the_oldest_entry() {
    let font = squares();
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::new(usize::MAX);
    for size in 1..=9 {
        cache.get(&font, GlyphId(3), size as f32, 0.0, 0.0, |image| image);
    }
    let stats = cache.stats();
    assert_eq!((stats.entries, stats.evictions), (MAX_SLOTS, 1));
    for (size, hit) in [(9.0, true), (2.0, true), (1.0, false)] {
        let before = cache.stats().hits;
        cache.get(&font, GlyphId(3), size, 0.0, 0.0, |image| image);
        assert_eq!(cache.stats().hits > before, hit, "size {size}");
    }
    // With a budget of exactly the slots, the budget makes room and the slots need not.
    let mut cache: GlyphCache<GlyphImage> = GlyphCache::new(MAX_SLOTS * ENTRY_COST);
    for size in 1..=9 {
        cache.get(&font, GlyphId(3), size as f32, 0.0, 0.0, |image| image);
    }
    let stats = cache.stats();
    assert_eq!(
        (stats.entries, stats.bytes, stats.evictions),
        (MAX_SLOTS, MAX_SLOTS * ENTRY_COST, 1)
    );
    cache.get(&font, GlyphId(3), 2.0, 0.0, 0.0, |image| image);
    assert_eq!(cache.stats().hits, 1);
}

/// Raw writes, which keys never use; a slice's Hash adds its length itself, so write directly.
#[test]
fn bytes_that_differ_in_trailing_zeros_hash_apart() {
    let keys = SeededKeys(1, 2);
    let hash = |bytes: &[u8]| {
        let mut hasher = keys.build_hasher();
        hasher.write(bytes);
        hasher.finish()
    };
    assert_ne!(hash(b"a"), hash(b"a\0"));
    assert_ne!(hash(b""), hash(&[0; 16]));
}
