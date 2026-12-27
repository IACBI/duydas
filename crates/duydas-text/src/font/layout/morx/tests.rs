use super::super::Gdef;
use super::*;

fn words(values: &[u16]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn longs(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

/// Glyphs next to each other with their values.
fn trimmed(first: u16, values: &[u16]) -> Vec<u8> {
    words(&[&[8, first, values.len() as u16], values].concat())
}

/// Tables one after the other, with the place of each before them, which `before` bytes precede.
fn placed(before: usize, tables: &[Vec<u8>]) -> Vec<u8> {
    let mut at = before + 4 * tables.len();
    let mut places = Vec::new();
    for table in tables {
        places.push(at as u32);
        at += table.len();
    }
    [longs(&places), tables.concat()].concat()
}

/// A state machine: the classes from glyph 1 on, the entry for each state and class, the entries,
/// and what else belongs to it. Classes 0 to 3 are fixed, so the first free one is 4.
fn machine(classes: &[u16], states: &[&[u16]], entries: &[&[u16]], more: &[Vec<u8>]) -> Vec<u8> {
    let tables = [
        trimmed(1, classes),
        words(&states.concat()),
        words(&entries.concat()),
    ];
    let tables = [&tables[..], more].concat();
    let count = states[0].len() as u32;
    [longs(&[count]), placed(4, &tables)].concat()
}

fn subtable(coverage: u32, flags: u32, body: &[u8]) -> Vec<u8> {
    let head = longs(&[12 + body.len() as u32, coverage, flags]);
    [&head, body].concat()
}

fn chain(flags: u32, subtables: &[Vec<u8>]) -> Vec<u8> {
    // One feature, which nothing here asks for.
    let length = 28 + subtables.concat().len() as u32;
    let head = longs(&[flags, length, 1, subtables.len() as u32]);
    [head, words(&[1, 0]), longs(&[2, !0]), subtables.concat()].concat()
}

fn morx(chains: &[Vec<u8>]) -> Vec<u8> {
    [longs(&[0x0002_0000, chains.len() as u32]), chains.concat()].concat()
}

/// A table with only this in it.
pub(crate) fn only(coverage: u32, body: &[u8]) -> Vec<u8> {
    morx(&[chain(1, &[subtable(coverage, 1, body)])])
}

/// The glyphs with their clusters, and what is left to spend.
fn apply(table: &[u8], glyphs: &[u16], backward: bool) -> (Vec<(u16, usize)>, usize) {
    apply_within(&Limits::new(glyphs.len()), table, glyphs, backward)
}

fn apply_within(
    limits: &Limits,
    table: &[u8],
    glyphs: &[u16],
    backward: bool,
) -> (Vec<(u16, usize)>, usize) {
    apply_with(limits, table, glyphs, backward, false)
}

fn apply_with(
    limits: &Limits,
    table: &[u8],
    glyphs: &[u16],
    backward: bool,
    with_gpos: bool,
) -> (Vec<(u16, usize)>, usize) {
    let tables = Tables {
        gdef: Gdef::new(&[]),
        gsub: None,
        gpos: None,
        kern: None,
        morx: Some(table),
        num_glyphs: 100,
        cache: None,
    };
    let mut info: Vec<GlyphInfo> = (glyphs.iter().enumerate())
        .map(|(cluster, &glyph)| GlyphInfo {
            glyph,
            cluster,
            ..GlyphInfo::default()
        })
        .collect();
    transform(&tables, &mut info, limits, backward, with_gpos);
    let glyphs = info.iter().map(|info| (info.glyph, info.cluster)).collect();
    (glyphs, limits.left())
}

fn run(table: &[u8], glyphs: &[u16]) -> Vec<(u16, usize)> {
    apply(table, glyphs, false).0
}

fn glyphs(table: &[u8], glyphs: &[u16], backward: bool) -> Vec<u16> {
    let (glyphs, _) = apply(table, glyphs, backward);
    glyphs.into_iter().map(|(glyph, _)| glyph).collect()
}

#[test]
fn values_are_looked_up_in_six_ways() {
    // Glyphs 3 to 5 and 9 have 30 to 50 and 90; in the tables with one value for several, all of
    // the three have 30.
    let sorted = |format: u16, size: u16, units: &[u16]| {
        let count = units.len() as u16 * 2 / size;
        [words(&[format, size, count, 0, 0, 0]), words(units)].concat()
    };
    let end = 0xFFFF;
    let every: Vec<u16> = (0..11).map(|glyph| 10 * glyph).collect();
    let cases = [
        (0, [words(&[0]), words(&every)].concat()),
        (2, sorted(2, 6, &[5, 3, 30, 9, 9, 90, end, end, end])),
        (4, {
            let head = sorted(4, 6, &[5, 3, 30, 9, 9, 36, end, end, end]);
            [head, words(&[30, 40, 50, 90])].concat()
        }),
        (6, sorted(6, 4, &[3, 30, 4, 40, 5, 50, 9, 90, end, end])),
        (8, trimmed(3, &[30, 40, 50, 60, 70, 80, 90])),
        (10, words(&[10, 2, 3, 7, 30, 40, 50, 60, 70, 80, 90])),
        (10, {
            let bytes = vec![30, 40, 50, 60, 70, 80, 90];
            [words(&[10, 1, 3, 7]), bytes].concat()
        }),
    ];
    for (format, table) in cases {
        let look = |glyph| look_up(&table, 11, glyph);
        assert_eq!(look(3), Some(30), "{format}");
        let same = if format == 2 { [30, 30] } else { [40, 50] };
        assert_eq!([look(4), look(5)], same.map(Some), "{format}");
        assert_eq!(look(9), Some(90), "{format}");
        let is_there = matches!(format, 0 | 8 | 10);
        assert_eq!(look(6).is_some(), is_there, "{format}");
        assert_eq!(look(2).is_some(), format == 0, "{format}");
        assert_eq!(look(10).is_some(), format == 0, "{format}");
        assert_eq!([look(11), look(DELETED)], [None; 2], "{format}");
        // Of a table that is cut off, nothing is made up.
        for length in 0..table.len() {
            for glyph in 0..12 {
                let value = look_up(&table[..length], 11, glyph);
                assert!(value.is_none() || value == look(glyph), "{format}");
            }
        }
    }
    for wrong in [1, 3, 5, 7, 9, 11] {
        assert_eq!(look_up(&words(&[wrong, 6, 3, 30, 30, 30, 30]), 11, 3), None);
    }
    assert_eq!(look_up(&words(&[10, 4, 3, 1, 0, 30]), 11, 3), None);
    assert_eq!(look_up(&words(&[6, 2, 1, 0, 0, 0, 3, 30]), 11, 3), None);
    assert_eq!(look_up(&words(&[10, 2, 3, 1, 30, 40]), 11, 4), None);
    // What comes after those of the font's glyphs is something else.
    let every = words(&[0, 0, 10, 20, 30]);
    assert_eq!(look_up(&every, 3, 2), Some(20));
    assert_eq!(look_up(&every, 3, 3), None);
}

#[test]
fn glyphs_stand_for_others() {
    // 1 is 2, 2 is 3, and 3 is gone.
    let list = trimmed(1, &[2, 3, DELETED]);
    let table = only(BOTH_DIRECTIONS | 4, &list);
    assert_eq!(run(&table, &[1, 4, 2]), [(2, 0), (4, 1), (3, 2)]);
    assert_eq!(run(&table, &[4, 3, 1]), [(4, 0), (2, 2)]);
    assert_eq!(run(&table, &[3, 3]), []);
    assert_eq!(run(&table, &[]), []);
    // One after the other, and in several chains.
    let one = subtable(4, 1, &list);
    let twice = morx(&[chain(1, &[one.clone(), one.clone()])]);
    assert_eq!(run(&twice, &[1]), [(3, 0)]);
    let one = chain(1, &[one]);
    let twice = morx(&[one.clone(), one]);
    assert_eq!(run(&twice, &[1]), [(3, 0)]);
}

#[test]
fn only_what_is_on_and_for_lines_applies() {
    let list = trimmed(1, &[2]);
    let is_changed = |flags, coverage, subtable_flags| {
        let table = morx(&[chain(flags, &[subtable(coverage, subtable_flags, &list)])]);
        run(&table, &[1]) == [(2, 0)]
    };
    assert!(is_changed(1, 4, 1));
    assert!(is_changed(6, 4, 3));
    assert!(!is_changed(1, 4, 2));
    assert!(!is_changed(0, 4, 1));
    // For columns only, or for both.
    assert!(!is_changed(1, VERTICAL | 4, 1));
    assert!(is_changed(1, VERTICAL | BOTH_DIRECTIONS | 4, 1));
    // Not a kind that there is, or one that is left out.
    for kind in [0, 3, 5, 6] {
        assert!(!is_changed(1, kind, 1));
    }
}

/// After a 1, a 2 becomes 12, and the 1 becomes 11. At the end of the text, the last 1 becomes 13.
fn context() -> Vec<u8> {
    const NONE: u16 = 0xFFFF;
    let states: [&[u16]; 2] = [&[0, 0, 0, 0, 1, 0], &[3, 0, 0, 0, 1, 2]];
    let entries: [&[u16]; 4] = [
        &[0, 0, NONE, NONE],
        &[1, MARK, NONE, NONE],
        &[0, 0, 0, 1],
        &[0, 0, NONE, 2],
    ];
    let lists = [11, 12, 13].map(|glyph| trimmed(if glyph == 12 { 2 } else { 1 }, &[glyph]));
    machine(&[4, 5], &states, &entries, &[placed(0, &lists)])
}

#[test]
fn glyphs_change_by_what_is_around_them() {
    let table = only(1, &context());
    assert_eq!(glyphs(&table, &[1, 2, 2, 1, 5], false), [11, 12, 2, 1, 5]);
    assert_eq!(glyphs(&table, &[2, 1], false), [2, 13]);
    assert_eq!(glyphs(&table, &[1, 1, 2], false), [1, 11, 12]);
    assert_eq!(glyphs(&table, &[], false), []);
    // At the end both the marked glyph and the last one can change.
    let none = 0xFFFF;
    let states: [&[u16]; 2] = [&[0, 0, 0, 0, 1], &[2, 3, 3, 3, 3]];
    let entries: [&[u16]; 4] = [
        &[0, 0, none, none],
        &[1, MARK, none, none],
        &[0, 0, 0, 1],
        &[1, 0, none, none],
    ];
    let lists = placed(
        0,
        &[trimmed(1, &[8]), trimmed(1, &[21, 22, 23, 0, 0, 0, 0, 28])],
    );
    let table = only(1, &machine(&[4], &states, &entries, &[lists]));
    assert_eq!(glyphs(&table, &[2, 1, 2, 3], false), [2, 8, 2, 23]);
    // If it is the same one, it changes twice.
    assert_eq!(glyphs(&table, &[2, 1], false), [2, 28]);
    // 0xFFFF is for no list, also where there is room for so many.
    let entries: [&[u16]; 1] = [&[0, 0, none, none]];
    let last = 4 * 0xFFFF;
    let mut lists = vec![0; last];
    lists.extend((last as u32 + 4).to_be_bytes());
    lists.extend(trimmed(1, &[9]));
    let states: [&[u16]; 1] = [&[0; 5]];
    let table = only(1, &machine(&[4], &states, &entries, &[lists]));
    assert_eq!(glyphs(&table, &[1], false), [1]);
    // Before the end, the first glyph is the marked one until another is.
    let states: [&[u16]; 1] = [&[0, 0, 0, 0, 1]];
    let entries: [&[u16]; 2] = [&[0, 0, none, none], &[0, 0, 0, none]];
    let lists = placed(0, &[trimmed(1, &[11, 12, 13])]);
    let table = only(1, &machine(&[4], &states, &entries, &[lists]));
    assert_eq!(glyphs(&table, &[3, 2, 1, 2], false), [13, 2, 1, 2]);
    // At the end nothing changes if no glyph has been marked.
    let states: [&[u16]; 1] = [&[1, 0, 0, 0]];
    let entries: [&[u16]; 2] = [&[0, 0, none, none], &[0, 0, 0, 0]];
    let lists = placed(0, &[trimmed(1, &[9])]);
    let table = only(1, &machine(&[], &states, &entries, &[lists]));
    assert_eq!(glyphs(&table, &[1, 1], false), [1, 1]);
}

#[test]
fn a_machine_goes_the_way_that_it_is_made_for() {
    // The context is there only from the left to the right in the order that the machine goes.
    let changed = |coverage, backward| {
        let table = only(coverage | 1, &context());
        match glyphs(&table, &[1, 2, 1], backward)[..] {
            [11, 12, 13] => "to the end",
            [13, 12, 11] => "to the start",
            _ => "not at all",
        }
    };
    // The text is in logical order. Of right-to-left text, layout order is the other way round.
    let ends = ["to the end", "to the start"];
    for (coverage, [forward, backward]) in [
        (0, [0, 1]),
        (DESCENDING, [1, 0]),
        (LOGICAL, [0, 0]),
        (LOGICAL | DESCENDING, [1, 1]),
    ] {
        assert_eq!(changed(coverage, false), ends[forward]);
        assert_eq!(changed(coverage, true), ends[backward]);
    }
}

/// 1 and 2 are the glyph 21, and with a 9 between them 22. A 4 is 24, and with a 3 before it 23.
pub(crate) fn joined() -> Vec<u8> {
    const ACT: u16 = MARK | PERFORM_ACTION;
    let states: [&[u16]; 4] = [
        &[0, 0, 0, 0, 1, 0, 2, 6, 0],
        // After a 1, a 3, and a 1 with a 9.
        &[0, 0, 0, 0, 1, 3, 2, 6, 4],
        &[0, 0, 0, 0, 1, 0, 2, 6, 0],
        &[0, 0, 0, 0, 1, 5, 2, 6, 0],
    ];
    let entries: [&[u16]; 7] = [
        &[0, 0, 0],
        &[1, MARK, 0],
        &[2, MARK, 0],
        &[0, ACT, 0],
        &[3, MARK, 0],
        &[0, ACT, 2],
        &[0, ACT, 5],
    ];
    // Each takes off one glyph, the last one first. The number is what to add to the glyph to find
    // its component.
    let back = (-1_i32).cast_unsigned() & 0x3FFF_FFFF;
    let actions = [0, LAST, 0, back, LAST, STORE, LAST | STORE | 2];
    let components = [0, 0, 0, 0, 3, 1, 0, 0, 1];
    let ligatures = [21, 22, 0, 24, 23];
    let more = [longs(&actions), words(&components), words(&ligatures)];
    machine(&[4, 5, 6, 7, 1, 1, 1, 1, 8], &states, &entries, &more)
}

#[test]
fn several_glyphs_become_one() {
    let table = only(2, &joined());
    assert_eq!(run(&table, &[1, 2]), [(21, 0)]);
    let text = [5, 1, 9, 2, 5, 1, 2];
    assert_eq!(run(&table, &text), [(5, 0), (22, 1), (5, 4), (21, 5)]);
    assert_eq!(run(&table, &[1, 1, 2]), [(1, 0), (21, 1)]);
    assert_eq!(run(&table, &[1, 5, 2]), [(1, 0), (5, 1), (2, 2)]);
    // What an action has stored can go into what the next one stores. Alone, it stays.
    assert_eq!(run(&table, &[5, 3, 4, 5]), [(5, 0), (23, 1), (5, 3)]);
    assert_eq!(run(&table, &[5, 4, 5]), [(5, 0), (24, 1), (5, 2)]);
    // Then there are no glyphs left over for later.
    assert_eq!(run(&table, &[4, 1, 2]), [(24, 0), (21, 1)]);
    // From the end, the glyph is where the first one was that the machine came to.
    let (glyphs, _) = apply(&table, &[5, 2, 9, 1, 5], true);
    assert_eq!(glyphs, [(5, 0), (22, 1), (5, 4)]);
}

#[test]
fn a_glyph_that_is_gone_has_a_class_of_its_own() {
    let none = 0xFFFF;
    // 2 is gone, and then a 1 changes if one that is gone comes after it.
    let gone = subtable(4, 1, &trimmed(2, &[DELETED]));
    let states: [&[u16]; 2] = [&[0, 0, 0, 0, 1], &[0, 0, 2, 0, 1]];
    let entries: [&[u16]; 3] = [&[0, 0, none, none], &[1, MARK, none, none], &[0, 0, 0, 0]];
    let lists = placed(0, &[words(&[&[0][..], &[7; 9]].concat())]);
    let changes = subtable(1, 1, &machine(&[4], &states, &entries, &[lists]));
    let table = morx(&[chain(1, &[gone, changes])]);
    assert_eq!(run(&table, &[1, 2, 1, 3]), [(7, 0), (1, 2), (3, 3)]);
}

#[test]
fn a_machine_can_look_at_a_glyph_again() {
    // The 2 only changes the state at first, and is on the stack once although it is put there twice.
    let states: [&[u16]; 2] = [&[0, 0, 0, 0, 1, 2], &[0, 0, 0, 0, 0, 3]];
    let entries: [&[u16]; 4] = [
        &[0, 0, 0],
        &[0, MARK, 0],
        &[1, MARK | DONT_ADVANCE, 0],
        &[0, MARK | PERFORM_ACTION, 0],
    ];
    let more = |entries: &[&[u16]]| {
        let more = [longs(&[0, LAST]), words(&[0; 9]), words(&[9])];
        only(2, &machine(&[4, 5], &states, entries, &more))
    };
    assert_eq!(run(&more(&entries), &[1, 2, 5]), [(9, 0), (5, 2)]);
    // At the end of the text there is nothing to look at again, and nothing is joined.
    let mut at_end = entries;
    at_end[0] = &[0, PERFORM_ACTION | DONT_ADVANCE, 0];
    assert_eq!(run(&more(&at_end), &[1, 1]), [(1, 0), (1, 1)]);
}

#[test]
fn a_glyph_between_two_that_are_joined_stays() {
    // 1 and 2 are put on the stack, and at the 2 as many are taken off as the action says.
    let entries: [&[u16]; 3] = [&[0, 0, 0], &[0, MARK, 0], &[0, MARK | PERFORM_ACTION, 0]];
    let more = [longs(&[0, LAST]), words(&[0; 9]), words(&[9])];
    let table = only(
        2,
        &machine(&[4, 5], &[&[0, 0, 0, 0, 1, 2]], &entries, &more),
    );
    // It stands for the same characters then, as it is in the middle of them.
    assert_eq!(
        run(&table, &[5, 1, 7, 2, 5]),
        [(5, 0), (9, 1), (7, 1), (5, 4)]
    );
    // If there are not enough, nothing is joined, and those that were there are not left for later.
    assert_eq!(run(&table, &[2, 2, 1]), [(2, 0), (2, 1), (1, 2)]);
}

#[test]
fn everything_that_is_done_counts() {
    let spent = |table: &[u8], glyphs: &[u16]| {
        let before = Limits::new(glyphs.len()).left();
        before - apply(table, glyphs, false).1
    };
    // The chain, the subtable, and each glyph. From the end, they are turned around first.
    let body = trimmed(1, &[2]);
    assert_eq!(spent(&only(4, &body), &[1, 1, 1]), 5);
    assert_eq!(spent(&only(DESCENDING | 4, &body), &[1, 1, 1]), 8);
    // Two glyphs and the end, two actions, and the two glyphs that become one cluster.
    assert_eq!(spent(&only(2, &joined()), &[1, 2]), 9);
}

#[test]
fn what_a_glyph_that_is_gone_stood_for_goes_to_another() {
    let table = only(BOTH_DIRECTIONS | 4, &trimmed(2, &[DELETED]));
    let after = |backward, with_gpos| {
        let limits = Limits::new(3);
        apply_with(&limits, &table, &[1, 2, 3], backward, with_gpos).0
    };
    // It is the one before it, in the order in which the glyphs are when it is taken out.
    assert_eq!(after(false, false), [(1, 0), (3, 2)]);
    assert_eq!(after(true, false), [(1, 0), (3, 1)]);
    assert_eq!(after(true, true), [(1, 0), (3, 2)]);
}

#[test]
fn chains_of_nothing_count_too() {
    let nothing = longs(&[1, 16, 0, 0]);
    let chains = |count| {
        let chains = [vec![nothing.clone(); count], vec![chain(1, &[])]].concat();
        apply(&morx(&chains), &[1], false).1
    };
    assert_eq!(chains(0) - chains(5000), 5000);
    let change = chain(1, &[subtable(4, 1, &trimmed(1, &[2]))]);
    let limits = Limits::new(1);
    limits.spend(limits.left() - 3);
    let table = morx(&[nothing.clone(), nothing.clone(), nothing, change]);
    assert_eq!(apply_within(&limits, &table, &[1], false).0, [(1, 0)]);
}

#[test]
fn an_endless_machine_is_stopped() {
    let none = 0xFFFF;
    let entries: [&[u16]; 1] = [&[0, DONT_ADVANCE, none, none]];
    let endless = machine(&[], &[&[0; 4]], &entries, &[placed(0, &[])]);
    let endless = subtable(1, 1, &endless);
    let change = subtable(4, 1, &trimmed(1, &[2]));
    let table = morx(&[chain(1, &[change.clone(), endless, change])]);
    let (glyphs, left) = apply(&table, &[1, 2], false);
    assert_eq!((glyphs, left), (vec![(2, 0), (2, 1)], 0));
    // What is on a stack is bounded by the text, and so is what an action takes off.
    let entries: [&[u16]; 1] = [&[0, MARK | PERFORM_ACTION | DONT_ADVANCE, 0]];
    let more = [longs(&[STORE; 9]), words(&[0; 9]), words(&[1; 9])];
    let table = only(2, &machine(&[], &[&[0; 4]], &entries, &more));
    assert_eq!(apply(&table, &[1, 2], false), (vec![(1, 0), (2, 1)], 0));
}

#[test]
fn a_broken_subtable_leaves_the_others() {
    let change = subtable(4, 1, &trimmed(1, &[2]));
    let next = subtable(4, 1, &trimmed(2, &[3]));
    let broken = subtable(2, 1, &longs(&[4, 1000, 1000, 1000]));
    let subtables = [change.clone(), broken, next.clone()];
    assert_eq!(run(&morx(&[chain(1, &subtables)]), &[1]), [(3, 0)]);
    // The first four classes are in every machine.
    let entries: [&[u16]; 2] = [&[0, 0, 0xFFFF, 0xFFFF], &[0, 0, 0xFFFF, 0]];
    let lists = placed(0, &[trimmed(1, &[9])]);
    let few = |states| {
        only(
            1,
            &machine(&[], &[states], &entries, std::slice::from_ref(&lists)),
        )
    };
    assert_eq!(run(&few(&[0, 1, 0, 0]), &[1]), [(9, 0)]);
    assert_eq!(run(&few(&[0, 1, 0]), &[1]), [(1, 0)]);
    // A glyph with a class that the machine does not have is like one without a class.
    let states: [&[u16]; 2] = [&[0, 0, 0, 0], &[1; 4]];
    let lists = std::slice::from_ref(&lists);
    let table = only(1, &machine(&[4], &states, &entries, lists));
    assert_eq!(run(&table, &[1]), [(1, 0)]);
    // One whose length is wrong ends the table.
    let mut short = next.clone();
    short[..4].copy_from_slice(&11_u32.to_be_bytes());
    let table = morx(&[chain(1, &[change, short, next.clone()]), chain(1, &[next])]);
    assert_eq!(run(&table, &[1]), [(2, 0)]);
}

#[test]
fn broken_tables_do_no_harm() {
    let subtables = [
        subtable(DESCENDING | 1, 1, &context()),
        subtable(2, 1, &joined()),
        subtable(4, 1, &trimmed(1, &[4, DELETED])),
    ];
    let table = morx(&[chain(1, &subtables)]);
    let look = |table: &[u8]| {
        for backward in [false, true] {
            let text = [3, 1, 2, 1, 9, 2, 3, 4];
            // Machines without an end would take long, and there are many of them here.
            let limits = Limits::new(text.len());
            limits.spend(limits.left() - 5000);
            let (glyphs, _) = apply_within(&limits, table, &text, backward);
            assert!(glyphs.len() <= text.len());
            assert!(glyphs.is_sorted_by_key(|&(_, cluster)| cluster));
        }
    };
    look(&table);
    for end in 0..table.len() {
        look(&table[..end]);
    }
    for place in 0..table.len() {
        for value in [0, 1, 0x7F, 0xFF] {
            let mut table = table.clone();
            table[place] = value;
            look(&table);
        }
    }
}

#[test]
fn what_a_glyph_is_comes_from_the_font() {
    // In GDEF, 1 is a letter, and 2 is a mark.
    let gdef = words(&[1, 0, 12, 0, 0, 0, 1, 1, 2, 1, 3]);
    let table = only(4, &trimmed(1, &[2]));
    let tables = Tables {
        gdef: Gdef::new(&gdef),
        gsub: None,
        gpos: None,
        kern: None,
        morx: Some(&table),
        num_glyphs: 100,
        cache: None,
    };
    let mut info = vec![GlyphInfo {
        glyph: 1,
        class: super::super::BASE,
        ignorable: true,
        ..GlyphInfo::default()
    }];
    transform(&tables, &mut info, &Limits::new(1), false, false);
    assert_eq!(info[0].glyph, 2);
    assert_eq!(info[0].class, super::super::MARK);
    // As in HarfBuzz, and unlike with GSUB.
    assert!(info[0].ignorable);
    // If the font does not say what glyphs are, it is as before.
    let tables = Tables {
        gdef: Gdef::new(&[]),
        ..tables
    };
    (info[0].glyph, info[0].class) = (1, super::super::LIGATURE);
    transform(&tables, &mut info, &Limits::new(1), false, false);
    assert_eq!((info[0].glyph, info[0].class), (2, super::super::LIGATURE));
}
