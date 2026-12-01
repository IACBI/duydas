# 0030. Glyph cache

- Status: Accepted
- Date: 2026-12-01

## Context

ADR 0026 rasterizes a glyph in 3–16 µs at 12–48 px. A screen of chat draws thousands of glyphs, but only a few hundred distinct ones, so rasterizing on every frame would waste nearly all of that time. The renderer (ADR 0024) also tells draws apart by the identity of their mask: a glyph rasterized again is a new mask, and its tile would be repainted every frame even when nothing changed.

The cache has to:

- answer a lookup in constant time, in a few tens of nanoseconds, since a frame makes one per glyph;
- keep its memory within a budget, however much text goes past;
- not slow down on text crafted to make its keys collide;
- keep `duydas-text` free of a dependency on `duydas-render`;
- have no dependencies and no `unsafe`.

## Decision

- **`duydas_text::glyph_cache::GlyphCache<T>`.**
  - `get(font, glyph, size, x, y, make)` takes a glyph and the pen position it is drawn at, and returns a `CachedGlyph { x, y, image }`: the image and the pixel of its top-left corner.
  - On a miss it rasterizes the glyph and calls `make` with the `GlyphImage`. `make` turns it into what the renderer draws, such as an `Arc<Mask>` from `Mask::new(width, height, data)`. Later hits hand out clones of that while the glyph stays cached. So a glyph drawn again with the same position, color and clip gives the renderer the same draw as before, and its tiles are left alone, where a new mask would count as damage.
  - `T` is up to the caller, so the text crate does not depend on the renderer. It should be a cheap handle such as `Arc`, since each hit clones it.
  - `make` must give the same result for the same image, since a hit returns what it gave before. To change how images are made, `clear` the cache.
- **Keys.** A glyph is cached per font id, glyph id, size (its exact bits) and quarter-pixel horizontal position.
  - The pen's x is rounded to the nearest quarter pixel, and the glyph is rasterized at that offset. It lands at most 1/8 px from where layout put it, and while its entries stay cached, a glyph is rasterized at most four times per size.
  - The pen's y is rounded to a whole pixel, so the glyphs of a line share one baseline. Text is horizontal; vertical text would need vertical positions instead.
  - A pen 2^31 px or more from the origin on either axis gives nothing, even where the glyph's corner would fit, and so does an image whose corner would fall outside `i32`. Below that, the quarter count is exact, and the corner is placed exactly or not at all, never clamped onto the screen.
  - Font ids come from a process-wide counter and are never reused, so a font that is dropped and replaced cannot hit the old font's glyphs. Its entries are evicted in time.
