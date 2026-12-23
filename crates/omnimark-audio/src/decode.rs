//! Opens an audio file and streams it as mono samples at the file's own rate. Audio that cannot be
//! read is replaced with silence where its place is known, so everything after it keeps its time.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::OnceLock;

use omnimark_core::audio::{AudioError, AudioErrorKind};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::{
    FORMAT_ID_FLAC, FORMAT_ID_MP3, FORMAT_ID_OGG, FORMAT_ID_WAVE,
};
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::{MetadataOptions, StandardTag};
use symphonia::core::packet::Packet;
use symphonia::core::units::Duration;
use symphonia_adapter_libopus::OpusDecoder;

/// Sample rates outside this range come from a damaged header.
const RATES: std::ops::RangeInclusive<u32> = 1_000..=768_000;
/// Seconds between two packets that rounding can explain.
const GAP_TOLERANCE: f64 = 0.02;
/// Seconds that may be missing at the end: some encoders count a few frames too many.
const END_TOLERANCE: f64 = 0.25;
/// Seconds of silence put into one file at most, so a wrong timestamp cannot create hours of it.
const MAX_SILENCE: f64 = 30.0 * 60.0;
/// Silence is handed out in blocks of this many samples.
const SILENCE_BLOCK: u64 = 65_536;

pub struct Source {
    format: Box<dyn FormatReader>,
    stream: Stream,
    /// The stated length is exact, not an estimate from the bit rate.
    exact_length: bool,
    /// End time of an Ogg file's last page, in timestamp units, if the file ends with that page.
    last_page: Option<u64>,
    interleaved: Vec<f32>,
    /// Samples of silence to hand out before `held`.
    silence: u64,
    /// Decoded samples waiting behind the silence, and their rate.
    held: Vec<f32>,
    rate: u32,
    silence_left: f64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Known length, for the progress only.
    pub seconds: Option<f64>,
    /// The first reason why some audio could not be read.
    pub damage: Option<String>,
}

/// The track being decoded. A chained Ogg file has one after the other.
struct Stream {
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    /// Seconds per timestamp unit.
    unit: f64,
    /// Stated end in seconds.
    end: Option<f64>,
    /// End of the audio decoded so far, in seconds.
    position: Option<f64>,
}

fn error(kind: AudioErrorKind, message: impl ToString) -> AudioError {
    AudioError::new(kind, message.to_string())
}

/// The disk or the network failed, as opposed to a file that ends early or contains nonsense.
fn is_read_error(e: &Error) -> bool {
    matches!(e, Error::IoError(e) if e.raw_os_error().is_some())
}

fn probe(media: Box<dyn MediaSource>, hint: &Hint) -> Result<Box<dyn FormatReader>, Error> {
    symphonia::default::get_probe().probe(
        hint,
        MediaSourceStream::new(media, Default::default()),
        FormatOptions::default(),
        MetadataOptions::default(),
    )
}

/// Symphonia's own decoders and libopus.
fn codecs() -> &'static CodecRegistry {
    static CODECS: OnceLock<CodecRegistry> = OnceLock::new();
    CODECS.get_or_init(|| {
        let mut codecs = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut codecs);
        codecs.register_audio_decoder::<OpusDecoder>();
        codecs
    })
}

/// The end time stated in the last page of an Ogg file, or `None` if the file is cut inside a page
/// or a packet.
fn last_ogg_page(file: &mut (impl Read + Seek)) -> std::io::Result<Option<u64>> {
    const HEADER: usize = 27;
    const MAX_PAGE: u64 = (HEADER + 255 + 255 * 255) as u64;
    let length = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(length.saturating_sub(MAX_PAGE)))?;
    let mut tail = Vec::new();
    file.take(MAX_PAGE).read_to_end(&mut tail)?;
    let ends_with_page = |at: usize| {
        let page = &tail[at..];
        let header = page.get(..HEADER).filter(|h| h.starts_with(b"OggS"))?;
        let sizes = page.get(HEADER..HEADER + usize::from(header[26]))?;
        let body: usize = sizes.iter().map(|s| usize::from(*s)).sum();
        // A size of 255 means that the packet goes on in the next page.
        let whole = HEADER + sizes.len() + body == page.len() && *sizes.last()? < 255;
        let end = u64::from_le_bytes(header[6..14].try_into().ok()?);
        (whole && end != u64::MAX).then_some(end)
    };
    Ok((0..tail.len()).rev().find_map(ends_with_page))
}

