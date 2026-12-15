//! The Opus codec (RFC 6716), from libopus built from its vendored sources (ADR 0045).
//!
//! Audio is at 48 kHz in 32-bit float samples, interleaved, as the audio streams give and take it
//! (ADR 0043). The codec takes and gives one frame at a time: 2.5, 5, 10, 20, 40, 60, 80, 100 or
//! 120 ms of audio.

use std::ffi::{CStr, c_char, c_int, c_uchar};
use std::fmt;
use std::ptr::NonNull;

#[cfg(test)]
mod tests;

/// Samples per second, per channel, of the audio the codec takes and gives.
pub const RATE: u32 = 48_000;

/// The longest frame, in samples per channel: 120 ms.
pub const MAX_FRAME: usize = RATE as usize / 1000 * 120;

/// A packet buffer large enough for any frame, as libopus recommends.
pub const MAX_PACKET: usize = 4000;

mod ffi {
    use std::ffi::{c_char, c_int, c_uchar};

    #[allow(dead_code)]
    mod defines {
        include!(concat!(env!("OUT_DIR"), "/opus_defines.rs"));
    }
    pub(super) use defines::*;

    /// An encoder's state, which libopus allocates.
    #[repr(C)]
    pub(super) struct OpusEncoder {
        _opaque: [u8; 0],
    }

    /// A decoder's state, which libopus allocates.
    #[repr(C)]
    pub(super) struct OpusDecoder {
        _opaque: [u8; 0],
    }

    unsafe extern "C" {
        pub(super) fn opus_encoder_create(
            rate: i32,
            channels: c_int,
            application: c_int,
            error: *mut c_int,
        ) -> *mut OpusEncoder;
        pub(super) fn opus_encode_float(
            encoder: *mut OpusEncoder,
            pcm: *const f32,
            frame_size: c_int,
            data: *mut c_uchar,
            max_data_bytes: i32,
        ) -> i32;
        pub(super) fn opus_encoder_ctl(encoder: *mut OpusEncoder, request: c_int, ...) -> c_int;
        pub(super) fn opus_encoder_destroy(encoder: *mut OpusEncoder);

        pub(super) fn opus_decoder_create(
            rate: i32,
            channels: c_int,
            error: *mut c_int,
        ) -> *mut OpusDecoder;
        pub(super) fn opus_decode_float(
            decoder: *mut OpusDecoder,
            data: *const c_uchar,
            len: i32,
            pcm: *mut f32,
            frame_size: c_int,
            decode_fec: c_int,
        ) -> c_int;
        pub(super) fn opus_decoder_ctl(decoder: *mut OpusDecoder, request: c_int, ...) -> c_int;
        pub(super) fn opus_decoder_destroy(decoder: *mut OpusDecoder);

        pub(super) fn opus_packet_get_bandwidth(data: *const c_uchar) -> c_int;
        pub(super) fn opus_packet_get_nb_channels(data: *const c_uchar) -> c_int;
        pub(super) fn opus_packet_parse(
            data: *const c_uchar,
            len: i32,
            out_toc: *mut c_uchar,
            frames: *mut *const c_uchar,
            size: *mut i16,
            payload_offset: *mut c_int,
        ) -> c_int;
        pub(super) fn opus_packet_get_nb_samples(
            packet: *const c_uchar,
            len: i32,
            rate: i32,
        ) -> c_int;
        pub(super) fn opus_packet_has_lbrr(packet: *const c_uchar, len: i32) -> c_int;
        pub(super) safe fn opus_get_version_string() -> *const c_char;
    }
}

/// libopus's version, as "libopus 1.6.1".
pub fn version() -> &'static str {
    let version: *const c_char = ffi::opus_get_version_string();
    // SAFETY: libopus returns a pointer to a static, NUL-terminated string literal.
    let version = unsafe { CStr::from_ptr(version) };
    version.to_str().unwrap_or("libopus")
}

/// Why the codec refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Error {
    /// An argument was out of range: a frame of no length Opus has, say.
    BadArgument,
    /// The buffer was too small for the packet or the frame.
    BufferTooSmall,
    /// The packet is not one Opus can decode.
    InvalidPacket,
    /// libopus failed inside, or could not allocate.
    Internal,
    /// Another code from libopus.
    Other(i32),
}

