//! A cache of rasterized glyphs (ADR 0030).
//!
//! Each glyph is rasterized once per font, size and quarter-pixel horizontal position, and
//! kept until the cache's memory budget pushes it out, the least recently used first.
//!
//! The cache does not depend on a renderer. A function given to [`GlyphCache::get`] turns each
//! newly rasterized [`GlyphImage`] into whatever the renderer draws, such as an
//! `Arc<duydas_render::Mask>`, and the cache hands out clones of that while the glyph stays
//! cached. A renderer that tracks damage by the identity of what it draws then finds a glyph
//! drawn again with the same position, color and clip unchanged, where a new mask would count
//! as damage.
//!
//! ```no_run
//! use std::sync::Arc;
//!
//! use duydas_text::font::{Font, GlyphId, GlyphImage};
//! use duydas_text::glyph_cache::GlyphCache;
//!
//! # fn font() -> Font { unimplemented!() }
//! let font = font();
//! let mut cache: GlyphCache<Arc<GlyphImage>> = GlyphCache::default();
//! // The pen at x = 10.3, on a baseline at y = 20: drawn a quarter pixel into pixel 10.
//! if let Some(glyph) = cache.get(&font, GlyphId(36), 16.0, 10.3, 20.0, Arc::new) {
//!     // Draw glyph.image with its top-left pixel at (glyph.x, glyph.y).
//! #   let _ = glyph;
//! }
//! ```

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};

use crate::font::{Font, GlyphId, GlyphImage, MAX_GLYPH_SIZE, Rasterizer};

/// The horizontal positions within a pixel that glyphs are rasterized at: quarter pixels.
pub const SUBPIXEL_STEPS: u8 = 4;
/// The memory budget of [`GlyphCache::default`]: 8 MiB.
pub const DEFAULT_BUDGET: usize = 8 << 20;
/// What an entry costs besides its pixels, about: its key, links and slot in the map.
const ENTRY_COST: usize = 64;
/// Pens at or past 2^31 px are refused: their glyphs could not be placed in `i32` pixels.
const MAX_PEN: f32 = 2_147_483_648.0;
/// The rasterizer's buffers are let go after a glyph leaves them holding more than this.
const KEEP_SCRATCH: usize = 256 << 10;
/// Slots are `u32` with `NONE` reserved; at this many entries the oldest makes room.
#[cfg(not(test))]
const MAX_SLOTS: usize = NONE as usize;
#[cfg(test)]
const MAX_SLOTS: usize = 8;
/// No entry, at the ends of the recency list.
const NONE: u32 = u32::MAX;

/// A glyph from the cache, placed for a pen position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedGlyph<T> {
    /// The x of the image's left column.
    pub x: i32,
    /// The y of the image's top row.
    pub y: i32,
    /// The image, as the function given to [`GlyphCache::get`] made it.
    pub image: T,
}

/// What a cache has done since it was made or cleared, and what it holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups that rasterized a glyph.
    pub misses: u64,
    /// Glyphs that could not be rasterized (a broken outline, or an image over the
    /// rasterizer's limits), counted in `misses` too. They are cached as drawing nothing.
    pub failures: u64,
    /// Entries pushed out to keep within the budget.
    pub evictions: u64,
    /// Entries held.
    pub entries: usize,
    /// The memory the entries take, as counted against the budget.
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    font: u64,
    glyph: u16,
    /// The size's bits: sizes are a handful of exact values.
    size: u32,
    step: u8,
}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let low = u64::from(self.glyph) | u64::from(self.step) << 16 | u64::from(self.size) << 32;
        state.write_u128(u128::from(self.font) << 64 | u128::from(low));
    }
}

/// Builds [`KeyHasher`]s with a seed drawn from the standard library's random keys.
#[derive(Clone, Copy)]
struct SeededKeys(u64, u64);

impl SeededKeys {
    fn new() -> Self {
        let random = RandomState::new();
        Self(random.hash_one(1u8), random.hash_one(2u8))
    }
}

impl BuildHasher for SeededKeys {
    type Hasher = KeyHasher;

    fn build_hasher(&self) -> KeyHasher {
        KeyHasher {
            seed: (self.0, self.1),
            hash: 0,
        }
    }
}

/// Hashes a key with a secret seed: the font's half folded into the other half, then the
/// SplitMix64 finalizer. The finalizer is a bijection, so keys of one font never collide, and
/// text cannot be chosen to fill one bucket without knowing the seed. A cache hit takes half
/// the time it takes with SipHash.
struct KeyHasher {
    seed: (u64, u64),
    hash: u64,
}

impl Hasher for KeyHasher {
    fn write_u128(&mut self, key: u128) {
        let (low, high) = (key as u64, (key >> 64) as u64);
        let mixed = low ^ self.seed.0 ^ fold(high ^ self.seed.1, 0x9E37_79B9_7F4A_7C15);
        self.hash = finalize(self.hash ^ mixed);
    }

