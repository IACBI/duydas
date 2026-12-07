//! Frames into `wl_shm` buffers. Each buffer is a sealed memory file the compositor maps; the
//! backend writes it with `pwrite`, so it maps nothing itself.
//!
//! Buffers alternate: while the compositor shows one, the next frame goes into another. Each
//! remembers the damage it missed meanwhile, so a frame copies its own damage plus that, and a
//! new buffer copies the whole frame.

use std::ffi::c_uint;
use std::fs::File;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;

use super::super::{Frame, Rect};
use super::protocol::{wl_buffer, wl_shm, wl_shm_pool};
use super::sys;
use super::wire::{Arg, Connection};

/// The most buffers one window keeps.
const MAX_BUFFERS: usize = 4;
/// Damage rectangles one buffer remembers before it merges them into their bounding box.
const MAX_MISSED: usize = 16;

#[derive(Debug)]
struct Buffer {
    id: u32,
    file: File,
    size: (u32, u32),
    /// The compositor holds it until `wl_buffer.release`.
    busy: bool,
    /// Areas changed since its contents were written, or `None` for all of it.
    missed: Option<Vec<Rect>>,
}

/// The window's buffers.
#[derive(Debug, Default)]
pub(super) struct Buffers {
    list: Vec<Buffer>,
    /// The buffer written last, which holds what the window shows.
    last: u32,
    /// Damage of frames that found every buffer busy: presented again once one is released.
    starved: Option<Rect>,
}

/// A frame written into a buffer, ready to attach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Written {
    pub(super) buffer: u32,
    pub(super) size: (u32, u32),
}

impl Buffers {
    /// Writes a frame's damage, and what the chosen buffer missed, into a free buffer of
    /// `size`. `None` when every buffer is busy: the damage is kept as starved, for
    /// [`Buffers::released`] to ask for again. Errors name the call that failed.
    pub(super) fn write(
        &mut self,
        conn: &mut Connection,
        shm: u32,
        frame: Frame<'_>,
        damage: &[Rect],
        size: (u32, u32),
    ) -> Result<Option<Written>, (&'static str, u32)> {
        // Buffers of another size go once the compositor lets them go.
        let mut index = 0;
        while index < self.list.len() {
            let buffer = &self.list[index];
            if buffer.size != size && !buffer.busy {
                conn.request(buffer.id, wl_buffer::DESTROY, []);
                if buffer.id == self.last {
                    self.last = 0;
                }
                self.list.remove(index);
            } else {
                index += 1;
            }
        }
        let damage: Vec<Rect> = damage
            .iter()
            .filter_map(|r| r.clip(size.0.min(frame.width()), size.1.min(frame.height())))
            .collect();
        let free = self.list.iter().position(|b| !b.busy && b.size == size);
        let index = match free {
            Some(index) => index,
            None if self.list.len() < MAX_BUFFERS => {
                let buffer = create(conn, shm, size)?;
                self.list.push(buffer);
                self.list.len() - 1
            }
            None => {
                for rect in &damage {
                    self.starved = Some(super::union(self.starved, *rect));
                }
                for buffer in &mut self.list {
                    note(&mut buffer.missed, &damage);
                }
                return Ok(None);
            }
        };
        let whole = Rect {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        };
        let short = frame.width() < size.0 || frame.height() < size.1;
        let last = self.list.iter().position(|b| b.id == self.last);
        let last = last.filter(|&i| self.list[i].size == size && self.list[i].missed.is_some());
        let mut copy = match self.list[index].missed.take() {
            Some(missed) => missed,
            None => vec![whole],
        };
        if short {
            let to = &self.list[index].file;
            if let Some(last) = last {
                // The frame cannot say what is past its edges: the buffer on screen does, and
                // it has what this one missed.
                for rect in copy.drain(..).filter_map(|r| r.clip(size.0, size.1)) {
                    copy_rect(&self.list[last].file, to, size.0, rect)
                        .map_err(|e| ("pwrite", e))?;
                }
            } else {
                // Nothing on screen: black, not what an earlier frame left here.
                let row = vec![0_u8; size.0 as usize * 4];
                for y in 0..size.1 {
                    to.write_all_at(&row, u64::from(y) * row.len() as u64)
                        .map_err(|e| ("pwrite", os_code(&e)))?;
                }
            }
        }
        copy.extend_from_slice(&damage);
        let buffer = &mut self.list[index];
        for rect in &copy {
            if let Some(rect) = rect.clip(frame.width().min(size.0), frame.height().min(size.1)) {
                write_rect(&buffer.file, frame, size.0, rect).map_err(|e| ("pwrite", e))?;
            }
        }
        // Where only black went, the next frame that reaches it writes all of it.
        buffer.missed = (!short || last.is_some()).then(Vec::new);
        buffer.busy = true;
        self.last = buffer.id;
        let written = Written {
            buffer: buffer.id,
            size,
        };
        for (other, buffer) in self.list.iter_mut().enumerate() {
            if other != index {
                note(&mut buffer.missed, &damage);
            }
        }
        Ok(Some(written))
    }