- **What draws nothing is cached too.** A glyph with no ink, such as a space, is kept as an entry with no image. So is a glyph that fails to rasterize (a broken outline, or one over the rasterizer's limits): while its entry stays, it fails once, not on every frame. `stats().failures` counts them.
- **A memory budget, least recently used out first.**
  - Each entry counts its coverage bytes, which are allocated to the exact size, plus 64 bytes for its key, links and slot in the map. What `make` returns is not counted on top: for a handle to the coverage, such as an `Arc<Mask>`, that is the same memory. The default budget is 8 MiB; `set_budget` changes it and evicts at once.
  - A glyph larger than the whole budget is rasterized each time it is asked for and never kept, so one huge glyph cannot empty the cache.
  - The rasterizer keeps its buffers between glyphs, outside the budget. After a glyph that leaves them holding more than 256 KiB, the cache starts a new rasterizer, so between glyphs they hold at most that. The buffers are measured, not the image: a bar 16 px wide and 4,000 tall has only 64,000 pixels but needs 281 KiB of them. `clear` lets go of all memory.
  - An evicted image may live on in a scene that still holds a clone; it is freed when the scene lets go of it.
- **Constant time.** Entries live in a slab (`Vec`) and point at each other by `u32` index in a doubly linked list in order of use. A free list reuses slots. A hit moves its entry to the front, and eviction takes from the back. A `HashMap` maps keys to slots. A lookup takes expected constant time. An insertion takes amortized constant time apart from the entries it evicts (each is evicted once), and a miss adds the rasterizing and `make`. At 2^32 − 1 entries, the oldest makes room whatever the budget.
- **Panics leave the cache working.** An evicted or cleared image is dropped only once the cache is consistent again, and a smaller budget takes effect only once the cache fits it. If `T`'s destructor panics and the panic is caught, the cache can still be used, within its budget.
- **An in-house seeded hasher.**
  - The key is packed into one `u128`. The font's half is mixed with one folded multiplication (the core of foldhash) and XORed into the other half with a seed. The SplitMix64 finalizer then spreads every bit over the hash.
  - The seed comes from the standard library's random keys, so which bucket a key lands in depends on a secret. The finalizer is a bijection, so keys of one font never share a hash. Unlike SipHash, this is not a keyed hash with a proof behind it: resistance to text chosen to fill buckets is argued, not proven. One font at one size has at most 2^18 keys, which bounds the damage.
  - It halves the time of a hit: 34.8–38.4 ns with the standard library's SipHash and 18.0–20.7 ns with this hasher, over three interleaved runs of the benchmark below with the hasher swapped.
- **One cache per drawing thread.** `get` takes `&mut self`; nothing is shared or locked.
- **Not done yet:**
  - an atlas: the CPU renderer draws each mask on its own, and ADR 0024 found no need for a GPU path;
  - keys for variable font instances, synthetic bold or oblique, and color glyphs (`COLR`), which the stack does not support yet. Each will have to join the key when it lands;
  - hinting, which ADR 0026 left out, and LCD (subpixel RGB) antialiasing;
  - sharing one cache between threads.

## Verification

- **Unit tests** on a hand-built font of squares:
  - a glyph is rasterized once, and pens in the same quarter pixel, or whole pixels apart, share its image;
  - pens round to quarter pixels and whole rows, negative ones included, and the image matches the rasterizer's at that offset;
  - glyphs without ink and glyphs that fail are cached as nothing, and `make` is not called for them;
  - sizes that are zero, negative, NaN or over `MAX_GLYPH_SIZE`, and pens that are not finite or 2^31 px away, give nothing. A corner lands exactly on `i32::MIN` and on `i32::MAX`, and one pixel past either gives nothing;
  - the least recently used glyph is evicted first, a glyph larger than the budget is not kept, a smaller budget evicts the right glyph at once, and `clear` empties the cache;
  - a full slab evicts its oldest entry (tests run with 8 slots), and with a budget of exactly the slots, the budget alone makes room;
  - a destructor that panics, during eviction and during `clear`, leaves a cache that still works, and a shrink it interrupts keeps the old budget;
  - a 2,048 px square and the 16 × 4,000 px bar leave the rasterizer holding at most 256 KiB, and `clear` lets go of it all;
  - fonts and sizes are kept apart;
  - 5,000 random lookups over a budget of half the glyphs match a plain list kept in recency order, in hits, entries and bytes;
  - every glyph of a font at every step spreads over the table's bucket bits and tag bits (the top seven of a pointer-sized hash), under three fixed seeds (zero, all ones, and one that cancels the font id) and five random ones.
- **The tests catch real bugs.** Each fix was undone in turn, and a test failed every time:
  - a hit that does not move its entry to the front;
  - the hash with only the folded multiplication, which fails the spread test on every run and, under the seed that cancels the font id, puts every key in one bucket;
  - the fixes from the review (see Review).
- **The `paragraph` example** now draws through the cache. Its PNG is byte-for-byte the same as when it called the rasterizer directly; 394 lookups took 194 rasterizations.
- **Performance.** `cargo run --release -p duydas-text --example cache_bench` lays out the four sample messages (Turkish, Japanese and English) in turn, 50 of them, in a 640 px column over Segoe UI, Yu Gothic and Minion Pro. It then times looking up every glyph of that screen; shaping, layout and drawing are not timed. Over five runs on the development machine:
  - at 1× (15 px), the screen has 3,455 glyphs but only 164 distinct ones, which take 24 KB. With an empty cache the lookups take 0.66–0.70 ms (192–204 ns a glyph, nearly all of it rasterizing the misses), and from the cache 61–62 µs (17.6–18.0 ns a glyph);
  - at 2× (30 px), 165 distinct glyphs take 60 KB. With an empty cache the lookups take 0.86–0.92 ms, and from the cache 61–67 µs (17.8–19.3 ns a glyph);
  - with a budget of half the screen, looking up the screen again in the same order evicts what it needs next, as LRU does in a loop: 7.4–10.8 ms a screen with 40–41% hits. The budget has to hold the screen; the default holds over a hundred screens like this one at 2×.

  The four messages repeat, so the screen has few distinct glyphs; a screen of different text misses more. These runs were taken before the review's fixes. Afterwards, with the machine busier, four interleaved runs of the code before and after the fixes found the fixed code no slower.

  ADR 0026 estimated 7–19 ms for the first frame of a screen with 2,000 distinct glyphs. This screen has 164, and its glyphs took under 1 ms to prepare. Figures are in [performance.md](../performance.md).

## Review

The Codex CLI (`gpt-6.2-sol`, high reasoning effort, read-only) reviewed the change and reported 10 findings, none high. Each was checked against the code:

- **Medium, fixed:**
  - a destructor that panicked during eviction left an entry unlinked but still in the map and the counts, and one during `clear` could leave a stale index that made the next insertion panic. Images are now dropped after the bookkeeping;
  - the budget left out the rasterizer's buffers, which held 16 MiB after one 2,048 px glyph and survived `clear`;
  - placement clamped a far glyph's corner to `i32`, which could move it onto the screen in a scroll layer, and at 2^61 px the quarter count saturated to the wrong step. Such pens and corners now give nothing.
- **Low, fixed:**
  - at 2^32 − 1 entries, new keys were never cached; now the oldest makes room;
  - the hasher's fallback for raw bytes ignored trailing zeros (keys never use it);
  - the budget test passed whichever glyph was evicted, and the spread test read the tag bits of a 64-bit table on every target.
- **Low, fixed in the docs:** that `make` must give the same result for an image; that "rasterized at most four times" and "fails once" hold while an entry stays cached; that an insertion costs constant time apart from its evictions; that the renderer sees the same draw only at the same place and color; and that the benchmark times lookups, not frames.
- **Declined:** each hit for a renderer clones the `Arc` once in the cache and once in `Scene::draw_mask`. Avoiding that would mean changing the renderer's API or returning borrows that cannot cover a glyph too large to keep. The benchmark's 18 ns already includes one clone and drop.

It found no defect in the list, slab or accounting on ordinary inputs, no panic from any `f32`, glyph id or budget, and no family of colliding keys that works without the seed. It noted that bucket-level resistance is argued rather than verified, and the Decision now says so.

One of the new tests passed even with its fix undone: it hashed byte slices, whose length prefix alone told the inputs apart. It now calls `Hasher::write` directly.

A second pass reviewed the fixes and reported 10 more findings, all fixed:

- **Medium:**
  - the rasterizer's buffers were judged by the image's area, not their size: a 16 × 4,000 px bar passed the area limit with 281 KiB of buffers. The buffers are now measured;
  - a destructor panic during `set_budget` left the new budget set with the cache still over it. The budget now changes once the cache fits it.
- **Low:**
  - the scratch, slot-limit and placement tests missed cases: a failure reset that an earlier reset hid, a budget of exactly the slots, and corners exactly on the `i32` limits. All are now tested, and the area rule and the budget order were each put back to check that a test fails;
  - the `paragraph` example skipped glyphs that failed to rasterize, where it used to stop; it now fails with their count;
  - the docs on damage (position, color and clip all count), on what is constant time, on the benchmark's repeated messages, and on this byte-hash test were made precise, and `architecture.md` now notes the documented exceptions to matching HarfBuzz.

## Consequences

- **Step 4 is done:** text goes from Unicode segmentation through shaping, bidi and layout to cached glyph masks. What it still lacks is recorded in ADR 0026 to 0030: Arabic shaping, color glyphs, variable fonts and styled spans, among others.
- **Step 5:** the text widget keeps a `ShapedText` per message, lays it out at the widget's width, and draws its glyphs through one `GlyphCache<Arc<Mask>>` per window. A change of display scale changes the size, so the glyphs at the old size age out.
- Glyph ids are 16 bits and sizes exact, so a UI with a few fixed sizes keeps a small cache. Animated sizes (a zoom) would fill it with one-off sizes and should round the size or draw scaled.