impl Error {
    fn from_code(code: c_int) -> Self {
        match code {
            ffi::OPUS_BAD_ARG => Self::BadArgument,
            ffi::OPUS_BUFFER_TOO_SMALL => Self::BufferTooSmall,
            ffi::OPUS_INVALID_PACKET => Self::InvalidPacket,
            ffi::OPUS_INTERNAL_ERROR | ffi::OPUS_ALLOC_FAIL | ffi::OPUS_INVALID_STATE => {
                Self::Internal
            }
            other => Self::Other(other),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadArgument => f.write_str("an argument to Opus was out of range"),
            Self::BufferTooSmall => f.write_str("the buffer was too small for Opus"),
            Self::InvalidPacket => f.write_str("the packet is not a valid Opus packet"),
            Self::Internal => f.write_str("Opus failed inside"),
            Self::Other(code) => write!(f, "Opus failed with code {code}"),
        }
    }
}

impl std::error::Error for Error {}

/// A non-negative count from libopus, or the error a negative one stands for.
fn check(code: c_int) -> Result<usize, Error> {
    usize::try_from(code).map_err(|_| Error::from_code(code))
}

/// How many channels the audio has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channels {
    /// One.
    Mono,
    /// Two, interleaved left then right.
    Stereo,
}

impl Channels {
    /// The number of channels.
    pub const fn count(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }

    const fn c_int(self) -> c_int {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}

/// What the encoder is tuned for; it cannot change afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Application {
    /// Speech: clearer at low bitrates, as calls want.
    Voip,
    /// Anything, as faithfully as the bitrate allows.
    Audio,
    /// The least delay, giving up the speech-tuned modes.
    LowDelay,
}

/// What the audio is, as a hint to the encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    /// The encoder tells for itself.
    Auto,
    /// Speech.
    Voice,
    /// Music.
    Music,
}

/// How much of the spectrum a packet carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Bandwidth {
    /// Up to 4 kHz.
    Narrow,
    /// Up to 6 kHz.
    Medium,
    /// Up to 8 kHz.
    Wide,
    /// Up to 12 kHz.
    SuperWide,
    /// Up to 20 kHz.
    Full,
}

impl Bandwidth {
    const fn c_int(self) -> c_int {
        match self {
            Self::Narrow => ffi::OPUS_BANDWIDTH_NARROWBAND,
            Self::Medium => ffi::OPUS_BANDWIDTH_MEDIUMBAND,
            Self::Wide => ffi::OPUS_BANDWIDTH_WIDEBAND,
            Self::SuperWide => ffi::OPUS_BANDWIDTH_SUPERWIDEBAND,
            Self::Full => ffi::OPUS_BANDWIDTH_FULLBAND,
        }
    }

    fn from_c_int(value: c_int) -> Option<Self> {
        [
            Self::Narrow,
            Self::Medium,
            Self::Wide,
            Self::SuperWide,
            Self::Full,
        ]
        .into_iter()
        .find(|bandwidth| bandwidth.c_int() == value)
    }
}

/// The frame count, in samples per channel, that `len` samples of interleaved audio hold.
fn frame_size(len: usize, channels: Channels) -> c_int {
    c_int::try_from(len / channels.count()).unwrap_or(c_int::MAX)
}

/// Turns audio into packets.
pub struct Encoder {
    raw: NonNull<ffi::OpusEncoder>,
    channels: Channels,
}

// SAFETY: the encoder's state is its own: libopus keeps nothing for it elsewhere, in other threads
// or in thread-local storage, so it may be used from any one thread at a time.
unsafe impl Send for Encoder {}

impl fmt::Debug for Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder")
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

impl Encoder {
    /// An encoder for 48 kHz audio of this many channels.
    pub fn new(channels: Channels, application: Application) -> Result<Self, Error> {
        let application = match application {
            Application::Voip => ffi::OPUS_APPLICATION_VOIP,
            Application::Audio => ffi::OPUS_APPLICATION_AUDIO,
            Application::LowDelay => ffi::OPUS_APPLICATION_RESTRICTED_LOWDELAY,
        };
        let mut error: c_int = ffi::OPUS_OK;
        // SAFETY: the arguments are plain values and a pointer to a local for the error code.
        let raw = unsafe {
            ffi::opus_encoder_create(RATE as i32, channels.c_int(), application, &raw mut error)
        };
        match NonNull::new(raw) {
            Some(raw) if error == ffi::OPUS_OK => Ok(Self { raw, channels }),
            Some(raw) => {
                // SAFETY: libopus made this encoder and nothing else holds it.
                unsafe { ffi::opus_encoder_destroy(raw.as_ptr()) };
                Err(Error::from_code(error))
            }
            None => Err(Error::from_code(match error {
                ffi::OPUS_OK => ffi::OPUS_ALLOC_FAIL,
                error => error,
            })),
        }
    }