impl Stream {
    fn open(format: &dyn FormatReader) -> Result<Self, AudioError> {
        let no_codec = || {
            error(
                AudioErrorKind::UnsupportedFormat,
                "no supported audio track",
            )
        };
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(no_codec)?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(no_codec)?;
        let decoder = codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| error(AudioErrorKind::UnsupportedFormat, e))?;
        // An MP4 file states the rate twice, and the decoder follows the inner one.
        let rates = [params.sample_rate, decoder.codec_params().sample_rate];
        if rates.iter().flatten().any(|r| !RATES.contains(r)) {
            return Err(error(AudioErrorKind::Corrupt, "impossible sample rate"));
        }
        let unit = match (track.time_base, params.sample_rate) {
            (Some(base), _) => f64::from(base.numer.get()) / f64::from(base.denom.get()),
            (None, Some(rate)) => 1.0 / f64::from(rate),
            (None, None) => return Err(no_codec()),
        };
        Ok(Self {
            decoder,
            track: track.id,
            unit,
            end: track.duration.map(|d| d.get() as f64 * unit),
            position: None,
        })
    }
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, AudioError> {
        let open = || File::open(path).map_err(|e| error(AudioErrorKind::Io, e));
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(&extension.to_ascii_lowercase());
        }
        let mut source = Self::from_media(Box::new(open()?), &hint)?;
        if source.is_mp3() {
            // Without a frame count in the file symphonia estimates the length, but only if it can
            // seek. So a length seen without seeking is the exact one.
            let format = probe(Box::new(ReadOnlySource::new(open()?)), &hint);
            source.exact_length = format.is_ok_and(|f| {
                f.default_track(TrackType::Audio)
                    .is_some_and(|t| t.duration.is_some())
            });
        }
        if source.format.format_info().format == FORMAT_ID_OGG {
            source.last_page =
                last_ogg_page(&mut open()?).map_err(|e| error(AudioErrorKind::Io, e))?;
        }
        Ok(source)
    }

    fn from_media(media: Box<dyn MediaSource>, hint: &Hint) -> Result<Self, AudioError> {
        // The file already looks like audio, so an unreadable container means damage. Codecs
        // without a decoder (Opus) get past this point and fail in `Stream::open`.
        let mut format = probe(media, hint).map_err(|e| {
            let kind = if is_read_error(&e) {
                AudioErrorKind::Io
            } else {
                AudioErrorKind::Corrupt
            };
            error(kind, e)
        })?;

        /// Characters kept of a title, artist or album.
        const MAX_TAG: usize = 500;
        let (mut title, mut artist, mut album) = (None, None, None);
        if let Some(revision) = format.metadata().skip_to_latest() {
            for tag in &revision.media.tags {
                let (slot, value) = match &tag.std {
                    Some(StandardTag::TrackTitle(v)) => (&mut title, v),
                    Some(StandardTag::Artist(v)) => (&mut artist, v),
                    Some(StandardTag::Album(v)) => (&mut album, v),
                    _ => continue,
                };
                let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
                if slot.is_none() && !value.is_empty() {
                    *slot = Some(value.chars().take(MAX_TAG).collect());
                }
            }
        }

        let stream = Stream::open(format.as_ref())?;
        Ok(Self {
            exact_length: format.format_info().format != FORMAT_ID_MP3,
            last_page: None,
            seconds: stream.end,
            format,
            stream,
            interleaved: Vec::new(),
            silence: 0,
            held: Vec::new(),
            rate: 0,
            silence_left: MAX_SILENCE,
            title,
            artist,
            album,
            damage: None,
        })
    }

    fn is_mp3(&self) -> bool {
        self.format.format_info().format == FORMAT_ID_MP3
    }

    fn damaged(&mut self, reason: impl ToString) {
        self.damage.get_or_insert_with(|| reason.to_string());
    }

    /// Replaces `mono` with the next block and returns its rate, or `None` at the end. Unreadable
    /// audio is noted in `damage`; only a failing disk is an error.
    pub fn next(&mut self, mono: &mut Vec<f32>) -> Result<Option<u32>, AudioError> {
        if self.silence == 0 && self.held.is_empty() && !self.read()? {
            return Ok(None);
        }
        if self.silence > 0 {
            let block = self.silence.min(SILENCE_BLOCK);
            self.silence -= block;
            mono.clear();
            mono.resize(block as usize, 0.0);
        } else {
            std::mem::swap(mono, &mut self.held);
            self.held.clear();
        }
        Ok(Some(self.rate))
    }

    /// Fills `held`, and `silence` if audio is missing before it. False at the end.
    fn read(&mut self) -> Result<bool, AudioError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.check_end();
                    return Ok(false);
                }
                // A chained stream starts over with new tracks.
                Err(Error::ResetRequired) => {
                    self.check_end();
                    match Stream::open(self.format.as_ref()) {
                        Ok(stream) => self.stream = stream,
                        Err(e) => {
                            self.damaged(e);
                            return Ok(false);
                        }
                    }
                    continue;
                }
                Err(e) if is_read_error(&e) => return Err(error(AudioErrorKind::Io, e)),
                // A WAV written to a pipe states no length: it ends where the file ends.
                Err(Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof
                        && self.stream.end.is_none()
                        && self.format.format_info().format == FORMAT_ID_WAVE =>
                {
                    return Ok(false)
                }
                // WhatsApp does not mark the last page of a voice message as the last.
                Err(Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof && self.read_last_page() =>
                {
                    return Ok(false)
                }
                Err(e) => {
                    self.damaged(e);
                    return Ok(false);
                }
            };
            if packet.track_id == self.stream.track && self.decode(packet) {
                return Ok(true);
            }
        }
    }

    /// Decodes into `held`. False if the packet gives no samples; if it is damaged, the next good
    /// one finds a gap before it.
    fn decode(&mut self, mut packet: Packet) -> bool {
        let start = packet.pts.get() as f64 * self.stream.unit;
        // An Ogg packet does not count its first samples if they are to be dropped.
        let dropped = if self.is_mp3() {
            0
        } else {
            packet.trim_start.get()
        };
        let end = start + (packet.dur.get() + dropped) as f64 * self.stream.unit;
        // A FLAC file starts at zero; a recorded Ogg stream may start anywhere.
        let first = if self.format.format_info().format == FORMAT_ID_FLAC {
            0.0
        } else {
            start
        };
        let position = *self.stream.position.get_or_insert(first);
        // Symphonia cuts an MP3 at the stated length. That loses audio if the length is only an
        // estimate or belongs to the first of several joined files.
        if self.is_mp3() && (!self.exact_length || self.stream.end.is_some_and(|e| start >= e)) {
            packet.trim_end = Duration::ZERO;
        }
        let Ok(decoded) = self.stream.decoder.decode(&packet) else {
            return false;
        };
        let rate = decoded.spec().rate();
        let frames = decoded.frames();
        if frames > 0 {
            self.interleaved.clear();
            decoded.copy_to_vec_interleaved(&mut self.interleaved);
            let channels = decoded.spec().channels().count();
            self.held.extend(
                self.interleaved
                    .chunks_exact(channels)
                    .map(|frame| frame.iter().sum::<f32>() / channels as f32),
            );
            self.rate = rate;
        }

        let gap = start - position;
        if gap > GAP_TOLERANCE {
            self.damaged("some audio is missing");
            if gap > self.silence_left {
                return frames > 0;
            }
            self.silence_left -= gap;
            self.silence += (gap * f64::from(rate)) as u64;
        }
        self.stream.position = Some(position.max(end));
        frames > 0
    }

    /// An Ogg file ends with a whole page, and the audio was read up to its end.
    fn read_last_page(&self) -> bool {
        let position = self.stream.position.unwrap_or(0.0);
        self.last_page
            .is_some_and(|end| end as f64 * self.stream.unit - position <= END_TOLERANCE)
    }

    /// Notes audio missing at the end of the current stream.
    fn check_end(&mut self) {
        let position = self.stream.position.unwrap_or(0.0);
        let early = |end| end - position > END_TOLERANCE;
        if self.exact_length && self.stream.end.is_some_and(early) {
            self.damaged("the audio ends early");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const SECONDS: f64 = 6.44;

    fn fixture(name: &str) -> Vec<u8> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
        std::fs::read(folder.join(name)).unwrap()
    }

    /// Reads a file to the end: seconds of audio, seconds of inserted silence, damage.
    fn read(name: &str, bytes: &[u8]) -> (f64, f64, bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let mut source = Source::open(&path).unwrap();
        let (mut mono, mut seconds, mut silence) = (Vec::new(), 0.0, 0.0);
        while let Some(rate) = source.next(&mut mono).unwrap() {
            let length = mono.len() as f64 / f64::from(rate);
            seconds += length;
            if mono.iter().all(|s| *s == 0.0) {
                silence += length;
            }
        }
        (seconds, silence, source.damage.is_some())
    }

    fn overwrite(bytes: &mut [u8], from: f64, to: f64) {
        let at = |part: f64| (bytes.len() as f64 * part) as usize;
        let (from, to) = (at(from), at(to));
        bytes[from..to].fill(0x55);
    }

    #[track_caller]
    fn near(seconds: f64, expected: f64) {
        assert!((seconds - expected).abs() < 0.15, "{seconds} {expected}");
    }

    const INTACT: [(&str, &str); 7] = [
        ("a.wav", "markitdown/files/test.wav"),
        ("a.mp3", "markitdown/files/test.mp3"),
        ("a.m4a", "markitdown/files/test.m4a"),
        ("b.m4a", "audio/alac.m4a"),
        ("a.flac", "audio/count.flac"),
        ("a.ogg", "audio/count.ogg"),
        ("a.opus", "audio/opus.opus"),
    ];

    #[test]
    fn an_intact_file_is_never_called_damaged() {
        for (name, file) in INTACT {
            let (seconds, _, damaged) = read(name, &fixture(file));
            near(seconds, SECONDS);
            assert!(!damaged, "{file}");
        }
    }

    #[test]
    fn a_hole_is_reported_and_later_audio_keeps_its_time() {
        // An MP3 has no timestamps, and PCM has no structure that damage could break.
        for (name, file) in &INTACT[2..] {
            let mut bytes = fixture(file);
            overwrite(&mut bytes, 0.3, 0.6);
            let (seconds, silence, damaged) = read(name, &bytes);
            assert!(damaged, "{file}");
            near(seconds, SECONDS);
            assert!(silence > 1.0, "{file}: {silence}");
        }
    }

    #[test]
    fn an_mp3_shorter_than_it_says_is_reported() {
        let whole = fixture("markitdown/files/test.mp3");
        let mut hole = whole.clone();
        overwrite(&mut hole, 0.3, 0.6);
        assert!(read("a.mp3", &hole).2);
        let (seconds, _, damaged) = read("a.mp3", &whole[..whole.len() / 2]);
        assert!(damaged && seconds < 4.0);
    }

    #[test]
    fn an_estimated_mp3_length_proves_nothing_and_cuts_nothing() {
        let bytes = fixture("markitdown/files/test.mp3");
        let tag = bytes.windows(4).position(|w| w == b"Info").unwrap();
        // The frames after the one with the exact count.
        let start = tag - 36;
        let next = bytes[tag..].windows(2).position(|w| w == [0xff, 0xfb]);
        let audio = &bytes[tag + next.unwrap()..];

        // Junk at the end makes the estimate far too long.
        let mut long = audio.to_vec();
        long.resize(audio.len() * 2, 0);
        let (seconds, _, damaged) = read("a.mp3", &long);
        near(seconds, SECONDS);
        assert!(!damaged);

        // Silent frames of 320 kbit/s at the start make it far too short.
        let mut frame = bytes[start..start + 4].to_vec();
        frame[2] = 0xe4;
        frame.resize(960, 0);
        let short = [frame.repeat(20), audio.to_vec()].concat();
        let (seconds, _, damaged) = read("a.mp3", &short);
        near(seconds, SECONDS + 20.0 * 0.024);
        assert!(!damaged);
    }

    #[test]
    fn joined_files_are_read_to_the_end() {
        for (name, file) in [
            ("a.mp3", "markitdown/files/test.mp3"),
            ("a.ogg", "audio/count.ogg"),
            ("a.opus", "audio/opus.opus"),
        ] {
            let one = fixture(file);
            let (seconds, _, damaged) = read(name, &[one.clone(), one].concat());
            near(seconds, 2.0 * SECONDS);
            assert!(!damaged, "{file}");
        }
    }

    #[test]
    fn a_missing_start_or_end_is_reported() {
        let flac = fixture("audio/count.flac");
        let mut no_start = flac.clone();
        let length = flac.len() as f64;
        // The first frame, with its header, follows the metadata blocks.
        overwrite(&mut no_start, 8_288.0 / length, 0.3);
        let (seconds, _, damaged) = read("a.flac", &no_start);
        near(seconds, SECONDS);
        assert!(damaged);
        for (name, file) in INTACT.into_iter().filter(|(n, _)| !n.ends_with("m4a")) {
            let bytes = fixture(file);
            let (seconds, _, damaged) = read(name, &bytes[..bytes.len() * 7 / 10]);
            assert!(damaged && seconds < 5.0, "{file}: {seconds}");
        }
    }

    #[test]
    fn an_ogg_file_without_an_end_mark_is_intact_if_its_last_page_is() {
        for (name, file) in [("a.ogg", "audio/count.ogg"), ("a.opus", "audio/opus.opus")] {
            let whole = fixture(file);
            let pages: Vec<_> = (0..whole.len())
                .filter(|at| whole[*at..].starts_with(b"OggS"))
                .collect();
            // Only the last page has the mark, so the file without that page has none.
            let last = *pages.last().unwrap();
            let bytes = &whole[..last];
            let (seconds, _, damaged) = read(name, bytes);
            assert!(!damaged && seconds > 3.0, "{file}: {seconds}");

            assert!(read(name, &bytes[..last - 1]).2, "{file}: cut in a page");
            let mut broken = bytes.to_vec();
            broken[last - 1] ^= 1;
            assert!(read(name, &broken).2, "{file}: unreadable last page");
        }
    }

    #[test]
    fn a_wav_without_a_stated_length_is_intact() {
        let mut bytes = fixture("markitdown/files/test.wav");
        let data = bytes.windows(4).position(|w| w == b"data").unwrap();
        bytes[4..8].fill(0xff);
        bytes[data + 4..data + 8].fill(0xff);
        let (seconds, _, damaged) = read("a.wav", &bytes);
        near(seconds, SECONDS);
        assert!(!damaged);
    }

    #[test]
    fn an_impossible_sample_rate_is_corrupt() {
        let refused = |bytes: Vec<u8>| {
            let source = Source::from_media(Box::new(Cursor::new(bytes)), &Hint::new());
            let reason = error(AudioErrorKind::Corrupt, "impossible sample rate");
            source.is_err_and(|e| e == reason)
        };
        let wav = fixture("markitdown/files/test.wav");
        let format = wav.windows(4).position(|w| w == b"fmt ").unwrap();
        for rate in [1_u32, 4_294_967_291] {
            let mut bytes = wav.clone();
            bytes[format + 12..format + 16].copy_from_slice(&rate.to_le_bytes());
            assert!(refused(bytes), "{rate}");
        }
        // The last AAC header inside the M4A file: type 2, a rate written out in 24 bits, two
        // channels. It is three bytes longer, and its length takes one byte instead of four.
        let mut m4a = fixture("markitdown/files/test.m4a");
        let header = [0x05, 0x80, 0x80, 0x80, 0x02, 0x11, 0x90];
        let at = m4a.windows(7).rposition(|w| w == header).unwrap();
        let written_out = (2_u64 << 35) | (15 << 31) | (16_777_213 << 7) | (2 << 3);
        m4a[at + 1] = 5;
        m4a[at + 2..at + 7].copy_from_slice(&written_out.to_be_bytes()[3..]);
        assert!(refused(m4a));
    }

    /// Fails like a drive that was pulled out, after `left` more bytes.
    struct Unplugged {
        data: Cursor<Vec<u8>>,
        left: usize,
    }

    impl Read for Unplugged {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if self.left == 0 {
                return Err(std::io::Error::from_raw_os_error(5));
            }
            let end = buffer.len().min(self.left);
            let count = self.data.read(&mut buffer[..end])?;
            self.left -= count;
            Ok(count)
        }
    }

    impl Seek for Unplugged {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.data.seek(to)
        }
    }

    impl MediaSource for Unplugged {
        fn is_seekable(&self) -> bool {
            true
        }
        fn byte_len(&self) -> Option<u64> {
            Some(self.data.get_ref().len() as u64)
        }
    }

    #[test]
    fn a_failing_drive_is_a_read_error_not_damage() {
        let kind = |result: Result<_, AudioError>| match result {
            Err(AudioError::Engine { kind, .. }) => kind,
            _ => panic!("no error"),
        };
        let bytes = fixture("markitdown/files/test.wav");
        let media = |left| {
            let data = Cursor::new(bytes.clone());
            Box::new(Unplugged { data, left })
        };
        let at_start = Source::from_media(media(0), &Hint::new()).map(|_| ());
        assert_eq!(kind(at_start), AudioErrorKind::Io);
        let mut source = Source::from_media(media(600_000), &Hint::new()).unwrap();
        let mut mono = Vec::new();
        let result = loop {
            match source.next(&mut mono) {
                Ok(Some(_)) => {}
                other => break other.map(|_| ()),
            }
        };
        assert_eq!(kind(result), AudioErrorKind::Io);
    }
}
