//! A message's body, out of the bytes in which it comes (RFC 9112 §6 and §7).

use super::Error;
use super::request::{self, Body};

/// Bytes of a body that renew its time.
pub(super) const WINDOW: usize = 16 * 1024;
/// The most digits of a chunk's size. No `u64` has more, and leading zeros are of no use.
const DIGITS: usize = 16;

/// Looks for the ends of lines, once at each byte, however few come at a time.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Scan {
    /// Where the line begins that is looked at.
    line: usize,
    looked: usize,
}

impl Scan {
    /// The next line, without its end, and where the one after begins.
    fn line<'a>(&mut self, input: &'a [u8]) -> Result<Option<(&'a [u8], usize)>, Error> {
        let new = &input[self.looked..];
        let Some(feed) = new.iter().position(|byte| *byte == b'\n') else {
            self.looked = input.len();
            return Ok(None);
        };
        let feed = self.looked + feed;
        let line = input[self.line..feed]
            .strip_suffix(b"\r")
            .ok_or(Error::Malformed("a line that ends in a bare line feed"))?;
        self.line = feed + 1;
        self.looked = feed + 1;
        Ok(Some((line, feed + 1)))
    }

    /// Where a head ends, with its empty line, if all of it is there.
    pub(super) fn head(&mut self, input: &[u8], most: usize) -> Result<Option<usize>, Error> {
        let seen = &input[..input.len().min(most)];
        while let Some((line, next)) = self.line(seen)? {
            if line.is_empty() {
                *self = Self::default();
                return Ok(Some(next));
            }
        }
        if input.len() <= most {
            Ok(None)
        } else if seen.contains(&b'\n') {
            Err(Error::FieldsTooLarge)
        } else {
            Err(Error::TargetTooLong)
        }
    }
}

/// What is read next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// So much, whose length the head said.
    Length(u64),
    /// The line with a chunk's size.
    Size,
    /// So much of a chunk.
    Chunk(u64),
    /// The end of the line after a chunk.
    ChunkEnd,
    Trailers,
    /// Whatever comes, until the connection ends.
    UntilClose,
}

/// What came of a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Piece<'a> {
    /// Never empty.
    Some(&'a [u8]),
    End,
}

/// Reads a body.
#[derive(Debug)]
pub(super) struct Incoming {
    at: At,
    scan: Scan,
    /// What the body may still have.
    room: u64,
    /// What chunks' extensions and trailers may still have.
    extra: usize,
    /// What came since the body's time was renewed.
    window: usize,
}

impl Incoming {
    pub(super) fn new(body: Body, room: u64, extra: usize) -> Self {
        Self {
            at: match body {
                Body::None => At::Length(0),
                Body::Length(length) => At::Length(length),
                Body::Chunked => At::Size,
                Body::UntilClose => At::UntilClose,
            },
            scan: Scan::default(),
            room,
            extra,
            window: 0,
        }
    }

    /// Changes the limit for what did not come yet.
    pub(super) fn limit(&mut self, room: u64) {
        self.room = room;
    }

    /// Whether nothing is missing, though the end may not have been told yet.
    pub(super) fn is_whole(&self) -> bool {
        self.at == At::Length(0)
    }

    /// Whether the head said already that it is over the limit.
    pub(super) fn is_too_large(&self) -> bool {
        matches!(self.at, At::Length(length) if length > self.room)
    }

    /// Whether the connection's end is its end.
    pub(super) fn ends_with_connection(&self) -> bool {
        self.at == At::UntilClose
    }

    /// Whether enough came for its time to be renewed, since this was asked.
    pub(super) fn renews(&mut self) -> bool {
        let renews = self.window >= WINDOW;
        if renews {
            self.window = 0;
        }
        renews
    }

