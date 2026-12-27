//! Apple's table for glyphs that stand for others, `morx`. Its fonts have it in place of GSUB, and in
//! the one for emoji it joins those that are made of several.
//!
//! A font has chains of subtables, most of them state machines that run over the glyphs. Which of them
//! apply is up to the features of the font. Here it is always those that it has on by itself. What
//! the specification leaves open is as in HarfBuzz.

use super::super::reader::{u16_at, u32_at};
use super::buffer::Buffer;
use super::gsub::merge_clusters;
use super::{Gdef, GlyphInfo, Limits, Tables, without};

/// A glyph that has gone into another one. Until the end it keeps its place, as the tables expect.
const DELETED: u16 = 0xFFFF;

/// Of a subtable's coverage.
const VERTICAL: u32 = 0x8000_0000;
const DESCENDING: u32 = 0x4000_0000;
const BOTH_DIRECTIONS: u32 = 0x2000_0000;
const LOGICAL: u32 = 0x1000_0000;

/// Of an entry in a state table. What the first one marks depends on the kind of subtable.
const MARK: u16 = 0x8000;
const DONT_ADVANCE: u16 = 0x4000;
const PERFORM_ACTION: u16 = 0x2000;

/// Of an action that forms ligatures.
const LAST: u32 = 0x8000_0000;
const STORE: u32 = 0x4000_0000;

/// Applies the table that `tables` has. `backward` says that `info` is right-to-left text in logical
/// order, and `with_gpos` that GPOS is applied after this.
pub(crate) fn transform(
    tables: &Tables<'_>,
    info: &mut Vec<GlyphInfo>,
    limits: &Limits,
    backward: bool,
    with_gpos: bool,
) {
    let Some(table) = tables.morx else { return };
    let mut morph = Morph {
        info: Buffer::new(std::mem::take(info)),
        gdef: &tables.gdef,
        limits,
        num_glyphs: tables.num_glyphs,
        has_deleted: false,
    };
    // Of a broken table, what comes before the break applies.
    let _ = morph.chains(table, backward);
    *info = morph.info.into_vec();
    if morph.has_deleted {
        // HarfBuzz does this last if there is no GPOS. Right-to-left text is reversed by then, which
        // makes a difference for the clusters. That a glyph is still there for `kern` is not so here:
        // a ligature is next to what comes after it.
        let is_reversed = backward && !with_gpos;
        if is_reversed {
            info.reverse();
        }
        let gone = |glyph: &GlyphInfo| glyph.glyph == DELETED;
        *info = without(std::mem::take(info), |glyph| &mut glyph.cluster, gone);
        if is_reversed {
            info.reverse();
        }
    }
}

struct Morph<'a> {
    info: Buffer,
    gdef: &'a Gdef<'a>,
    limits: &'a Limits,
    num_glyphs: u16,
    has_deleted: bool,
}

