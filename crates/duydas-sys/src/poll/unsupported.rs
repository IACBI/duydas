//! Systems without a poller here yet.

use std::io;

use super::{Event, Interest, Source};

#[derive(Debug)]
pub(super) struct Buffer;

impl Buffer {
    pub(super) fn new(_capacity: usize) -> Self {
        Self
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = Event> + '_ {
        std::iter::empty()
    }
}

/// Never made.
#[derive(Debug)]
pub(super) enum Poller {}

impl Poller {
    pub(super) fn new() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn add(&self, _: &impl Source, _: usize, _: Interest) -> io::Result<()> {
        match *self {}
    }

    pub(super) fn modify(&self, _: &impl Source, _: usize, _: Interest) -> io::Result<()> {
        match *self {}
    }

    pub(super) fn remove(&self, _: &impl Source) -> io::Result<()> {
        match *self {}
    }

    pub(super) fn wait(&self, _: &mut Buffer, _: Option<i32>) -> io::Result<()> {
        match *self {}
    }

    pub(super) fn wake(&self) -> io::Result<()> {
        match *self {}
    }
}