    /// Takes a buffer back from the compositor. Returns the damage of frames that found no
    /// buffer, to present again.
    pub(super) fn released(&mut self, id: u32) -> Option<Rect> {
        let buffer = self.list.iter_mut().find(|b| b.id == id)?;
        buffer.busy = false;
        self.starved.take()
    }

    /// Whether `id` is one of these buffers.
    pub(super) fn owns(&self, id: u32) -> bool {
        self.list.iter().any(|b| b.id == id)
    }

    /// Marks every buffer as holding nothing useful, as after the window was unmapped.
    pub(super) fn forget_contents(&mut self) {
        self.last = 0;
        for buffer in &mut self.list {
            buffer.missed = None;
        }
    }

    /// A buffer the backend wrote but did not attach is free again.
    pub(super) fn unused(&mut self, id: u32) {
        if self.last == id {
            self.last = 0;
        }
        if let Some(buffer) = self.list.iter_mut().find(|b| b.id == id) {
            buffer.busy = false;
            buffer.missed = None;
        }
    }

    pub(super) fn destroy(&mut self, conn: &mut Connection) {
        for buffer in self.list.drain(..) {
            conn.request(buffer.id, wl_buffer::DESTROY, []);
        }
        self.last = 0;
        self.starved = None;
    }
}

/// Adds damage a buffer missed, merging it once there is too much to keep apart.
fn note(missed: &mut Option<Vec<Rect>>, damage: &[Rect]) {
    let Some(list) = missed else {
        return;
    };
    list.extend_from_slice(damage);
    if list.len() > MAX_MISSED {
        let bounds = list.iter().fold(None, |acc, r| Some(super::union(acc, *r)));
        list.clear();
        list.extend(bounds);
    }
}

/// A new buffer of `size`, in a sealed memory file of its own.
fn create(
    conn: &mut Connection,
    shm: u32,
    size: (u32, u32),
) -> Result<Buffer, (&'static str, u32)> {
    let stride = size
        .0
        .checked_mul(4)
        .filter(|&s| i32::try_from(s).is_ok())
        .ok_or(("wl_shm: stride", 0))?;
    let bytes = stride
        .checked_mul(size.1)
        .filter(|&b| i32::try_from(b).is_ok())
        .ok_or(("wl_shm: size", 0))?;
    let fd = memfd()?;
    let file = File::from(fd);
    file.set_len(u64::from(bytes))
        .map_err(|e| ("ftruncate", os_code(&e)))?;
    seal(&file);
    let pool_fd = file.try_clone().map_err(|e| ("dup", os_code(&e)))?;
    let to_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    let pool = conn.request(
        shm,
        wl_shm::CREATE_POOL,
        [Arg::New, Arg::Fd(pool_fd.into()), Arg::Int(to_i32(bytes))],
    );
    let id = conn.request(
        pool,
        wl_shm_pool::CREATE_BUFFER,
        [
            Arg::New,
            Arg::Int(0),
            Arg::Int(to_i32(size.0)),
            Arg::Int(to_i32(size.1)),
            Arg::Int(to_i32(stride)),
            Arg::Uint(wl_shm::FORMAT_XRGB8888),
        ],
    );
    // The buffer keeps the memory; the pool is not needed again.
    conn.request(pool, wl_shm_pool::DESTROY, []);
    Ok(Buffer {
        id,
        file,
        size,
        busy: false,
        missed: None,
    })
}

/// A one-pixel transparent buffer, for a viewport to stretch.
pub(super) fn transparent(conn: &mut Connection, shm: u32) -> Result<u32, (&'static str, u32)> {
    argb(conn, shm, (1, 1), &[0])
}

