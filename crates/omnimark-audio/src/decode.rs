//! Opens an audio file and streams it as mono samples at the file's own rate.

use std::fs::File;
use std::path::Path;

use omnimark_core::audio::{AudioError, AudioErrorKind};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTag};

pub struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    interleaved: Vec<f32>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Known length, for the progress only.
    pub seconds: Option<f64>,
}

pub enum Block {
    Samples {
        rate: u32,
    },
    End,
    /// Unreadable data; everything before it was delivered.
    Broken(String),
}

fn error(kind: AudioErrorKind, message: impl ToString) -> AudioError {
    AudioError::new(kind, message.to_string())
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, AudioError> {
        let file = File::open(path).map_err(|e| error(AudioErrorKind::Io, e))?;
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(&extension.to_ascii_lowercase());
        }
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            // The file already looks like audio, so an unreadable container means damage. Codecs
            // without a decoder (Opus) get past this point and fail below.
            .map_err(|e| error(AudioErrorKind::Corrupt, e))?;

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
                    *slot = Some(value);
                }
            }
        }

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
        let seconds = match (track.num_frames, params.sample_rate) {
            (Some(frames), Some(rate)) if rate > 0 => Some(frames as f64 / f64::from(rate)),
            _ => None,
        };
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| error(AudioErrorKind::UnsupportedFormat, e))?;
        let track = track.id;
        Ok(Self {
            format,
            decoder,
            track,
            interleaved: Vec::new(),
            title,
            artist,
            album,
            seconds,
        })
    }

    /// Replaces `mono` with the next block. Damaged packets are skipped.
    pub fn next(&mut self, mono: &mut Vec<f32>) -> Block {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                // A chained stream starts over with new tracks: treat it as the end.
                Ok(None) | Err(Error::ResetRequired) => return Block::End,
                Err(e) => return Block::Broken(e.to_string()),
            };
            if packet.track_id != self.track {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
                Err(e) => return Block::Broken(e.to_string()),
            };
            let rate = decoded.spec().rate();
            let frames = decoded.frames();
            if frames == 0 || rate == 0 {
                continue;
            }
            self.interleaved.clear();
            decoded.copy_to_vec_interleaved(&mut self.interleaved);
            let channels = self.interleaved.len() / frames;
            mono.clear();
            mono.extend(
                self.interleaved
                    .chunks_exact(channels)
                    .map(|frame| frame.iter().sum::<f32>() / channels as f32),
            );
            return Block::Samples { rate };
        }
    }
}
