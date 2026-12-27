//! Files that are pictures, in the messages (ADR 0110).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use duydas_proto::v1::File;
use duydas_toolkit::widgets::picture;
use duydas_toolkit::{Element, Image, Size};
use duydas_ui::tokens::radius;

use super::super::Message as AppMessage;
use super::{Conversation, Row};
use crate::backend::{Command, NoPicture, is_picture};

/// No picture is shown larger than this, in logical pixels.
const LARGEST: Size = Size::new(360.0, 240.0);
/// Beyond so many bytes of pictures, those that are not on the screen go.
const MOST_BYTES: usize = 64 << 20;
/// What it counts to remember that a file is none, so that this does not grow for ever either.
const NO_PICTURE: usize = 1024;

/// What the conversation knows of pictures.
#[derive(Default)]
pub(super) struct Pictures {
    /// By the number of the file.
    looks: HashMap<u64, Look>,
    /// Those in the rows that were built for the next frame. `None` if there is no new view.
    built: RefCell<Option<HashSet<u64>>>,
    /// The last row is among them.
    is_at_end: Cell<bool>,
    /// What was asked for last and is not here.
    asked: RefCell<Vec<u64>>,
    /// Some of that may come, although nobody waits for it any more.
    is_asked_anew: Cell<bool>,
    /// Counts the frames.
    frames: Cell<u64>,
}

struct Look {
    /// `None` if it is not shown as a picture.
    image: Option<Arc<Image>>,
    /// That may change once the server is there again.
    is_final: bool,
    /// The last frame that had it.
    seen: Cell<u64>,
}

impl Look {
    fn bytes(&self) -> usize {
        let image = self.image.as_ref();
        image.map_or(NO_PICTURE, |it| it.pixels().len() * 4)
    }
}

impl Conversation {
    /// There is a new view, maybe one without any messages.
    pub(crate) fn begin_pictures(&self) {
        *self.pictures.built.borrow_mut() = Some(HashSet::new());
        self.pictures.is_at_end.set(false);
    }

    pub(super) fn builds_row(&self, row: &Row) {
        if self.rows.last().is_some_and(|last| std::ptr::eq(last, row)) {
            self.pictures.is_at_end.set(true);
        }
    }

    /// The picture in this file, if it is one and here.
    pub(super) fn picture_of<'a>(&self, file: &'a File) -> Option<Element<'a, AppMessage>> {
        if !is_picture(file) {
            return None;
        }
        if let Some(built) = &mut *self.pictures.built.borrow_mut() {
            built.insert(file.id);
        }
        let image = self.pictures.looks.get(&file.id)?.image.as_ref()?;
        let size = Size::new(image.width() as f32, image.height() as f32);
        let factor = (LARGEST.width / size.width).min(LARGEST.height / size.height);
        let factor = factor.min(1.0);
        let size = Size::new(size.width * factor, size.height * factor);
        let shown = picture(image, size).radius(radius::SM);
        Some(shown.label(file.name.as_str()).into())
    }

    /// A frame is on the screen. Gives what is to be asked for because of it.
    pub(crate) fn frame_shown(&self) -> Option<Command> {
        let its = &self.pictures;
        // Without a new view, the rows from before are still there.
        let mut built = its.built.borrow_mut().take()?;
        let frame = its.frames.get() + 1;
        its.frames.set(frame);
        built.retain(|id| {
            let look = its.looks.get(id);
            look.inspect(|look| look.seen.set(frame)).is_none()
        });
        let mut wanted: Vec<File> = Vec::new();
        // The list does not build its rows in their order.
        if !built.is_empty() {
            let files = self.rows.iter().flat_map(|row| match row {
                Row::Written(written) => &written.message.files[..],
                Row::Day { .. } | Row::Pending(_) => &[],
            });
            wanted.extend(files.filter(|file| built.remove(&file.id)).cloned());
        }
        if its.is_at_end.get() {
            // There, the newest is what the user looks at.
            wanted.reverse();
        }
        let ids: Vec<u64> = wanted.iter().map(|file| file.id).collect();
        if !its.is_asked_anew.take() && *its.asked.borrow() == ids {
            return None;
        }
        *its.asked.borrow_mut() = ids;
        let logs = self.logs;
        Some(Command::Pictures {
            files: wanted,
            logs,
        })
    }

    pub(super) fn hear_picture(&mut self, file_id: u64, picture: Result<Arc<Image>, NoPicture>) {
        let its = &mut self.pictures;
        its.asked.get_mut().retain(|id| *id != file_id);
        let look = Look {
            is_final: !matches!(picture, Err(NoPicture::NotNow)),
            image: picture.ok(),
            seen: Cell::new(its.frames.get()),
        };
        its.looks.insert(file_id, look);
        let mut bytes: usize = its.looks.values().map(Look::bytes).sum();
        while bytes > MOST_BYTES {
            let frame = its.frames.get();
            let away = its.looks.iter();
            let away = away.filter(|(_, look)| look.seen.get() < frame);
            let Some((&oldest, look)) = away.min_by_key(|(_, look)| look.seen.get()) else {
                break;
            };
            bytes -= look.bytes();
            its.looks.remove(&oldest);
        }
    }

    /// The server is there again, or the user is in a channel again. What did not come may come now.
    pub(super) fn try_pictures_again(&mut self) {
        let its = &mut self.pictures;
        its.looks.retain(|_, look| look.is_final);
        if !its.asked.get_mut().is_empty() {
            its.is_asked_anew.set(true);
        }
    }

    /// The files with the numbers from before may be others now.
    pub(super) fn forget_pictures(&mut self) {
        self.pictures.looks.clear();
        self.pictures.asked.get_mut().clear();
    }
}
