//! Glyph cache timings: the glyphs of a screen of chat messages looked up in an empty cache,
//! then again from the cache, and over a budget too small for the screen. Only the lookups are
//! timed: shaping, layout and drawing are not.
//!
//! ```text
//! cargo run --release -p duydas-text --example cache_bench -- [FONT[:INDEX] ...]
//! ```
//!
//! Without fonts it uses Segoe UI, Yu Gothic and, if Acrobat is installed, Minion Pro (CFF).
//! The four sample messages are laid out in turn at 15 px in a 640 px column, 50 of them
//! stacked down the screen, then again at 2× scale.

#![allow(clippy::print_stdout, reason = "benchmark output")]

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use duydas_text::font::{Font, GlyphId, GlyphImage};
use duydas_text::glyph_cache::GlyphCache;
use duydas_text::layout::{Align, ShapedText, TextOptions};

const SIZE: f32 = 15.0;
const MESSAGES_ON_SCREEN: usize = 50;

/// Chat messages: Turkish with its dotted and dotless i, Japanese with kana and kanji, English
/// with ligature and kerning pairs, and decomposed marks.
const MESSAGES: [(&str, &str); 4] = [
    (
        "tr",
        "Şişli'de ılık bir gün; İzmir'e yarın gidiyoruz, ğüşiöç ĞÜŞİÖÇ. Saat 14:30'da buluşalım mı?",
    ),
    (
        "ja",
        "明日の会議は午後三時からです。資料を確認しておいてください！よろしくお願いします。",
    ),
    (
        "en",
        "Office affinity: AVATAR, Tokyo, \"quoted\" — fine, 1/2 off; the quick brown fox jumps.",
    ),
    (
        "tr",
        "Cafe\u{301} au lait, n\u{303}, Ğ (G\u{306}), I\u{307}stanbul: decomposed marks everywhere.",
    ),
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut specs: Vec<String> = std::env::args().skip(1).collect();
    if specs.is_empty() {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_owned()) + r"\Fonts\";
        specs = vec![format!("{dir}segoeui.ttf"), format!("{dir}YuGothM.ttc:0")];
        let minion = r"C:\Program Files\Adobe\Acrobat DC\Resource\Font\MinionPro-Regular.otf";
        if std::path::Path::new(minion).exists() {
            specs.push(minion.to_owned());
        }
    }
    let mut fonts = Vec::new();
    for spec in &specs {
        let (path, index) = match spec.rsplit_once(':') {
            Some((p, i)) if !i.is_empty() && i.chars().all(|c| c.is_ascii_digit()) => {
                (p, i.parse()?)
            }
            _ => (spec.as_str(), 0),
        };
        let data: Arc<[u8]> = std::fs::read(path)?.into();
        fonts.push(Font::from_data(data, index)?);
    }

    let refs: Vec<&Font> = fonts.iter().collect();
    for scale in [1.0, 2.0] {
        bench(&refs, scale);
    }
    Ok(())
}

/// Lays out a screen of messages at `scale` and draws it through the cache.
fn bench(refs: &[&Font], scale: f32) {
    let size = SIZE * scale;
    let options = TextOptions {
        size,
        ..TextOptions::default()
    };
    // Every glyph of the screen as (font, glyph, pen x, pen y).
    let mut screen: Vec<(usize, GlyphId, f32, f32)> = Vec::new();
    let mut top = 0.0;
    for i in 0..MESSAGES_ON_SCREEN {
        let text = MESSAGES[i % MESSAGES.len()].1;
        let layout =
            ShapedText::new(text, refs, &options).layout(Some(640.0 * scale), Align::Start);
        // Avatars and names push the text off whole pixels.
        let left = 52.3 * scale;
        for glyph in layout.glyphs() {
            screen.push((glyph.font, glyph.glyph, left + glyph.x, top + glyph.y));
        }
        top += layout.height() + 9.5 * scale;
    }
    let draw = |cache: &mut GlyphCache<Arc<GlyphImage>>| {
        let mut drawn = 0usize;
        for &(font, glyph, x, y) in &screen {
            if let Some(glyph) = cache.get(refs[font], glyph, size, x, y, Arc::new) {
                drawn += black_box(glyph).image.data.len();
            }
        }
        drawn
    };

    let mut cache = GlyphCache::default();
    draw(&mut cache);
    let stats = cache.stats();
    println!(
        "{scale}× ({size} px): {} glyphs on screen, {} distinct, {} KB cached",
        screen.len(),
        stats.entries,
        stats.bytes / 1024
    );
    let (cold, _) = time(|| draw(&mut GlyphCache::default()));
    println!(
        "  empty cache {:>8.1} µs/screen  {:>6.0} ns/glyph",
        cold * 1e6,
        cold * 1e9 / screen.len() as f64
    );
    let (warm, _) = time(|| draw(&mut cache));
    println!(
        "  from cache  {:>8.1} µs/screen  {:>6.1} ns/glyph",
        warm * 1e6,
        warm * 1e9 / screen.len() as f64
    );
    // Drawing the screen in the same order over a budget of half of it misses often.
    let mut small = GlyphCache::new(stats.bytes / 2);
    draw(&mut small);
    let (thrash, _) = time(|| draw(&mut small));
    let hits = small.stats().hits as f64 / (small.stats().hits + small.stats().misses) as f64;
    println!(
        "  half budget {:>8.1} µs/screen  ({:.0}% hits)",
        thrash * 1e6,
        hits * 100.0
    );
}

/// The median time of one call over enough calls for a stable reading, and its result.
fn time<R>(mut f: impl FnMut() -> R) -> (f64, R) {
    let mut samples = Vec::new();
    let result = f();
    for _ in 0..31 {
        let start = Instant::now();
        let mut calls = 0u32;
        while start.elapsed().as_micros() < 2000 {
            black_box(f());
            calls += 1;
        }
        samples.push(start.elapsed().as_secs_f64() / f64::from(calls));
    }
    samples.sort_by(f64::total_cmp);
    (samples[samples.len() / 2], result)
}
