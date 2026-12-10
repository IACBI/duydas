//! Systems without audio here yet.

use super::{Config, Device, Direction, Error, OnInput, OnOutput, Status};

/// Never made.
#[derive(Debug)]
pub(super) enum Stream {}

impl Stream {
    pub(super) fn status(&self) -> &Status {
        match *self {}
    }
}

pub(super) fn devices(_direction: Direction) -> Result<Vec<Device>, Error> {
    Err(Error::Unsupported)
}

pub(super) fn capture(_config: &Config, _on_input: OnInput) -> Result<Stream, Error> {
    Err(Error::Unsupported)
}

pub(super) fn play(_config: &Config, _on_output: OnOutput) -> Result<Stream, Error> {
    Err(Error::Unsupported)
}