impl Morph<'_> {
    fn chains(&mut self, table: &[u8], backward: bool) -> Option<()> {
        let count = u32_at(table, 4)?;
        let mut rest = table.get(8..)?;
        for _ in 0..count {
            // It can have nothing in it that would count.
            if !self.limits.spend(1) {
                return None;
            }
            let length = u32_at(rest, 4)? as usize;
            self.chain(rest.get(..length)?, backward)?;
            rest = &rest[length..];
        }
        Some(())
    }

    fn chain(&mut self, chain: &[u8], backward: bool) -> Option<()> {
        let flags = u32_at(chain, 0)?;
        let features = u32_at(chain, 8)? as usize;
        let count = u32_at(chain, 12)?;
        let mut rest = chain.get(features.checked_mul(12)?.checked_add(16)?..)?;
        for _ in 0..count {
            if !self.limits.spend(1) {
                return None;
            }
            let length = u32_at(rest, 0)? as usize;
            let body = rest.get(12..length)?;
            let coverage = u32_at(rest, 4)?;
            let applies = flags & u32_at(rest, 8)? != 0;
            rest = &rest[length..];
            if !applies || coverage & (VERTICAL | BOTH_DIRECTIONS) == VERTICAL {
                continue;
            }
            // In layout order, right-to-left text begins at its end.
            let from_end = (coverage & DESCENDING != 0) != (backward && coverage & LOGICAL == 0);
            if from_end {
                if !self.limits.spend(self.info.len()) {
                    return None;
                }
                self.reverse();
            }
            // One that is broken does nothing more, and the others go on.
            let _ = match coverage & 0xFF {
                1 => self.contextual(body),
                2 => self.ligatures(body),
                4 => self.single(body),
                _ => None,
            };
            if from_end {
                self.reverse();
            }
        }
        Some(())
    }

    fn reverse(&mut self) {
        let mut info = std::mem::replace(&mut self.info, Buffer::new(Vec::new())).into_vec();
        info.reverse();
        self.info = Buffer::new(info);
    }

    /// Puts another glyph at `at`. Unlike with GSUB, what is not to be seen stays so.
    fn replace(&mut self, at: usize, glyph: u16) {
        let info = &mut self.info[at];
        info.glyph = glyph;
        let class = info.class;
        self.gdef.classify(info, class);
        self.has_deleted |= glyph == DELETED;
    }

    /// One glyph for another, whatever is around it.
    fn single(&mut self, body: &[u8]) -> Option<()> {
        if !self.limits.spend(self.info.len()) {
            return None;
        }
        for at in 0..self.info.len() {
            if let Some(glyph) = look_up(body, self.num_glyphs, self.info[at].glyph) {
                self.replace(at, glyph);
            }
        }
        Some(())
    }

    /// Runs a state machine over the glyphs and once more at their end. `act` gets the place, the
    /// flags of the entry, and what follows them.
    fn drive(
        &mut self,
        machine: &Machine<'_>,
        mut act: impl FnMut(&mut Self, usize, u16, &[u8]),
    ) -> Option<()> {
        let (mut state, mut at) = (0, 0);
        loop {
            if !self.limits.spend(1) {
                return None;
            }
            let glyph = self.info.get(at).map(|info| info.glyph);
            let entry = machine.entry(state, glyph)?;
            let flags = u16_at(entry, 2)?;
            act(self, at, flags, &entry[4..]);
            state = u16_at(entry, 0)?;
            if glyph.is_none() {
                return Some(());
            }
            if flags & DONT_ADVANCE == 0 {
                at += 1;
            }
        }
    }

    /// One glyph for another by what is around it. An entry can mark a glyph, and later ones change
    /// it.
    fn contextual(&mut self, body: &[u8]) -> Option<()> {
        let num_glyphs = self.num_glyphs;
        let machine = Machine::new(body, 4, num_glyphs)?;
        let lists = body.get(u32_at(body, 16)? as usize..)?;
        let listed = |index: Option<u16>, glyph| {
            let index = index.filter(|&index| index != 0xFFFF)?;
            let list = u32_at(lists, 4 * usize::from(index))?;
            look_up(lists.get(list as usize..)?, num_glyphs, glyph)
        };
        let mut mark = None;
        self.drive(&machine, |this, at, flags, data| {
            let Some(end) = this.info.len().checked_sub(1) else {
                return;
            };
            if at > end && mark.is_none() {
                return;
            }
            // At the end of the text the last glyph is the current one.
            for (at, index) in [
                (mark.unwrap_or(0), u16_at(data, 0)),
                (at.min(end), u16_at(data, 2)),
            ] {
                if let Some(glyph) = listed(index, this.info[at].glyph) {
                    this.replace(at, glyph);
                }
            }
            if flags & MARK != 0 {
                mark = Some(at);
            }
        })
    }

    /// One glyph for several. Entries put glyphs on a stack, and an action takes them off, adds up
    /// the numbers that the font has for them, and finds the ligature by the sum.
    fn ligatures(&mut self, body: &[u8]) -> Option<()> {
        let machine = Machine::new(body, 2, self.num_glyphs)?;
        let table = |at| body.get(u32_at(body, at)? as usize..);
        let tables = [table(16)?, table(20)?, table(24)?];
        let mut stack: Vec<usize> = Vec::new();
        self.drive(&machine, |this, at, flags, data| {
            // It can be the same glyph again, if the machine did not go on from it.
            if flags & MARK != 0 && stack.last() != Some(&at) {
                stack.push(at);
            }
            if flags & PERFORM_ACTION != 0 && at < this.info.len() {
                let first = u16_at(data, 0).unwrap_or(0);
                let _ = this.form_ligatures(tables, first, &mut stack);
            }
        })
    }

    fn form_ligatures(
        &mut self,
        [actions, components, ligatures]: [&[u8]; 3],
        first: u16,
        stack: &mut Vec<usize>,
    ) -> Option<()> {
        let mut cursor = stack.len();
        let mut sum = 0_u32;
        for action in usize::from(first).. {
            let Some(next) = cursor.checked_sub(1) else {
                // The font took off more than there was.
                stack.clear();
                return None;
            };
            cursor = next;
            if !self.limits.spend(1) {
                return None;
            }
            let action = u32_at(actions, action.checked_mul(4)?)?;
            // Of 30 bits, with a sign.
            let offset = (action << 2).cast_signed() >> 2;
            let glyph = u32::from(self.info[stack[cursor]].glyph);
            sum = sum.wrapping_add(nth(components, glyph.wrapping_add_signed(offset))?.into());
            if action & (LAST | STORE) != 0 {
                self.replace(stack[cursor], nth(ligatures, sum)?);
                let last = *stack.last()?;
                for gone in stack.drain(cursor + 1..) {
                    self.replace(gone, DELETED);
                }
                if last > stack[cursor] {
                    self.limits
                        .spend(merge_clusters(&mut self.info, stack[cursor], last + 1));
                }
            }
            if action & LAST != 0 {
                break;
            }
        }
        Some(())
    }
}