    /// The channels the encoder takes.
    pub fn channels(&self) -> Channels {
        self.channels
    }

    /// Encodes one frame of interleaved audio into `packet`; returns the packet's length.
    ///
    /// The frame's length must be one Opus has (see the module's documentation). With DTX on, a
    /// packet of two bytes or fewer need not be sent: the decoder conceals what it stands for.
    pub fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
        if !pcm.len().is_multiple_of(self.channels.count()) {
            return Err(Error::BadArgument);
        }
        let capacity = i32::try_from(packet.len()).unwrap_or(i32::MAX);
        // SAFETY: `pcm` holds the frame's samples for every channel, and libopus writes at most
        // `capacity` bytes to `packet`.
        let written = unsafe {
            ffi::opus_encode_float(
                self.raw.as_ptr(),
                pcm.as_ptr(),
                frame_size(pcm.len(), self.channels),
                packet.as_mut_ptr(),
                capacity,
            )
        };
        check(written)
    }

    fn set(&mut self, request: c_int, value: c_int) -> Result<(), Error> {
        // SAFETY: a set request takes one opus_int32 argument.
        let code = unsafe { ffi::opus_encoder_ctl(self.raw.as_ptr(), request, value) };
        check(code).map(drop)
    }

    fn get(&self, request: c_int) -> Result<c_int, Error> {
        let mut value: c_int = 0;
        // SAFETY: a get request takes a pointer to one opus_int32, which libopus writes.
        let code = unsafe { ffi::opus_encoder_ctl(self.raw.as_ptr(), request, &raw mut value) };
        check(code).map(|_| value)
    }

    /// Sets the bitrate, in bits per second; libopus keeps it between 500 and 750,000 per
    /// channel.
    pub fn set_bitrate(&mut self, bits_per_second: u32) -> Result<(), Error> {
        let bits = c_int::try_from(bits_per_second).map_err(|_| Error::BadArgument)?;
        self.set(ffi::OPUS_SET_BITRATE_REQUEST, bits)
    }

    /// The bitrate, in bits per second.
    pub fn bitrate(&self) -> Result<u32, Error> {
        self.get(ffi::OPUS_GET_BITRATE_REQUEST)
            .map(|bits| bits.max(0) as u32)
    }

    /// Whether the bitrate may vary with the audio (the default) or is held constant.
    pub fn set_vbr(&mut self, variable: bool) -> Result<(), Error> {
        self.set(ffi::OPUS_SET_VBR_REQUEST, c_int::from(variable))
    }

    /// Whether the bitrate may vary with the audio.
    pub fn vbr(&self) -> Result<bool, Error> {
        self.get(ffi::OPUS_GET_VBR_REQUEST).map(|on| on != 0)
    }

    /// Sets how hard the encoder works, from 0 to 10: more is better and costs more.
    pub fn set_complexity(&mut self, complexity: u8) -> Result<(), Error> {
        self.set(ffi::OPUS_SET_COMPLEXITY_REQUEST, c_int::from(complexity))
    }

    /// How hard the encoder works, from 0 to 10.
    pub fn complexity(&self) -> Result<u8, Error> {
        self.get(ffi::OPUS_GET_COMPLEXITY_REQUEST)
            .map(|c| c.clamp(0, 10) as u8)
    }

    /// Whether packets carry a coarse copy of the frame before, for a decoder that lost it.
    ///
    /// The encoder adds it only in its speech modes, and only as much as the expected loss
    /// (see [`Encoder::set_packet_loss`]) is worth.
    pub fn set_inband_fec(&mut self, on: bool) -> Result<(), Error> {
        self.set(ffi::OPUS_SET_INBAND_FEC_REQUEST, c_int::from(on))
    }

    /// Whether packets carry a copy of the frame before.
    pub fn inband_fec(&self) -> Result<bool, Error> {
        self.get(ffi::OPUS_GET_INBAND_FEC_REQUEST).map(|on| on != 0)
    }

    /// Sets the share of packets expected to be lost, in percent from 0 to 100.
    pub fn set_packet_loss(&mut self, percent: u8) -> Result<(), Error> {
        self.set(ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST, c_int::from(percent))
    }

    /// The share of packets expected to be lost, in percent.
    pub fn packet_loss(&self) -> Result<u8, Error> {
        self.get(ffi::OPUS_GET_PACKET_LOSS_PERC_REQUEST)
            .map(|p| p.clamp(0, 100) as u8)
    }

    /// Whether silence and background noise are sent as rarely as the decoder allows.
    pub fn set_dtx(&mut self, on: bool) -> Result<(), Error> {
        self.set(ffi::OPUS_SET_DTX_REQUEST, c_int::from(on))
    }

    /// Whether silence is sent rarely.
    pub fn dtx(&self) -> Result<bool, Error> {
        self.get(ffi::OPUS_GET_DTX_REQUEST).map(|on| on != 0)
    }

    /// Whether the last frame was silence that need not be sent.
    pub fn in_dtx(&self) -> Result<bool, Error> {
        self.get(ffi::OPUS_GET_IN_DTX_REQUEST).map(|on| on != 0)
    }

    /// Tells the encoder what the audio is.
    pub fn set_signal(&mut self, signal: Signal) -> Result<(), Error> {
        let signal = match signal {
            Signal::Auto => ffi::OPUS_AUTO,
            Signal::Voice => ffi::OPUS_SIGNAL_VOICE,
            Signal::Music => ffi::OPUS_SIGNAL_MUSIC,
        };
        self.set(ffi::OPUS_SET_SIGNAL_REQUEST, signal)
    }

    /// What the encoder was told the audio is.
    pub fn signal(&self) -> Result<Signal, Error> {
        Ok(match self.get(ffi::OPUS_GET_SIGNAL_REQUEST)? {
            ffi::OPUS_SIGNAL_VOICE => Signal::Voice,
            ffi::OPUS_SIGNAL_MUSIC => Signal::Music,
            _ => Signal::Auto,
        })
    }

    /// Caps the bandwidth the encoder may use.
    pub fn set_max_bandwidth(&mut self, bandwidth: Bandwidth) -> Result<(), Error> {
        self.set(ffi::OPUS_SET_MAX_BANDWIDTH_REQUEST, bandwidth.c_int())
    }

    /// The bandwidth the encoder may use at most.
    pub fn max_bandwidth(&self) -> Result<Bandwidth, Error> {
        let value = self.get(ffi::OPUS_GET_MAX_BANDWIDTH_REQUEST)?;
        Bandwidth::from_c_int(value).ok_or(Error::Other(value))
    }

    /// How many samples per channel the decoded audio lags the encoded audio by.
    pub fn lookahead(&self) -> Result<usize, Error> {
        self.get(ffi::OPUS_GET_LOOKAHEAD_REQUEST).and_then(check)
    }

    /// Forgets the audio so far, as for a new stream, and keeps the settings.
    pub fn reset(&mut self) -> Result<(), Error> {
        // SAFETY: OPUS_RESET_STATE takes no argument.
        let code = unsafe { ffi::opus_encoder_ctl(self.raw.as_ptr(), ffi::OPUS_RESET_STATE) };
        check(code).map(drop)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: libopus made this encoder, and nothing uses it after this.
        unsafe { ffi::opus_encoder_destroy(self.raw.as_ptr()) };
    }
}

