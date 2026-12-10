//! Stretches of a text field's text, by which screen readers read it.

use std::ops::Range;
use std::ptr;
use std::sync::{Arc, Mutex};

use super::ffi::{
    self, Bstr, E_INVALIDARG, Guid, Hresult, INVALID_OPERATION, Object, S_OK, SafeArray, This,
    Variant, give, guard, methods, object, unknown,
};
use super::{Element, SIMPLE, lock};
use crate::access::{self, Action, TextLayout, TextUnit};

/// A stretch of an element's text, in bytes. The text may change under it: each use carries it
/// over to the text as it is then.
#[repr(C)]
pub(super) struct TextRange {
    methods: &'static ffi::Range,
    element: Arc<Element>,
    kept: Mutex<Kept>,
}

/// A range, and the text it is a range of.
struct Kept {
    layout: Arc<dyn TextLayout>,
    range: Range<usize>,
}

const RANGE: usize = 0;

// SAFETY: #[repr(C)], starting with the table of its only slot, made for that slot.
unsafe impl Object for TextRange {
    fn slot(&self, interface: &Guid) -> Option<usize> {
        matches!(*interface, ffi::IID_UNKNOWN | ffi::IID_RANGE).then_some(RANGE)
    }
}

/// The unit a number from UI Automation stands for; none for the whole text. A unit the text
/// does not have stands for the next larger one, as UI Automation asks.
fn unit(number: i32) -> Result<Option<TextUnit>, Hresult> {
    match number {
        0 => Ok(Some(TextUnit::Character)),
        // A run of one format: the text has one format.
        1 | 2 => Ok(Some(TextUnit::Word)),
        3 => Ok(Some(TextUnit::Line)),
        4 => Ok(Some(TextUnit::Paragraph)),
        // A page, the document.
        5 | 6 => Ok(None),
        _ => Err(E_INVALIDARG),
    }
}