/// A state table: what each class of glyphs does in each state.
struct Machine<'a> {
    classes: &'a [u8],
    num_glyphs: u16,
    count: usize,
    states: &'a [u8],
    entries: &'a [u8],
    size: usize,
}

impl<'a> Machine<'a> {
    /// `extra` is how many bytes an entry has after the next state and the flags.
    fn new(body: &'a [u8], extra: usize, num_glyphs: u16) -> Option<Self> {
        let table = |at| body.get(u32_at(body, at)? as usize..);
        // The first four classes are the same in all.
        let count = u32_at(body, 0)? as usize;
        if count < 4 {
            return None;
        }
        Some(Self {
            count,
            num_glyphs,
            classes: table(4)?,
            states: table(8)?,
            entries: table(12)?,
            size: 4 + extra,
        })
    }

    /// The entry for a glyph, or for the end of the text.
    fn entry(&self, state: u16, glyph: Option<u16>) -> Option<&'a [u8]> {
        const END_OF_TEXT: usize = 0;
        const OUT_OF_BOUNDS: usize = 1;
        const DELETED_GLYPH: usize = 2;
        let class = match glyph {
            None => END_OF_TEXT,
            Some(DELETED) => DELETED_GLYPH,
            Some(glyph) => {
                look_up(self.classes, self.num_glyphs, glyph).map_or(OUT_OF_BOUNDS, usize::from)
            }
        };
        let class = if class < self.count {
            class
        } else {
            OUT_OF_BOUNDS
        };
        let place = usize::from(state).checked_mul(self.count)?;
        let entry = u16_at(self.states, place.checked_add(class)?.checked_mul(2)?)?;
        let start = usize::from(entry) * self.size;
        self.entries.get(start..start + self.size)
    }
}

/// The value at `index` in a list of them.
fn nth(list: &[u8], index: u32) -> Option<u16> {
    u16_at(list, usize::try_from(index).ok()?.checked_mul(2)?)
}

/// What a lookup table has for a glyph, in a font with so many of them.
fn look_up(table: &[u8], num_glyphs: u16, glyph: u16) -> Option<u16> {
    if glyph == DELETED {
        return None;
    }
    // The first of the sorted records that end at the glyph or after it.
    let record = |ends_at_least: usize| {
        let size = usize::from(u16_at(table, 2)?);
        let count = usize::from(u16_at(table, 4)?);
        let at = |i: usize| 12 + i * size;
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = low.midpoint(high);
            if u16_at(table, at(middle))? < glyph {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        (low < count && size >= ends_at_least).then(|| at(low))
    };
    match u16_at(table, 0)? {
        // One for each glyph of the font, and then something else can follow.
        0 => (glyph < num_glyphs).then(|| u16_at(table, 2 + 2 * usize::from(glyph)))?,
        // Glyphs from the second number to the first.
        format @ (2 | 4) => {
            let at = record(6)?;
            let within = glyph.checked_sub(u16_at(table, at + 2)?)?;
            let value = u16_at(table, at + 4)?;
            if format == 2 {
                return Some(value);
            }
            u16_at(table, usize::from(value) + 2 * usize::from(within))
        }
        6 => {
            let at = record(4)?;
            (u16_at(table, at)? == glyph).then(|| u16_at(table, at + 2))?
        }
        8 => {
            let within = glyph.checked_sub(u16_at(table, 2)?)?;
            (within < u16_at(table, 4)?).then(|| u16_at(table, 6 + 2 * usize::from(within)))?
        }
        10 => {
            let within = glyph.checked_sub(u16_at(table, 4)?)?;
            let at = |size| 8 + size * usize::from(within);
            if within >= u16_at(table, 6)? {
                return None;
            }
            match u16_at(table, 2)? {
                1 => table.get(at(1)).copied().map(u16::from),
                2 => u16_at(table, at(2)),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests;
