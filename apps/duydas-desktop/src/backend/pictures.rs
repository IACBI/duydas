//! Pictures in the messages (ADR 0110).

use std::sync::{Arc, Mutex};

use duydas_client::Interrupt;
use duydas_client::download::{SaveError, read};
use duydas_client::server::Error;
use duydas_client::session::Session;
use duydas_image::png;
use duydas_proto::v1::File;
use duydas_toolkit::{Image, MAX_DIMENSION};

/// Longer files are only shown as files.
const MOST_BYTES: u64 = 16 << 20;
/// Larger pictures are too, such as those that would take all the memory. Two screens of
/// 3840 × 2160 fit.
const MOST_PIXELS: u32 = 1 << 24;
/// What is kept of a picture, in pixels: twice what the conversation shows, for screens where a
/// logical pixel is two wide.
const LARGEST: (u32, u32) = (720, 480);

/// Why a file is not shown as a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoPicture {
    /// It is none, or one that is not shown.
    Not,
    /// The server could not be reached, or did not give it.
    NotNow,
    /// The session is over.
    SignedOut,
}

/// Whether a file can be one, by its name and length.
pub(crate) fn is_picture(file: &File) -> bool {
    let ending = file.name.rsplit_once('.').map(|(_, ending)| ending);
    (1..=MOST_BYTES).contains(&file.bytes)
        && ending.is_some_and(|ending| ending.eq_ignore_ascii_case("png"))
}

/// Gets a picture and makes it small. `None` if it was stopped. This takes its time: whoever sent
/// the file made it.
pub(super) fn picture(
    session: &Arc<Mutex<Session>>,
    interrupt: &Interrupt,
    file: &File,
) -> Option<Result<Arc<Image>, NoPicture>> {
    let mut is_one = true;
    let all = read(session, interrupt, file, &mut |there| {
        // The first piece says how large it is. Nobody has to wait for the rest of one that is not
        // shown.
        is_one = png::size(there).is_ok_and(|(width, height)| {
            width.max(height) <= MAX_DIMENSION
                && u64::from(width) * u64::from(height) <= u64::from(MOST_PIXELS)
        });
        is_one
    });
    match all {
        Ok(data) => Some(small(&data).ok_or(NoPicture::Not)),
        Err(_) if !is_one => Some(Err(NoPicture::Not)),
        Err(error) => why(&error).map(Err),
    }
}

/// Why there is none, or `None` if it was stopped. Only the content of a file says that it is no
/// picture: whoever is refused one may be let into its channel again.
fn why(error: &SaveError) -> Option<NoPicture> {
    match error {
        SaveError::Stopped => None,
        SaveError::Asked(Error::SignedOut) => Some(NoPicture::SignedOut),
        _ => Some(NoPicture::NotNow),
    }
}

fn small(data: &[u8]) -> Option<Arc<Image>> {
    let picture = png::decode(data, MOST_PIXELS).ok()?;
    let (width, height) = (picture.width, picture.height);
    let image = Image::from_rgba8(width, height, &picture.rgba)?;
    drop(picture);
    let (most_wide, most_high) = (f64::from(LARGEST.0), f64::from(LARGEST.1));
    let factor = (most_wide / f64::from(width)).min(most_high / f64::from(height));
    if factor >= 1.0 {
        return Some(Arc::new(image));
    }
    let scaled = |side: u32| (f64::from(side) * factor).round().max(1.0) as u32;
    image.resized(scaled(width), scaled(height)).map(Arc::new)
}

/// A PNG in one color, for tests.
#[cfg(test)]
pub(crate) fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let line = [&[0][..], &color.repeat(width as usize)].concat();
    png_with(width, height, &line.repeat(height as usize))
}

/// A PNG that says it has that size, with these lines.
#[cfg(test)]
pub(crate) fn png_with(width: u32, height: u32, lines: &[u8]) -> Vec<u8> {
    let crc = |data: &[u8]| {
        let mut crc = u32::MAX;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 * (crc & 1));
            }
        }
        !crc
    };
    let chunk = |kind: &[u8], data: &[u8]| {
        let all = [kind, data].concat();
        let length = (data.len() as u32).to_be_bytes();
        [&length[..], &all, &crc(&all).to_be_bytes()].concat()
    };
    // Not packed at all.
    let mut packed = vec![0x78, 0x01];
    for part in lines.chunks(65_535) {
        let length = part.len() as u16;
        packed.push(0);
        packed.extend([length.to_le_bytes(), (!length).to_le_bytes()].concat());
        packed.extend(part);
    }
    packed.extend([1, 0, 0, 0xff, 0xff]);
    let (mut a, mut b) = (1, 0);
    for byte in lines {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    packed.extend((b << 16 | a).to_be_bytes());
    let size = [width.to_be_bytes(), height.to_be_bytes()].concat();
    let header = [&size[..], &[8, 6, 0, 0, 0]].concat();
    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        chunk(b"IHDR", &header),
        chunk(b"IDAT", &packed),
        chunk(b"IEND", &[]),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use duydas_proto::v1::ErrorCode;

    use super::*;

    #[test]
    fn what_the_server_does_not_give_may_come_later() {
        let refused = Error::Refused {
            code: ErrorCode::NOT_ALLOWED,
            retry_after: None,
        };
        for (error, expected) in [
            (SaveError::Stopped, None),
            (SaveError::Asked(Error::NoAnswer), Some(NoPicture::NotNow)),
            (SaveError::Asked(refused), Some(NoPicture::NotNow)),
            (
                SaveError::Asked(Error::SignedOut),
                Some(NoPicture::SignedOut),
            ),
        ] {
            assert_eq!(why(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn a_picture_is_known_by_its_name_and_length() {
        for (name, bytes, expected) in [
            ("a.png", 1, true),
            ("a.b.PNG", MOST_BYTES, true),
            ("a.png", MOST_BYTES + 1, false),
            ("a.png", 0, false),
            ("a.jpg", 1, false),
            ("png", 1, false),
        ] {
            let name = name.to_owned();
            let file = File { id: 1, name, bytes };
            assert_eq!(is_picture(&file), expected, "{file:?}");
        }
    }
}
