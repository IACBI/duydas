//! Variable fonts, at their default instance and others.

use super::*;

fn fvar(axes: &[(&[u8; 4], f32, f32, f32)]) -> Vec<u8> {
    let count = axes.len() as u16;
    let mut out = u16s(&[1, 0, 16, 2, count, 20, 0, 4 + 4 * count]);
    for (tag, min, default, max) in axes {
        out.extend(*tag);
        for v in [min, default, max] {
            out.extend(((v * 65536.0) as i32).to_be_bytes());
        }
        out.extend([0; 4]);
    }
    out
}

fn f2dot14s(values: &[f32]) -> Vec<u8> {
    words(
        &values
            .iter()
            .map(|v| (v * 16384.0) as i16)
            .collect::<Vec<_>>(),
    )
}

/// Where a font's one axis is for deltas to apply in full, and the region around it for an
/// intermediate tuple.
struct Tuple<'a> {
    peak: f32,
    region: Option<(f32, f32)>,
    /// No points stand for all.
    points: &'a [u8],
    deltas: &'a [(i16, i16)],
}

/// A glyph's variation data.
fn tuples(list: &[Tuple<'_>]) -> Vec<u8> {
    let (mut headers, mut body) = (Vec::new(), Vec::new());
    for t in list {
        let mut data = vec![t.points.len() as u8];
        if let Some(last) = t.points.len().checked_sub(1) {
            data.push(last as u8);
            let mut previous = 0;
            for &p in t.points {
                data.push(p - previous);
                previous = p;
            }
        }
        for axis in [|d: &(i16, i16)| d.0, |d: &(i16, i16)| d.1] {
            data.push(0x40 | (t.deltas.len() - 1) as u8);
            data.extend(words(&t.deltas.iter().map(axis).collect::<Vec<_>>()));
        }
        let intermediate = if t.region.is_some() { 0x4000 } else { 0 };
        headers.extend(u16s(&[data.len() as u16, 0xA000 | intermediate]));
        headers.extend(f2dot14s(&[t.peak]));
        if let Some((start, end)) = t.region {
            headers.extend(f2dot14s(&[start, end]));
        }
        body.extend(data);
    }
    let start = 4 + headers.len() as u16;
    [u16s(&[list.len() as u16, start]), headers, body].concat()
}

fn gvar(glyphs: &[Vec<u8>]) -> Vec<u8> {
    let array = 20 + 4 * (glyphs.len() + 1);
    let mut out = u16s(&[1, 0, 1, 0]);
    out.extend(u32s(&[0]));
    out.extend(u16s(&[glyphs.len() as u16, 1]));
    out.extend(u32s(&[array as u32]));
    let mut end = 0;
    out.extend(u32s(&[end]));
    for g in glyphs {
        end += g.len() as u32;
        out.extend(u32s(&[end]));
    }
    out.extend(glyphs.concat());
    out
}

const WEIGHT: (&[u8; 4], f32, f32, f32) = (b"wght", 100.0, 400.0, 900.0);

/// 0 empty; 1 a square, larger when bold and moved when thin; 2 two of it, further apart when
/// bold; 3 a box some of whose points the font says nothing of; 4 a square that is larger only
/// around weight 650.
fn font_with(extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let all = |peak, region, deltas| Tuple {
        peak,
        region,
        points: &[],
        deltas,
    };
    let larger: &[(i16, i16)] = &[
        (0, 0),
        (0, 100),
        (100, 100),
        (100, 0),
        (0, 0),
        (100, 0),
        (0, 0),
        (0, 0),
    ];
    let variations = gvar(&[
        Vec::new(),
        tuples(&[
            all(1.0, None, larger),
            Tuple {
                peak: -1.0,
                region: None,
                points: &[2],
                deltas: &[(-100, -100)],
            },
        ]),
        tuples(&[Tuple {
            peak: 1.0,
            region: None,
            points: &[1, 3],
            deltas: &[(100, 0), (200, 0)],
        }]),
        tuples(&[Tuple {
            peak: 1.0,
            region: None,
            points: &[0, 2],
            deltas: &[(0, 0), (100, 0)],
        }]),
        tuples(&[all(0.5, Some((0.25, 0.75)), larger)]),
    ]);
    let glyphs = [
        Vec::new(),
        simple_glyph(&[SQUARE]),
        composite_glyph(&[(3, 1, words(&[0, 0])), (3, 1, words(&[600, 0]))]),
        simple_glyph(&[&[
            (0, 0, true),
            (100, 0, true),
            (200, 0, true),
            (200, 300, true),
            (0, 300, true),
        ]]),
        simple_glyph(&[SQUARE]),
    ];
    let mut tables = vec![(b"fvar", fvar(&[WEIGHT])), (b"gvar", variations)];
    tables.extend(extra.iter().cloned());
    let metrics = [(300, 0), (600, 0), (1200, 0), (300, 0), (600, 0)];
    tt_font(&glyphs, &metrics, &tables)
}

pub(super) fn font() -> Vec<u8> {
    font_with(&[])
}

fn weight(font: &Font, weight: f32) -> Font {
    font.with_variations(&[(*b"wght", weight)])
}

fn square(x: f32, y: f32, size: f32) -> Vec<Cmd> {
    vec![
        M(x, y),
        L(x, y + size),
        L(x + size, y + size),
        L(x + size, y),
        Z,
    ]
}

#[test]
fn axes_and_instances() {
    let font = parse(font());
    assert!(font.is_variable());
    let [axis] = font.axes() else {
        panic!("one axis");
    };
    assert_eq!(
        (&axis.tag, axis.min, axis.default, axis.max),
        (b"wght", 100.0, 400.0, 900.0)
    );
    let bold = weight(&font, 700.0);
    assert_ne!(bold.id(), font.id());
    assert_eq!(bold.style().weight, 700);
    assert_eq!(weight(&font, 5000.0).style().weight, 900);
    // Back at the default, or with only axes it lacks, it draws as the font does.
    assert_eq!(outline(&weight(&bold, 400.0), 1), outline(&font, 1));
    assert_eq!(font.with_variations(&[(*b"opsz", 9.0)]).id(), font.id());
    assert_eq!(weight(&font, f32::NAN).id(), font.id());
    assert_eq!(weight(&font, 400.0).id(), font.id());
}

#[test]
fn points_move_with_the_axis() {
    let font = parse(font());
    for (w, expected) in [
        (400.0, square(0.0, 0.0, 500.0)),
        (650.0, square(0.0, 0.0, 550.0)),
        (900.0, square(0.0, 0.0, 600.0)),
        // Only one point has a delta: the contour moves with it.
        (100.0, square(-100.0, -100.0, 500.0)),
        (250.0, square(-50.0, -50.0, 500.0)),
    ] {
        assert_eq!(outline(&weight(&font, w), 1), Ok(expected), "{w}");
    }
    assert_eq!(
        font.advance(GlyphId(1)),
        Some(600),
        "the default instance is as it was"
    );
    assert_eq!(weight(&font, 900.0).advance(GlyphId(1)), Some(700));
    assert_eq!(weight(&font, 650.0).advance(GlyphId(1)), Some(650));
}

#[test]
fn components_move_with_the_axis() {
    let bold = weight(&parse(font()), 900.0);
    assert_eq!(
        outline(&bold, 2),
        Ok([square(0.0, 0.0, 600.0), square(700.0, 0.0, 600.0)].concat())
    );
    assert_eq!(bold.advance(GlyphId(2)), Some(1400));
}

#[test]
fn points_without_deltas_follow_their_neighbours() {
    assert_eq!(
        outline(&weight(&parse(font()), 900.0), 3),
        Ok(vec![
            M(0.0, 0.0),
            L(150.0, 0.0),
            L(300.0, 0.0),
            L(300.0, 300.0),
            L(0.0, 300.0),
            Z
        ])
    );
}

#[test]
fn intermediate_regions_rise_and_fall() {
    let font = parse(font());
    for (w, size) in [
        (525.0, 500.0),
        (587.5, 550.0),
        (650.0, 600.0),
        (712.5, 550.0),
        (900.0, 500.0),
        (100.0, 500.0),
    ] {
        assert_eq!(
            outline(&weight(&font, w), 4),
            Ok(square(0.0, 0.0, size)),
            "{w}"
        );
    }
}

#[test]
fn avar_bends_the_axis() {
    let map = [(-1.0, -1.0), (0.0, 0.0), (0.5, 0.25), (1.0, 1.0)];
    let pairs: Vec<f32> = map.iter().flat_map(|&(a, b)| [a, b]).collect();
    let avar = [u16s(&[1, 0, 0, 1, 4]), f2dot14s(&pairs)].concat();
    let font = parse(font_with(&[(b"avar", avar)]));
    for (w, size) in [(525.0, 512.5), (650.0, 525.0), (900.0, 600.0)] {
        assert_eq!(
            outline(&weight(&font, w), 1),
            Ok(square(0.0, 0.0, size)),
            "{w}"
        );
    }
}

/// An item variation store whose only region is the bold end of the axis.
fn store(deltas: &[i16]) -> Vec<u8> {
    let mut out = u16s(&[1]);
    out.extend(u32s(&[12]));
    out.extend(u16s(&[1]));
    out.extend(u32s(&[22]));
    out.extend(u16s(&[1, 1]));
    out.extend(f2dot14s(&[0.0, 1.0, 1.0]));
    out.extend(u16s(&[deltas.len() as u16, 1, 1, 0]));
    out.extend(words(deltas));
    out
}

#[test]
fn hvar_changes_advances() {
    let store = store(&[40, -700]);
    let mut hvar = u16s(&[1, 0]);
    hvar.extend(u32s(&[20, 20 + store.len() as u32, 0, 0]));
    hvar.extend(store);
    // One byte each, one bit of it the inner index.
    hvar.extend([0, 0, 0, 2, 1, 0]);
    let font = parse(font_with(&[(b"HVAR", hvar)]));
    let bold = weight(&font, 900.0);
    let advances: Vec<_> = (0..4).map(|g| bold.advance(GlyphId(g))).collect();
    // Glyphs past the map's end share its last entry, and no advance is below zero.
    assert_eq!(advances, [Some(0), Some(640), Some(1240), Some(340)]);
    assert_eq!(weight(&font, 650.0).advance(GlyphId(1)), Some(620));
    assert_eq!(weight(&font, 100.0).advance(GlyphId(1)), Some(600));
}

#[test]
fn shared_points_and_tuples() {
    // Two glyphs, the first without data; offsets are halved. Shared tuple 0 is the bold end.
    let mut table = u16s(&[1, 0, 1, 1]);
    table.extend(u32s(&[26]));
    table.extend(u16s(&[2, 0]));
    table.extend(u32s(&[28]));
    table.extend(u16s(&[0, 0, 8]));
    table.extend(f2dot14s(&[1.0]));
    // One tuple and the shared points 1 and 2, then deltas: bytes across, a run of zeros down.
    table.extend(u16s(&[0x8001, 8, 4, 0]));
    table.extend([2, 1, 1, 1]);
    table.extend([0x01, 7, 0xFB, 0x81]);
    let gvar = variations::Gvar {
        table: &table,
        coords: &[16384],
    };
    let at = [(0.0, 0.0), (10.0, 0.0), (20.0, 0.0)];
    let still = vec![(0.0, 0.0); 3];
    let deltas = |glyph, budget: u32| gvar.deltas(glyph, &at, &[], &mut budget.clone());
    // The shared points, the tuple, and each point of the glyph and of the tuple's.
    let cost = 2 + 1 + 3 + 2;
    assert_eq!(
        deltas(1, cost),
        Ok(vec![(0.0, 0.0), (7.0, 0.0), (-5.0, 0.0)])
    );
    assert_eq!(deltas(1, cost - 1), Err(FontError::TooLarge));
    assert_eq!(deltas(0, 0), Ok(still.clone()));
    assert_eq!(deltas(9, 0), Ok(still), "past the last glyph");
}

#[test]
fn deltas_that_do_not_apply_cost_too() {
    let bold = Tuple {
        peak: 1.0,
        region: None,
        points: &[],
        deltas: &[(1, 1); 4],
    };
    let table = gvar(&[tuples(&[bold])]);
    let thin = variations::Gvar {
        table: &table,
        coords: &[-16384],
    };
    let deltas = |budget: u32| thin.deltas(0, &[(0.0, 0.0); 4], &[], &mut budget.clone());
    assert_eq!(deltas(1), Ok(vec![(0.0, 0.0); 4]));
    assert_eq!(deltas(0), Err(FontError::TooLarge));
}

#[test]
fn stores_may_lack_data() {
    // The first data's offset is null, and read as an offset it would lead to a delta of 16.
    let mut table = u16s(&[1]);
    table.extend(u32s(&[0x0001_0003]));
    table.extend(u16s(&[2]));
    table.extend(u32s(&[0, 16]));
    table.resize(0x0001_0003, 0);
    table.extend(u16s(&[1, 3]));
    for _ in 0..3 {
        table.extend(f2dot14s(&[0.0, 1.0, 1.0]));
    }
    let store = variations::Store {
        table: &table,
        coords: &[16384],
    };
    assert_eq!(store.delta(0, 0), 0.0);
    assert_eq!(store.scalars(0), None);
}

#[test]
fn stores_are_read_within_limits() {
    // One delta set of `regions` deltas of 1, all for a region that always applies.
    let delta = |axes: u16, regions: u16| {
        let mut table = u16s(&[1]);
        table.extend(u32s(&[12]));
        table.extend(u16s(&[1]));
        let data = 16 + 6 * u32::from(axes);
        table.extend(u32s(&[data]));
        table.extend(u16s(&[axes, 1]));
        table.resize(data as usize, 0);
        table.extend(u16s(&[1, 0, regions]));
        table.resize(table.len() + 2 * usize::from(regions), 0);
        table.resize(table.len() + usize::from(regions), 1);
        let coords = [16384];
        let store = variations::Store {
            table: &table,
            coords: &coords,
        };
        store.delta(0, 0)
    };
    assert_eq!(delta(64, 4096), 4096.0);
    assert_eq!(delta(65, 1), 0.0);
    assert_eq!(delta(1, 4097), 0.0);
    assert_eq!(delta(u16::MAX, u16::MAX), 0.0);
}

/// CFF2's INDEX has a wider count.
fn index2(items: &[Vec<u8>]) -> Vec<u8> {
    [vec![0, 0], index(items)].concat()
}

/// A CFF2 font. Glyphs: 0 empty; 1 a square, larger when bold; 2 the same through a subroutine;
/// 3 two operands blended at once; 4 ends with endchar, which CFF2 has not.
pub(super) fn cff2_font() -> Vec<u8> {
    cff2_font_with(&Cff2::default())
}

/// What a CFF2 font has besides.
struct Cff2 {
    /// Operators in the top DICT and the font DICT.
    top: Vec<u8>,
    font_dict: Vec<u8>,
    fd_select: Option<Vec<u8>>,
    store: Vec<u8>,
    /// A glyph 5.
    glyph: Vec<u8>,
}

impl Default for Cff2 {
    fn default() -> Self {
        Self {
            top: Vec::new(),
            font_dict: Vec::new(),
            fd_select: None,
            store: store(&[0]),
            glyph: Vec::new(),
        }
    }
}

fn cff2_font_with(extra: &Cff2) -> Vec<u8> {
    const BLEND: &[u8] = &[16];
    const CALLGSUBR: &[u8] = &[29];
    let side = |length: i32, delta: i32, operator: u8| {
        [op(&[length, delta, 1], BLEND), vec![operator]].concat()
    };
    let sides = [side(500, 100, 7), side(500, 100, 6), side(-500, -100, 7)].concat();
    let start = op(&[0, 0], &[21]);
    let charstrings = [
        Vec::new(),
        [start.clone(), sides.clone()].concat(),
        [start.clone(), op(&[-107], CALLGSUBR)].concat(),
        [
            start.clone(),
            op(&[10, 20, 1, 2, 2], BLEND),
            vec![5],
            op(&[0, 30], &[5]),
        ]
        .concat(),
        [start, ENDCHAR.to_vec()].concat(),
        extra.glyph.clone(),
    ];
    let globals = index2(&[sides]);
    let cs = index2(&charstrings);
    // vsindex 0
    let private = op(&[0], &[22]);
    let store = &extra.store;
    let select = extra.fd_select.clone();
    let top_len = 19 + extra.top.len() + select.as_ref().map_or(0, |_| 7);
    let cs_at = 5 + top_len + globals.len();
    let private_at = cs_at + cs.len();
    let store_at = private_at + private.len();
    let select_at = store_at + 2 + store.len();
    let fonts_at = select_at + select.as_ref().map_or(0, Vec::len);
    let top = [
        extra.top.clone(),
        select
            .as_ref()
            .map_or(Vec::new(), |_| [int5(select_at), vec![12, 37]].concat()),
        int5(cs_at),
        vec![17],
        int5(store_at),
        vec![24],
        int5(fonts_at),
        vec![12, 36],
    ]
    .concat();
    assert_eq!(top.len(), top_len);
    let font_dict = [
        extra.font_dict.clone(),
        int5(private.len()),
        int5(private_at),
        vec![18],
    ]
    .concat();
    let cff2 = [
        vec![2, 0, 5, 0, top_len as u8],
        top,
        globals,
        cs,
        private,
        u16s(&[store.len() as u16]),
        store.clone(),
        select.unwrap_or_default(),
        index2(&[font_dict]),
    ]
    .concat();
    let glyphs = charstrings.len();
    sfnt(
        b"OTTO",
        &[
            (b"CFF2", cff2),
            (b"cmap", glyf_cmap()),
            (b"fvar", fvar(&[WEIGHT])),
            (b"head", head(1000, false)),
            (b"hhea", hhea(800, -200, 0, 1)),
            (b"hmtx", hmtx(&[500], glyphs)),
            (b"maxp", maxp(glyphs as u16)),
        ],
    )
}

#[test]
fn cff2_operands_blend() {
    let font = parse(cff2_font());
    for (w, size) in [
        (400.0, 500.0),
        (650.0, 550.0),
        (900.0, 600.0),
        (100.0, 500.0),
    ] {
        let font = weight(&font, w);
        assert_eq!(outline(&font, 0), Ok(vec![]));
        assert_eq!(outline(&font, 1), Ok(square(0.0, 0.0, size)), "{w}");
        assert_eq!(outline(&font, 2), Ok(square(0.0, 0.0, size)), "{w}");
    }
    let bold = weight(&font, 900.0);
    assert_eq!(
        outline(&bold, 3),
        Ok(vec![M(0.0, 0.0), L(11.0, 22.0), L(11.0, 52.0), Z])
    );
    assert_eq!(outline(&bold, 4), Err(FontError::Malformed("CFF")));
    assert_eq!(bold.advance(GlyphId(1)), Some(500), "without HVAR");
}

#[test]
fn cff2_dicts() {
    let plain = outline(&parse(cff2_font()), 1);
    assert!(plain.is_ok());
    // maxstack, which early fonts have.
    let maxstack = Cff2 {
        top: op(&[193], &[25]),
        ..Cff2::default()
    };
    assert_eq!(outline(&parse(cff2_font_with(&maxstack)), 1), plain);
    // Only the top DICT may have a FontMatrix.
    let matrix = Cff2 {
        font_dict: op(&[1, 0, 0, 1, 0, 0], &[12, 7]),
        ..Cff2::default()
    };
    assert_eq!(outline(&parse(cff2_font_with(&matrix)), 1), plain);
    // FDSelect format 4: glyph 3 on is in a font DICT the font has not.
    let mut ranges = vec![4];
    ranges.extend(u32s(&[2]));
    for (first, fd) in [(0, 0), (3, 7)] {
        ranges.extend(u32s(&[first]));
        ranges.extend(u16s(&[fd]));
    }
    ranges.extend(u32s(&[6]));
    let select = Cff2 {
        fd_select: Some(ranges),
        ..Cff2::default()
    };
    let font = parse(cff2_font_with(&select));
    assert_eq!(outline(&font, 1), plain);
    assert!(outline(&font, 2).is_ok());
    assert_eq!(outline(&font, 3), Err(FontError::Malformed("CFF")));
}

#[test]
fn cff2_blending_is_limited() {
    // 500 regions to look up, after each vsindex.
    let mut store = u16s(&[1]);
    store.extend(u32s(&[12]));
    store.extend(u16s(&[1]));
    store.extend(u32s(&[22]));
    store.extend(u16s(&[1, 1]));
    store.extend(f2dot14s(&[0.0, 1.0, 1.0]));
    store.extend(u16s(&[0, 0, 500]));
    store.extend([0; 1000]);
    let font = |times| {
        let glyph = [op(&[0], &[15]), op(&[0], &[16])].concat().repeat(times);
        parse(cff2_font_with(&Cff2 {
            store: store.clone(),
            glyph,
            ..Cff2::default()
        }))
    };
    assert_eq!(outline(&font(2000), 5), Ok(vec![]));
    assert_eq!(outline(&font(2100), 5), Err(FontError::TooLarge));
}