/// Where a range of `old` is in `new`, taken as one stretch of it replaced: what is before the
/// stretch stays, what is after it moves with it, a range around it takes in what replaced it,
/// and a caret inside it goes to its end. Two edits in one change count as one, from the first
/// to the last.
fn carry(old: &str, new: &str, range: Range<usize>) -> Range<usize> {
    let mut before = old
        .char_indices()
        .zip(new.chars())
        .find(|((_, a), b)| a != b)
        .map_or(old.len().min(new.len()), |((i, _), _)| i);
    before = floor_char(new, before);
    let room = old.len().min(new.len()) - before;
    let after = old[before..]
        .chars()
        .rev()
        .zip(new[before..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .scan(0, |sum, len| {
            *sum += len;
            Some(*sum)
        })
        .take_while(|&sum| sum <= room)
        .last()
        .unwrap_or(0);
    let (old_tail, new_tail) = (old.len() - after, new.len() - after);
    let start = match range.start {
        at if at <= before => at,
        at if at >= old_tail => at - old_tail + new_tail,
        _ if range.is_empty() => new_tail,
        _ => before,
    };
    let end = match range.end {
        at if at <= before => at,
        at if at >= old_tail => at - old_tail + new_tail,
        _ => new_tail,
    };
    start..end.max(start)
}

fn floor_char(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Where `what` is in `text`.
fn find(text: &str, what: &str, backward: bool, ignore_case: bool) -> Option<Range<usize>> {
    if what.is_empty() {
        return None;
    }
    let matches_at = |at: usize| -> Option<Range<usize>> {
        if !ignore_case {
            return text[at..].starts_with(what).then(|| at..at + what.len());
        }
        let mut wanted = what.chars().flat_map(char::to_lowercase).peekable();
        for (i, c) in text[at..].char_indices() {
            for lower in c.to_lowercase() {
                if wanted.next() != Some(lower) {
                    return None;
                }
            }
            if wanted.peek().is_none() {
                return Some(at..at + i + c.len_utf8());
            }
        }
        None
    };
    let mut places = text.char_indices().map(|(i, _)| i);
    if backward {
        places.rev().find_map(matches_at)
    } else {
        places.find_map(matches_at)
    }
}

impl TextRange {
    pub(super) fn new(
        element: Arc<Element>,
        layout: &Arc<dyn TextLayout>,
        range: Range<usize>,
    ) -> Arc<Self> {
        Arc::new(Self {
            methods: &METHODS,
            element,
            kept: Mutex::new(Kept {
                layout: Arc::clone(layout),
                range,
            }),
        })
    }

    /// The element's text as it is now, and the range in it.
    fn get(&self) -> Result<(access::Text, Range<usize>), Hresult> {
        self.update(|text, range| Ok((range.clone(), (text.clone(), range))))
    }

    /// Changes the range as `change` says, in the text as it is now. The text is read under
    /// the range's lock, so that each call sees a text no older than the one before it did,
    /// and none carries the range back over an edit another call has seen.
    fn update<T>(
        &self,
        change: impl FnOnce(&access::Text, Range<usize>) -> Result<(Range<usize>, T), Hresult>,
    ) -> Result<T, Hresult> {
        let mut kept = lock(&self.kept);
        let text = self.element.text()?;
        let (range, out) = change(&text, fit(&mut kept, &text.layout))?;
        kept.range = range;
        Ok(out)
    }

    /// Like [`Self::update`], with another range of the same text, as it is in that text too.
    fn update_with<T>(
        &self,
        other: &TextRange,
        change: impl FnOnce(
            &access::Text,
            Range<usize>,
            Range<usize>,
        ) -> Result<(Range<usize>, T), Hresult>,
    ) -> Result<T, Hresult> {
        if ptr::eq(self, other) {
            return self.update(|text, range| change(text, range.clone(), range));
        }
        // Both locked, and in the same order whichever asks, so that two calls holding one
        // each cannot wait for each other.
        let (mut mine, mut theirs);
        if ptr::from_ref(self) < ptr::from_ref(other) {
            mine = lock(&self.kept);
            theirs = lock(&other.kept);
        } else {
            theirs = lock(&other.kept);
            mine = lock(&self.kept);
        }
        let text = self.element.text()?;
        let their_range = fit(&mut theirs, &text.layout);
        let (range, out) = change(&text, fit(&mut mine, &text.layout), their_range)?;
        mine.range = range;
        Ok(out)
    }

    fn another(&self, layout: &Arc<dyn TextLayout>, range: Range<usize>) -> This {
        give(
            TextRange::new(Arc::clone(&self.element), layout, range),
            RANGE,
        )
    }
}

/// The kept range, carried over to this text if it is another, within it.
fn fit(kept: &mut Kept, layout: &Arc<dyn TextLayout>) -> Range<usize> {
    if !Arc::ptr_eq(&kept.layout, layout) {
        let (old, new) = (kept.layout.text(), layout.text());
        let range = if old == new {
            kept.range.clone()
        } else {
            carry(old, new, kept.range.clone())
        };
        *kept = Kept {
            layout: Arc::clone(layout),
            range,
        };
    }
    let shown = layout.text();
    let start = floor_char(shown, kept.range.start);
    let end = floor_char(shown, kept.range.end).max(start);
    start..end
}

/// Where one of a range's ends is: 0 for its start, 1 for its end.
fn end(range: &Range<usize>, which: i32) -> Result<usize, Hresult> {
    match which {
        0 => Ok(range.start),
        1 => Ok(range.end),
        _ => Err(E_INVALIDARG),
    }
}

/// A range with one end moved, which takes the other along rather than cross it.
fn with_end(range: Range<usize>, which: i32, to: usize) -> Result<Range<usize>, Hresult> {
    match which {
        0 => Ok(to..range.end.max(to)),
        1 => Ok(range.start.min(to)..to),
        _ => Err(E_INVALIDARG),
    }
}

impl TextRange {
    /// The range a caller passed in, of the same text.
    ///
    /// # Safety
    /// `other` must be the interface pointer of a text range, alive for `'a`, or null.
    unsafe fn same_text<'a>(&self, other: This) -> Result<&'a Self, Hresult> {
        if other.is_null() {
            return Err(E_INVALIDARG);
        }
        // SAFETY: an interface pointer points to a pointer to its methods.
        let methods = unsafe { other.cast::<*const ffi::Range>().read() };
        if !ptr::eq(methods, &raw const METHODS) {
            return Err(E_INVALIDARG);
        }
        // SAFETY: only a TextRange has those methods.
        let other = unsafe { object::<Self>(other, RANGE) };
        let same = other.element.id == self.element.id
            && Arc::ptr_eq(&other.element.bridge, &self.element.bridge);
        if same { Ok(other) } else { Err(E_INVALIDARG) }
    }
}

pub(super) static METHODS: ffi::Range = ffi::Range {
    unknown: unknown::<TextRange, RANGE>(),
    clone: clone_range,
    compare,
    compare_ends,
    expand,
    find_attribute,
    find_text,
    attribute,
    rects,
    element: enclosing_element,
    text: range_text,
    step,
    step_end,
    move_end,
    select,
    add: change_selection,
    remove: change_selection,
    scroll,
    children,
};

methods! { TextRange, RANGE;
    get clone_range(this) -> This {
        let kept = lock(&this.kept);
        let (layout, range) = (Arc::clone(&kept.layout), kept.range.clone());
        drop(kept);
        Ok(this.another(&layout, range))
    }
    get compare(this, other: This) -> i32 {
        // SAFETY: COM passes a live text range, or null by mistake.
        let other = unsafe { this.same_text(other) }?;
        this.update_with(other, |_, range, theirs| {
            let same = i32::from(range == theirs);
            Ok((range, same))
        })
    }
    get compare_ends(this, which: i32, other: This, other_end: i32) -> i32 {
        // SAFETY: COM passes a live text range, or null by mistake.
        let other = unsafe { this.same_text(other) }?;
        this.update_with(other, |_, range, theirs| {
            let order = end(&range, which)?.cmp(&end(&theirs, other_end)?) as i32;
            Ok((range, order))
        })
    }
    act expand(this, number: i32) {
        let unit = unit(number)?;
        this.update(|text, range| {
            let layout = &*text.layout;
            let range = match unit {
                Some(unit) => access::enclosing(layout, unit, range),
                None => 0..layout.text().len(),
            };
            Ok((range, ()))
        })
    }

    get find_attribute(_this, _attribute: i32, _value: Variant, _backward: i32) -> This {
        Ok(ptr::null_mut())
    }
    get find_text(this, what: Bstr, backward: i32, ignore_case: i32) -> This {
        // SAFETY: COM passes a live string, or null.
        let what = unsafe { this.element.bridge.api.read(what) };
        let (text, range) = this.get()?;
        let shown = &text.layout.text()[range.clone()];
        let found = find(shown, &what, backward != 0, ignore_case != 0);
        Ok(found.map_or(ptr::null_mut(), |found| {
            this.another(&text.layout, range.start + found.start..range.start + found.end)
        }))
    }
    get attribute(this, attribute: i32) -> Variant {
        if attribute == ffi::IS_READ_ONLY {
            return Ok(Variant::bool(this.element.node(|node| node.disabled)?));
        }
        let mut none = ptr::null_mut();
        // SAFETY: `none` is where to write the pointer, which is the system's and lasts.
        let result = unsafe { (this.element.bridge.api.not_supported)(&raw mut none) };
        if result < 0 { Err(result) } else { Ok(Variant::unknown(none)) }
    }
    get rects(this) -> SafeArray {
        let (text, range) = this.get()?;
        let bridge = &this.element.bridge;
        let mut numbers = Vec::new();
        for rect in text.layout.rects(range) {
            let r = bridge.on_screen(rect)?;
            numbers.extend([r.left, r.top, r.width, r.height]);
        }
        bridge.api.doubles(&numbers)
    }
    get enclosing_element(this) -> This {
        Ok(give(Arc::clone(&this.element), SIMPLE))
    }
    get range_text(this, limit: i32) -> Bstr {
        let (text, range) = this.get()?;
        let mut shown = &text.layout.text()[range];
        // In UTF-16 units, and -1 for no limit; a character is not cut in two.
        if let Ok(limit) = usize::try_from(limit) {
            let mut units = 0;
            let cut = shown.char_indices().find(|(_, c)| {
                units += c.len_utf16();
                units > limit
            });
            shown = cut.map_or(shown, |(at, _)| &shown[..at]);
        }
        this.element.bridge.api.string(shown)
    }
    get step(this, number: i32, count: i32) -> i32 {
        // There is one whole text: it has none to move to.
        let Some(unit) = unit(number)? else {
            return Ok(0);
        };
        this.update(|text, range| Ok(access::step_range(&*text.layout, unit, range, count)))
    }
    get step_end(this, which: i32, number: i32, count: i32) -> i32 {
        let unit = unit(number)?;
        this.update(|text, range| {
            let length = text.layout.text().len();
            let at = end(&range, which)?;
            let (to, moved) = match unit {
                Some(unit) => access::step(&*text.layout, unit, at, count),
                None if count > 0 && at < length => (length, 1),
                None if count < 0 && at > 0 => (0, -1),
                None => (at, 0),
            };
            Ok((with_end(range, which, to)?, moved))
        })
    }
    act move_end(this, which: i32, other: This, other_end: i32) {
        // SAFETY: COM passes a live text range, or null by mistake.
        let other = unsafe { this.same_text(other) }?;
        this.update_with(other, |_, range, theirs| {
            let to = end(&theirs, other_end)?;
            Ok((with_end(range, which, to)?, ()))
        })
    }
    act select(this) {
        let (_, range) = this.get()?;
        this.element.ask(Action::SetSelection {
            anchor: range.start,
            focus: range.end,
        })
    }
    act change_selection(_this) {
        // There is one selection.
        Err(INVALID_OPERATION)
    }
    act scroll(this, _to_top: i32) {
        this.element.ask(Action::Reveal)
    }
    get children(this) -> SafeArray {
        this.element.bridge.api.objects::<Element>(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_found_from_either_end_and_in_any_case() {
        let text = "Ali geldi, ALİ gitti, ali";
        assert_eq!(find(text, "ali", false, false), Some(23..26));
        assert_eq!(find(text, "ali", false, true), Some(0..3));
        assert_eq!(find(text, "ALI", true, true), Some(23..26));
        assert_eq!(find(text, "geldi", true, false), Some(4..9));
        assert_eq!(find(text, "yok", false, true), None);
        assert_eq!(find(text, "", false, false), None);
        assert_eq!(find("ali", "alim", false, true), None);
    }

    #[test]
    fn ranges_are_carried_over_an_edit() {
        let old = "bir iki üç";
        // Typed before: the range moves along, by bytes.
        assert_eq!(carry(old, "sıfır bir iki üç", 4..7), 12..15);
        // Typed after, or right at its end: it stays.
        assert_eq!(carry(old, "bir iki üç dört", 4..7), 4..7);
        assert_eq!(carry(old, "bir ikiz üç", 4..7), 4..7);
        // Typed inside: it takes in what was typed.
        assert_eq!(carry(old, "bir iXki üç", 4..7), 4..8);
        // A caret stays one: inside what was replaced, it goes to the end of what replaced it.
        assert_eq!(carry("abc", "xyz", 1..1), 3..3);
        // Its text is gone: it is where that was.
        assert_eq!(carry(old, "bir üç", 4..7), 4..4);
        // The same letters before and after an edit are not counted twice.
        assert_eq!(carry("aaa", "aaaa", 0..3), 0..3);
        assert_eq!(carry("üü", "ü", 2..4), 2..2);
        assert_eq!(carry("", "abc", 0..0), 0..0);
        assert_eq!(carry("abc", "", 1..2), 0..0);
    }
}