    // Keys hash with one write_u128; this keeps the hasher sound for anything else. The
    // length tells apart inputs that differ only in trailing zeros.
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(16) {
            let mut word = [0; 16];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u128(u128::from_le_bytes(word));
        }
        self.write_u128(bytes.len() as u128);
    }

    fn finish(&self) -> u64 {
        self.hash
    }
}

/// The high and low halves of a full product, combined.
fn fold(a: u64, b: u64) -> u64 {
    let full = u128::from(a) * u128::from(b);
    full as u64 ^ (full >> 64) as u64
}

/// SplitMix64's finalizer: every input bit reaches every output bit.
fn finalize(mut x: u64) -> u64 {
    x = (x ^ x >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ x >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ x >> 31
}

struct Entry<T> {
    key: Key,
    /// The image, and its left and top from the pen's pixel; `None` for a glyph that draws
    /// nothing.
    glyph: Option<(i32, i32, T)>,
    cost: usize,
    /// Neighbours in the recency list, the most recent first.
    newer: u32,
    older: u32,
}

/// Rasterized glyphs, kept within a memory budget and dropped least recently used first.
///
/// A lookup takes expected constant time. So does an insertion, amortized, apart from the
/// entries it evicts (each is evicted once) and the rasterizing and `make` on a miss. Keys are hashed with a seed drawn from the standard
/// library's random keys, so the text does not decide which bucket a glyph lands in.
pub struct GlyphCache<T> {
    rasterizer: Rasterizer,
    map: HashMap<Key, u32, SeededKeys>,
    entries: Vec<Entry<T>>,
    free: Vec<u32>,
    newest: u32,
    oldest: u32,
    budget: usize,
    stats: CacheStats,
}

impl<T: Clone> GlyphCache<T> {
    /// An empty cache that keeps its glyphs within `budget` bytes. Each glyph counts its
    /// coverage bytes and 64 bytes more, whatever `make` turns it into; a glyph larger than
    /// the whole budget is rasterized each time it is asked for and never kept. Outside the
    /// budget, the rasterizer keeps its buffers between glyphs while they hold at most 256 KiB.
    pub fn new(budget: usize) -> Self {
        Self {
            rasterizer: Rasterizer::new(),
            map: HashMap::with_hasher(SeededKeys::new()),
            entries: Vec::new(),
            free: Vec::new(),
            newest: NONE,
            oldest: NONE,
            budget,
            stats: CacheStats::default(),
        }
    }

    /// Glyph `glyph` of `font` at `size` pixels per em, placed for a pen at (`x`, `y`) on the
    /// baseline, y down: from the cache, or rasterized and made into an image by `make`, which
    /// is called only then.
    ///
    /// The pen's x is rounded to the nearest quarter pixel, which the glyph is rasterized at,
    /// and its y to the nearest pixel, so a line of text keeps one baseline. `None` for a glyph
    /// that draws nothing (a space), one that cannot be rasterized, a size that is not
    /// positive and at most [`MAX_GLYPH_SIZE`], a pen that is not finite or is 2^31 px or more
    /// from the origin, or an image whose corner would fall outside `i32`.
    ///
    /// `make` must give the same result for the same image: a hit returns what it gave
    /// before. To change how images are made, [`clear`](Self::clear) the cache. Make `T` a
    /// cheap handle such as `Arc`, since each hit clones it.
    pub fn get(
        &mut self,
        font: &Font,
        glyph: GlyphId,
        size: f32,
        x: f32,
        y: f32,
        make: impl FnOnce(GlyphImage) -> T,
    ) -> Option<CachedGlyph<T>> {
        // Also refuses NaN and infinities.
        if !(size > 0.0 && size <= MAX_GLYPH_SIZE && x.abs() < MAX_PEN && y.abs() < MAX_PEN) {
            return None;
        }
        let steps = i64::from(SUBPIXEL_STEPS);
        // Exact: under 2^31, a quarter count fits an i64 and the float holds whole quarters.
        let quarters = (x * f32::from(SUBPIXEL_STEPS)).round() as i64;
        let (column, step) = (quarters.div_euclid(steps), quarters.rem_euclid(steps));
        let row = y.round() as i64;
        let key = Key {
            font: font.id(),
            glyph: glyph.0,
            size: size.to_bits(),
            step: step as u8,
        };
        let placed = |(left, top, image): &(i32, i32, T)| {
            Some(CachedGlyph {
                x: i32::try_from(column + i64::from(*left)).ok()?,
                y: i32::try_from(row + i64::from(*top)).ok()?,
                image: image.clone(),
            })
        };
        if let Some(&slot) = self.map.get(&key) {
            self.stats.hits += 1;
            self.touch(slot);
            return self.entries[slot as usize].glyph.as_ref().and_then(placed);
        }
        self.stats.misses += 1;
        let offset = step as f32 / f32::from(SUBPIXEL_STEPS);
        let rasterized = self.rasterizer.rasterize(font, glyph, size, offset, 0.0);
        // The rasterizer keeps its buffers at the size of the largest glyph it has drawn,
        // outside the budget.
        if self.rasterizer.retained() > KEEP_SCRATCH {
            self.rasterizer = Rasterizer::new();
        }
        let (glyph, cost) = match rasterized {
            Ok(Some(image)) => {
                let cost = image.data.len() + ENTRY_COST;
                (Some((image.left, image.top, make(image))), cost)
            }
            Ok(None) => (None, ENTRY_COST),
            Err(_) => {
                self.stats.failures += 1;
                (None, ENTRY_COST)
            }
        };
        let result = glyph.as_ref().and_then(placed);
        if cost <= self.budget {
            self.insert(key, glyph, cost);
        }
        result
    }

    /// What the cache has done and holds.
    pub fn stats(&self) -> CacheStats {
        self.stats
    }

    /// The memory budget in bytes.
    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Changes the budget, dropping the least recently used glyphs until the cache fits it.
    pub fn set_budget(&mut self, budget: usize) {
        // The new budget holds once the cache fits it, in case dropping an image panics.
        self.evict_to(budget);
        self.budget = budget;
    }

    /// Drops every glyph, lets go of the memory and resets the counts.
    pub fn clear(&mut self) {
        // Images are dropped last, with the cache already empty, in case dropping one panics.
        let entries = std::mem::take(&mut self.entries);
        self.map = HashMap::with_hasher(*self.map.hasher());
        self.free = Vec::new();
        self.newest = NONE;
        self.oldest = NONE;
        self.stats = CacheStats::default();
        self.rasterizer = Rasterizer::new();
        drop(entries);
    }

    fn insert(&mut self, key: Key, glyph: Option<(i32, i32, T)>, cost: usize) {
        self.evict_to(self.budget - cost);
        if self.free.is_empty() && self.entries.len() >= MAX_SLOTS {
            let _image = self.evict_oldest();
        }
        let entry = Entry {
            key,
            glyph,
            cost,
            newer: NONE,
            older: NONE,
        };
        let slot = match self.free.pop() {
            Some(slot) => {
                self.entries[slot as usize] = entry;
                slot
            }
            None => {
                // Below MAX_SLOTS, so it fits and is not NONE.
                let slot = self.entries.len() as u32;
                self.entries.push(entry);
                slot
            }
        };
        self.map.insert(key, slot);
        self.link_newest(slot);
        self.stats.entries += 1;
        self.stats.bytes += cost;
    }

    /// Drops the least recently used entries until the cache takes at most `bytes`.
    fn evict_to(&mut self, bytes: usize) {
        while self.stats.bytes > bytes && self.oldest != NONE {
            // Dropped at the end of each pass, with the cache consistent again.
            let _image = self.evict_oldest();
        }
    }

    /// Takes the least recently used entry out, and hands back its image for the caller to
    /// drop once the cache is consistent. The cache must not be empty.
    fn evict_oldest(&mut self) -> Option<(i32, i32, T)> {
        let slot = self.oldest;
        self.unlink(slot);
        let entry = &mut self.entries[slot as usize];
        let (key, cost, image) = (entry.key, entry.cost, entry.glyph.take());
        self.map.remove(&key);
        self.free.push(slot);
        self.stats.entries -= 1;
        self.stats.bytes -= cost;
        self.stats.evictions += 1;
        image
    }

    fn touch(&mut self, slot: u32) {
        if self.newest != slot {
            self.unlink(slot);
            self.link_newest(slot);
        }
    }

    fn unlink(&mut self, slot: u32) {
        let (newer, older) = {
            let e = &self.entries[slot as usize];
            (e.newer, e.older)
        };
        match newer {
            NONE => self.newest = older,
            n => self.entries[n as usize].older = older,
        }
        match older {
            NONE => self.oldest = newer,
            o => self.entries[o as usize].newer = newer,
        }
    }

    fn link_newest(&mut self, slot: u32) {
        let old_newest = self.newest;
        {
            let e = &mut self.entries[slot as usize];
            e.newer = NONE;
            e.older = old_newest;
        }
        match old_newest {
            NONE => self.oldest = slot,
            n => self.entries[n as usize].newer = slot,
        }
        self.newest = slot;
    }
}

impl<T: Clone> Default for GlyphCache<T> {
    /// An empty cache with a budget of [`DEFAULT_BUDGET`].
    fn default() -> Self {
        Self::new(DEFAULT_BUDGET)
    }
}

// The images are left out: they may not be Debug, and there can be thousands.
impl<T> fmt::Debug for GlyphCache<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlyphCache")
            .field("budget", &self.budget)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}