/// Turns packets into audio, and conceals or recovers the ones that did not come.
pub struct Decoder {
    raw: NonNull<ffi::OpusDecoder>,
    channels: Channels,
}

// SAFETY: as for the encoder, the decoder's state is its own.
unsafe impl Send for Decoder {}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

impl Decoder {
    /// A decoder giving 48 kHz audio of this many channels, whatever the packets carry.
    pub fn new(channels: Channels) -> Result<Self, Error> {
        let mut error: c_int = ffi::OPUS_OK;
        // SAFETY: the arguments are plain values and a pointer to a local for the error code.
        let raw =
            unsafe { ffi::opus_decoder_create(RATE as i32, channels.c_int(), &raw mut error) };
        match NonNull::new(raw) {
            Some(raw) if error == ffi::OPUS_OK => Ok(Self { raw, channels }),
            Some(raw) => {
                // SAFETY: libopus made this decoder and nothing else holds it.
                unsafe { ffi::opus_decoder_destroy(raw.as_ptr()) };
                Err(Error::from_code(error))
            }
            None => Err(Error::from_code(match error {
                ffi::OPUS_OK => ffi::OPUS_ALLOC_FAIL,
                error => error,
            })),
        }
    }

    /// The channels the decoder gives.
    pub fn channels(&self) -> Channels {
        self.channels
    }

    fn run(&mut self, packet: &[u8], pcm: &mut [f32], fec: bool) -> Result<usize, Error> {
        let len = i32::try_from(packet.len()).map_err(|_| Error::InvalidPacket)?;
        let data = if packet.is_empty() {
            std::ptr::null()
        } else {
            packet.as_ptr()
        };
        // SAFETY: `data` is null or holds `len` bytes, and libopus writes at most `frame_size`
        // samples per channel to `pcm`, which holds that many.
        let decoded = unsafe {
            ffi::opus_decode_float(
                self.raw.as_ptr(),
                data,
                len,
                pcm.as_mut_ptr(),
                frame_size(pcm.len(), self.channels),
                c_int::from(fec),
            )
        };
        check(decoded)
    }