/// A buffer holding premultiplied ARGB pixels, top row first, that is never written again.
pub(super) fn argb(
    conn: &mut Connection,
    shm: u32,
    size: (u32, u32),
    pixels: &[u32],
) -> Result<u32, (&'static str, u32)> {
    let stride = size.0.checked_mul(4).ok_or(("wl_shm: stride", 0))?;
    let bytes = stride
        .checked_mul(size.1)
        .filter(|&b| i32::try_from(b).is_ok())
        .ok_or(("wl_shm: size", 0))?;
    let fd = memfd()?;
    let file = File::from(fd);
    let mut data = Vec::with_capacity(bytes as usize);
    bytes_of(pixels, &mut data);
    data.resize(bytes as usize, 0);
    file.write_all_at(&data, 0)
        .map_err(|e| ("pwrite", os_code(&e)))?;
    seal(&file);
    let to_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    let pool = conn.request(
        shm,
        wl_shm::CREATE_POOL,
        [Arg::New, Arg::Fd(file.into()), Arg::Int(to_i32(bytes))],
    );
    let args = [
        Arg::New,
        Arg::Int(0),
        Arg::Int(to_i32(size.0)),
        Arg::Int(to_i32(size.1)),
        Arg::Int(to_i32(stride)),
        Arg::Uint(wl_shm::FORMAT_ARGB8888),
    ];
    let buffer = conn.request(pool, wl_shm_pool::CREATE_BUFFER, args);
    conn.request(pool, wl_shm_pool::DESTROY, []);
    Ok(buffer)
}

