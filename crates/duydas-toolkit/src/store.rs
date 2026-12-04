//! Widget state that outlives the tree: hover-independent things like a scroll offset.

use std::any::Any;
use std::collections::HashMap;

use crate::id::Id;

/// States by widget id. Each layout pass marks the states it visits; a sweep after the pass drops
/// the rest, so a widget that leaves the view leaves nothing behind.
#[derive(Debug, Default)]
pub(crate) struct Store {
    slots: HashMap<Id, Slot>,
    pass: u64,
    /// The ids visited since each [`record`](Self::record) still open, innermost last.
    recorded: Vec<Vec<Id>>,
}

#[derive(Debug)]
struct Slot {
    value: Box<dyn Any>,
    pass: u64,
    /// The type of the widget the state belongs to.
    kind: &'static str,
}

impl Store {
    /// Starts a layout pass.
    pub(crate) fn begin_pass(&mut self) {
        self.pass += 1;
    }

    /// The state of `id`'s widget of type `kind`, created if missing, of another type, or left
    /// by a widget of another kind that had the id before, and marked as visited by this pass.
    pub(crate) fn visit<S: Default + 'static>(&mut self, id: Id, kind: &'static str) -> &mut S {
        let pass = self.pass;
        if let Some(recorded) = self.recorded.last_mut() {
            recorded.push(id);
        }
        let slot = self.slots.entry(id).or_insert_with(|| Slot {
            value: Box::new(S::default()),
            pass,
            kind,
        });
        slot.pass = pass;
        if slot.kind != kind || !slot.value.is::<S>() {
            slot.value = Box::new(S::default());
            slot.kind = kind;
        }
        slot.value
            .downcast_mut::<S>()
            .unwrap_or_else(|| unreachable!("the slot was just given an S"))
    }

    /// Keeps the state of `id`, if any, through this pass: its widget, of type `kind`, is still
    /// in the view, even if it did not ask for its state while laying out. State a widget of
    /// another kind left there goes, so it never comes back when that kind returns.
    pub(crate) fn touch(&mut self, id: Id, kind: &'static str) {
        if let Some(recorded) = self.recorded.last_mut() {
            recorded.push(id);
        }
        if self.slots.get(&id).is_some_and(|slot| slot.kind != kind) {
            self.slots.remove(&id);
        } else if let Some(slot) = self.slots.get_mut(&id) {
            slot.pass = self.pass;
        }
    }

    /// The state of `id` if it exists and has type `S`.
    pub(crate) fn get<S: 'static>(&self, id: Id) -> Option<&S> {
        self.slots.get(&id)?.value.downcast_ref()
    }

    /// Starts recording the ids visited, until [`take_recorded`](Self::take_recorded).
    /// Recordings nest: an enclosing one sees what the inner one recorded.
    pub(crate) fn record(&mut self) {
        self.recorded.push(Vec::new());
    }

    /// Stops the innermost recording and gives the ids it saw.
    pub(crate) fn take_recorded(&mut self) -> Vec<Id> {
        let ids = self.recorded.pop().unwrap_or_default();
        if let Some(outer) = self.recorded.last_mut() {
            outer.extend_from_slice(&ids);
        }
        ids
    }

    /// Stops the innermost recording, and keeps what was visited.
    pub(crate) fn keep_recorded(&mut self) {
        self.take_recorded();
    }

    /// Stops the innermost recording, and drops the states visited during it: what laid them
    /// out did not make it into the view after all.
    pub(crate) fn forget_recorded(&mut self) {
        let ids = self.take_recorded();
        self.forget(&ids);
    }

    /// Marks these states as not visited by this pass, so the sweep after it drops them unless
    /// a later layout in the pass visits them again.
    pub(crate) fn unvisit(&mut self, ids: &[Id]) {
        let stale = self.pass.wrapping_sub(1);
        for id in ids {
            if let Some(slot) = self.slots.get_mut(id) {
                slot.pass = stale;
            }
        }
    }

    /// Drops these states.
    pub(crate) fn forget(&mut self, ids: &[Id]) {
        for id in ids {
            self.slots.remove(id);
        }
    }

    /// Drops the states the last pass did not visit.
    pub(crate) fn sweep(&mut self) {
        let pass = self.pass;
        self.slots.retain(|_, slot| slot.pass == pass);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_survive_visits_and_go_when_unvisited() {
        let mut store = Store::default();
        let (a, b) = (Id::ROOT.child(0), Id::ROOT.child(1));
        store.begin_pass();
        *store.visit::<u32>(a, "w") = 5;
        *store.visit::<u32>(b, "w") = 6;
        store.sweep();
        store.begin_pass();
        assert_eq!(*store.visit::<u32>(a, "w"), 5);
        store.sweep();
        assert_eq!(store.get::<u32>(a), Some(&5));
        assert_eq!(store.get::<u32>(b), None);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn another_type_starts_fresh() {
        let mut store = Store::default();
        let id = Id::ROOT;
        store.begin_pass();
        *store.visit::<u32>(id, "w") = 5;
        assert_eq!(store.visit::<String>(id, "w").as_str(), "");
        assert_eq!(store.get::<u32>(id), None);
        assert_eq!(*store.visit::<u32>(id, "w"), 0);
    }

    #[test]
    fn recorded_visits_can_be_forgotten() {
        let mut store = Store::default();
        let (a, b, c) = (Id::ROOT.child(0), Id::ROOT.child(1), Id::ROOT.child(2));
        store.begin_pass();
        *store.visit::<u32>(a, "w") = 1;
        store.record();
        *store.visit::<u32>(b, "w") = 2;
        store.record();
        store.touch(c, "w");
        assert_eq!(store.take_recorded(), [c]);
        store.forget_recorded();
        // An inner recording's visits count in the one around it.
        store.record();
        store.record();
        store.touch(a, "w");
        assert_eq!(store.take_recorded(), [a]);
        assert_eq!(store.take_recorded(), [a]);
        *store.visit::<u32>(c, "w") = 3;
        store.sweep();
        assert_eq!(store.get::<u32>(a), Some(&1));
        assert_eq!(store.get::<u32>(b), None);
        assert_eq!(store.get::<u32>(c), Some(&3), "recording ended");
    }

    #[test]
    fn another_kind_of_widget_starts_fresh() {
        let mut store = Store::default();
        let id = Id::ROOT;
        store.begin_pass();
        *store.visit::<u32>(id, "a") = 5;
        assert_eq!(*store.visit::<u32>(id, "b"), 0);
        *store.visit::<u32>(id, "a") = 5;
        store.begin_pass();
        store.touch(id, "b");
        store.sweep();
        assert_eq!(store.get::<u32>(id), None);
    }
}