    /// Decodes a packet into `pcm`; returns how many samples per channel it held.
    ///
    /// `pcm` must hold the packet's whole duration: [`MAX_FRAME`] samples per channel hold any.
    /// An empty packet is [`Error::InvalidPacket`]; conceal its frame instead.
    pub fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
        if packet.is_empty() {
            return Err(Error::InvalidPacket);
        }
        self.run(packet, pcm, false)
    }

    /// Decodes the frame before `next`, which did not come, from the copy `next` carries; or
    /// conceals it if `next` carries none. Decode `next` itself afterwards.
    ///
    /// `pcm` must be exactly the missing frame's length, not a buffer for any frame: the
    /// decoder fills all of it.
    pub fn recover(&mut self, next: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
        if next.is_empty() {
            return Err(Error::InvalidPacket);
        }
        self.run(next, pcm, true)
    }

    /// Conceals a frame whose packet did not come, from the audio before it. `pcm` is exactly the
    /// frame's length, which must be a multiple of 2.5 ms: the decoder fills all of it.
    pub fn conceal(&mut self, pcm: &mut [f32]) -> Result<usize, Error> {
        self.run(&[], pcm, false)
    }

    /// The length of the last frame decoded, recovered or concealed, in samples per channel.
    pub fn last_duration(&self) -> Result<usize, Error> {
        let mut value: c_int = 0;
        // SAFETY: a get request takes a pointer to one opus_int32, which libopus writes.
        let code = unsafe {
            ffi::opus_decoder_ctl(
                self.raw.as_ptr(),
                ffi::OPUS_GET_LAST_PACKET_DURATION_REQUEST,
                &raw mut value,
            )
        };
        check(code).and_then(|_| check(value))
    }

    /// Forgets the audio so far, as for a new stream.
    pub fn reset(&mut self) -> Result<(), Error> {
        // SAFETY: OPUS_RESET_STATE takes no argument.
        let code = unsafe { ffi::opus_decoder_ctl(self.raw.as_ptr(), ffi::OPUS_RESET_STATE) };
        check(code).map(drop)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: libopus made this decoder, and nothing uses it after this.
        unsafe { ffi::opus_decoder_destroy(self.raw.as_ptr()) };
    }
}

/// What a packet holds, read from its framing without decoding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    /// Samples per channel, over all its frames.
    pub samples: usize,
    /// Frames, from 1 to 48.
    pub frames: usize,
    /// The channels it was encoded with.
    pub channels: Channels,
    /// The spectrum it carries.
    pub bandwidth: Bandwidth,
    /// Whether it carries a copy of the frame before, for [`Decoder::recover`].
    pub fec: bool,
}

impl Packet {
    /// Reads a packet's table of contents and frame lengths, refusing a packet whose framing
    /// [`Decoder::decode`] would refuse too.
    pub fn parse(packet: &[u8]) -> Result<Self, Error> {
        let len = i32::try_from(packet.len()).map_err(|_| Error::InvalidPacket)?;
        if packet.is_empty() {
            return Err(Error::InvalidPacket);
        }
        let data: *const c_uchar = packet.as_ptr();
        // SAFETY: `data` holds `len` bytes, at least one.
        let samples = unsafe { ffi::opus_packet_get_nb_samples(data, len, RATE as i32) };
        let mut sizes = [0i16; 48];
        // SAFETY: `data` holds `len` bytes; libopus writes up to 48 frame sizes to `sizes`, and
        // takes null for the outputs it is not asked for.
        let frames = unsafe {
            ffi::opus_packet_parse(
                data,
                len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                sizes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        // SAFETY: as above; this reads the first byte.
        let channels = unsafe { ffi::opus_packet_get_nb_channels(data) };
        // SAFETY: as above; this reads the first byte.
        let bandwidth = unsafe { ffi::opus_packet_get_bandwidth(data) };
        // SAFETY: as above.
        let fec = unsafe { ffi::opus_packet_has_lbrr(data, len) };
        Ok(Self {
            samples: check(samples)?,
            frames: check(frames)?,
            channels: match check(channels)? {
                1 => Channels::Mono,
                _ => Channels::Stereo,
            },
            bandwidth: Bandwidth::from_c_int(bandwidth).ok_or(Error::InvalidPacket)?,
            fec: check(fec)? != 0,
        })
    }
}