fn memfd() -> Result<OwnedFd, (&'static str, u32)> {
    // SAFETY: a C string name and flags; the result is a new descriptor or -1.
    let fd = unsafe {
        sys::memfd_create(
            c"duydas-frame".as_ptr(),
            sys::MFD_CLOEXEC | sys::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(("memfd_create", os_code(&std::io::Error::last_os_error())));
    }
    // SAFETY: memfd_create just returned this descriptor, owned by nothing else.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The file can no longer shrink under the compositor's mapping, which would make it fault.
fn seal(file: &File) {
    use std::os::fd::AsRawFd;
    let seals: c_uint = c_uint::try_from(sys::F_SEAL_SHRINK | sys::F_SEAL_SEAL).unwrap_or(0);
    // SAFETY: a live descriptor, a command and its integer argument.
    unsafe { sys::fcntl(file.as_raw_fd(), sys::F_ADD_SEALS, seals) };
}

fn os_code(error: &std::io::Error) -> u32 {
    error
        .raw_os_error()
        .and_then(|c| u32::try_from(c).ok())
        .unwrap_or(0)
}

/// Copies one rectangle of the frame into a buffer of width `width`, in the little-endian
/// XRGB8888 the compositor reads.
fn write_rect(file: &File, frame: Frame<'_>, width: u32, rect: Rect) -> Result<(), u32> {
    let frame_width = usize::try_from(frame.width()).unwrap_or(0);
    let buffer_width = u64::from(width);
    let x = usize::try_from(rect.x).unwrap_or(0);
    let y = usize::try_from(rect.y).unwrap_or(0);
    let w = usize::try_from(rect.width).unwrap_or(0);
    let h = usize::try_from(rect.height).unwrap_or(0);
    let pixels = frame.pixels();
    let mut row_bytes = Vec::with_capacity(w * 4);
    // Whole rows of a frame as wide as the buffer are one block in both.
    if frame_width == usize::try_from(width).unwrap_or(0) && x == 0 && w == frame_width {
        let block = &pixels[y * frame_width..(y + h) * frame_width];
        bytes_of(block, &mut row_bytes);
        let offset = (y as u64) * buffer_width * 4;
        return file
            .write_all_at(&row_bytes, offset)
            .map_err(|e| os_code(&e));
    }
    for row in y..y + h {
        let start = row * frame_width + x;
        bytes_of(&pixels[start..start + w], &mut row_bytes);
        let offset = ((row as u64) * buffer_width + x as u64) * 4;
        file.write_all_at(&row_bytes, offset)
            .map_err(|e| os_code(&e))?;
    }
    Ok(())
}

/// Copies one rectangle between two buffers of width `width`.
fn copy_rect(from: &File, to: &File, width: u32, rect: Rect) -> Result<(), u32> {
    let (x, y) = (rect.x.unsigned_abs(), rect.y.unsigned_abs());
    let mut row_bytes = vec![0_u8; rect.width as usize * 4];
    for row in y..y + rect.height {
        let offset = (u64::from(row) * u64::from(width) + u64::from(x)) * 4;
        from.read_exact_at(&mut row_bytes, offset)
            .and_then(|()| to.write_all_at(&row_bytes, offset))
            .map_err(|e| os_code(&e))?;
    }
    Ok(())
}

/// The pixels as little-endian bytes.
fn bytes_of(pixels: &[u32], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(pixels.len() * 4);
    for pixel in pixels {
        out.extend_from_slice(&pixel.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missed_damage_merges_past_its_limit() {
        let rect = |x| Rect {
            x,
            y: 0,
            width: 1,
            height: 1,
        };
        let mut missed = Some(Vec::new());
        note(&mut missed, &[rect(0)]);
        assert_eq!(missed, Some(vec![rect(0)]));
        let many: Vec<Rect> = (1..=MAX_MISSED as i32).map(rect).collect();
        note(&mut missed, &many);
        assert_eq!(
            missed,
            Some(vec![Rect {
                x: 0,
                y: 0,
                width: MAX_MISSED as u32 + 1,
                height: 1
            }])
        );
        let mut nothing = None;
        note(&mut nothing, &[rect(3)]);
        assert_eq!(
            nothing, None,
            "a buffer that holds nothing needs all of it anyway"
        );
    }

    #[test]
    fn a_frame_smaller_than_the_window_leaves_the_rest() {
        use super::super::protocol::{WL_SHM, wl_display};
        use super::super::wire::DISPLAY;

        let (socket, _other) = std::os::unix::net::UnixStream::pair().expect("socketpair");
        let mut conn = Connection::new(socket.into());
        let registry = conn.request(DISPLAY, wl_display::GET_REGISTRY, [Arg::New]);
        let shm = conn.bind(registry, 1, &WL_SHM, 1);
        let mut buffers = Buffers::default();
        let size = (4, 3);
        let mut present = |buffers: &mut Buffers, pixels: &[u32], (width, height), damage| {
            let frame = Frame::new(pixels, width, height).expect("frame");
            let written = buffers
                .write(&mut conn, shm, frame, &[damage], size)
                .expect("written")
                .expect("a free buffer");
            let buffer = buffers.list.iter().find(|b| b.id == written.buffer);
            let buffer = buffer.expect("the buffer");
            let mut bytes = [0_u8; 48];
            buffer.file.read_exact_at(&mut bytes, 0).expect("read");
            let pixels = bytes.as_chunks::<4>().0.iter();
            let pixels: Vec<u32> = pixels.map(|px| u32::from_le_bytes(*px)).collect();
            (written.buffer, pixels)
        };
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };

        let (first, shown) = present(&mut buffers, &[1; 12], (4, 3), rect(0, 0, 4, 3));
        assert_eq!(shown, [1; 12]);
        // The compositor holds the first buffer, so this one is new.
        let (second, shown) = present(&mut buffers, &[2; 2], (2, 1), rect(0, 0, 2, 1));
        assert_ne!(second, first);
        assert_eq!(shown, [2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        // The first buffer again: it missed the second frame, and the third does not reach it.
        buffers.released(first);
        let (third, shown) = present(&mut buffers, &[3], (1, 1), rect(0, 0, 1, 1));
        assert_eq!(third, first);
        assert_eq!(shown, [3, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        // The buffer on screen itself, free already.
        buffers.released(first);
        let (_, shown) = present(&mut buffers, &[4], (1, 1), rect(0, 0, 1, 1));
        assert_eq!(shown, [4, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        // Only the damage, even into a buffer that is new.
        let (_, shown) = present(&mut buffers, &[8, 5], (2, 1), rect(1, 0, 1, 1));
        assert_eq!(shown, [4, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
        // A whole frame needs only its damage.
        let (_, shown) = present(&mut buffers, &[9; 12], (4, 3), rect(3, 2, 1, 1));
        assert_eq!(shown[11], 9);
        // Shown again after hiding: nothing of the old frames comes back.
        buffers.released(first);
        buffers.forget_contents();
        let (_, shown) = present(&mut buffers, &[7], (1, 1), rect(0, 0, 1, 1));
        assert_eq!(shown, [7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn pixels_are_little_endian_xrgb() {
        let mut out = Vec::new();
        bytes_of(&[0x0011_2233], &mut out);
        assert_eq!(out, [0x33, 0x22, 0x11, 0x00]);
    }
}