    /// Takes input. Says how much of it was used, and what came of the body, if anything.
    pub(super) fn read<'a>(
        &mut self,
        input: &'a [u8],
    ) -> Result<(usize, Option<Piece<'a>>), Error> {
        let mut used = 0;
        loop {
            let rest = &input[used..];
            match self.at {
                At::Length(0) => return Ok((used, Some(Piece::End))),
                At::Length(left) => {
                    let Some(piece) = self.piece(rest, left)? else {
                        return Ok((used, None));
                    };
                    self.at = At::Length(left - piece.len() as u64);
                    return Ok((used + piece.len(), Some(Piece::Some(piece))));
                }
                At::UntilClose => {
                    let Some(piece) = self.piece(rest, rest.len() as u64)? else {
                        return Ok((used, None));
                    };
                    return Ok((used + piece.len(), Some(Piece::Some(piece))));
                }
                At::Size => {
                    let most = self.extra.saturating_add(DIGITS + 2);
                    let Some((line, next)) = self.line(rest, most)? else {
                        return Ok((used, None));
                    };
                    let size = self.size(line)?;
                    self.at = if size == 0 {
                        At::Trailers
                    } else {
                        At::Chunk(size)
                    };
                    used += next;
                }
                At::Chunk(0) => self.at = At::ChunkEnd,
                At::Chunk(left) => {
                    let Some(piece) = self.piece(rest, left)? else {
                        return Ok((used, None));
                    };
                    self.at = At::Chunk(left - piece.len() as u64);
                    return Ok((used + piece.len(), Some(Piece::Some(piece))));
                }
                At::ChunkEnd => match rest {
                    [b'\r', b'\n', ..] => {
                        self.at = At::Size;
                        used += 2;
                    }
                    [] | [b'\r'] => return Ok((used, None)),
                    _ => return Err(Error::Malformed("a chunk longer than its size")),
                },
                At::Trailers => {
                    let most = self.extra.saturating_add(2);
                    let Some((line, next)) = self.line(rest, most)? else {
                        return Ok((used, None));
                    };
                    used += next;
                    if line.is_empty() {
                        self.at = At::Length(0);
                        return Ok((used, Some(Piece::End)));
                    }
                    self.spend(line.len())?;
                    request::trailer(line)?;
                }
            }
        }
    }

    /// The line that chunks are at, which may be so long with its end.
    fn line<'a>(
        &mut self,
        input: &'a [u8],
        most: usize,
    ) -> Result<Option<(&'a [u8], usize)>, Error> {
        let line = self.scan.line(&input[..input.len().min(most)])?;
        if line.is_some() {
            self.scan = Scan::default();
        } else if input.len() >= most {
            return Err(Error::FieldsTooLarge);
        }
        Ok(line)
    }

    /// What is there of the body, up to `left` bytes.
    fn piece<'a>(&mut self, input: &'a [u8], left: u64) -> Result<Option<&'a [u8]>, Error> {
        if left > self.room {
            return Err(Error::BodyTooLarge);
        }
        let length = usize::try_from(left).map_or(input.len(), |left| left.min(input.len()));
        if length == 0 {
            return Ok(None);
        }
        self.room -= length as u64;
        self.window += length;
        Ok(Some(&input[..length]))
    }

    /// Reads a chunk's size, and throws its extensions away.
    fn size(&mut self, line: &[u8]) -> Result<u64, Error> {
        let digits = line.iter().take_while(|byte| byte.is_ascii_hexdigit());
        let (digits, extensions) = line.split_at(digits.count());
        let size = std::str::from_utf8(digits)
            .ok()
            .filter(|digits| digits.len() <= DIGITS)
            .and_then(|digits| u64::from_str_radix(digits, 16).ok())
            .ok_or(Error::Malformed("a chunk without a size"))?;
        self.spend(extensions.len())?;
        let space = extensions.iter().take_while(|b| matches!(b, b' ' | b'\t'));
        match extensions.get(space.count()) {
            None if extensions.is_empty() => {}
            Some(b';') if request::is_value(extensions) => {}
            _ => return Err(Error::Malformed("a chunk without a size")),
        }
        if size > self.room {
            return Err(Error::BodyTooLarge);
        }
        Ok(size)
    }

    fn spend(&mut self, length: usize) -> Result<(), Error> {
        self.extra = self
            .extra
            .checked_sub(length)
            .ok_or(Error::FieldsTooLarge)?;
        Ok(())
    }
}
