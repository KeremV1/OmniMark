//! Cuts 16 kHz audio into pieces at quiet places, so a recording never has to fit in memory.

use crate::resample::RATE;

const SECOND: usize = RATE as usize;
/// Longest piece handed to the engine.
pub const MAX_CHUNK: usize = 120 * SECOND;
/// The cut is searched in this last part of a full piece.
const SEARCH: usize = 60 * SECOND;
pub const WINDOW: usize = SECOND / 2;
const HOP: usize = SECOND / 10;

#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub start_ms: u64,
    pub samples: Vec<f32>,
}

#[derive(Default)]
pub struct Chunker {
    buffer: Vec<f32>,
    /// Samples already handed out.
    done: u64,
}

pub fn samples_to_ms(samples: u64) -> u64 {
    samples * 1000 / u64::from(RATE)
}

impl Chunker {
    pub fn push(&mut self, samples: &[f32]) -> Vec<Chunk> {
        self.buffer.extend_from_slice(samples);
        let mut chunks = Vec::new();
        while self.buffer.len() >= MAX_CHUNK {
            let cut = quietest(&self.buffer[MAX_CHUNK - SEARCH..MAX_CHUNK]) + MAX_CHUNK - SEARCH;
            let rest = self.buffer.split_off(cut);
            chunks.push(self.take(rest));
        }
        chunks
    }

    pub fn finish(&mut self) -> Option<Chunk> {
        (!self.buffer.is_empty()).then(|| self.take(Vec::new()))
    }

    fn take(&mut self, rest: Vec<f32>) -> Chunk {
        let samples = std::mem::replace(&mut self.buffer, rest);
        let start_ms = samples_to_ms(self.done);
        self.done += samples.len() as u64;
        Chunk { start_ms, samples }
    }
}

/// Middle of the quietest half second.
pub fn quietest(samples: &[f32]) -> usize {
    if samples.len() < WINDOW {
        return samples.len() / 2;
    }
    let energy =
        |start: usize| -> f32 { samples[start..start + WINDOW].iter().map(|s| s * s).sum() };
    let start = (0..=samples.len() - WINDOW)
        .step_by(HOP)
        .min_by(|a, b| energy(*a).total_cmp(&energy(*b)))
        .unwrap_or(0);
    start + WINDOW / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_in_the_pause_and_loses_nothing() {
        let mut input = vec![0.3_f32; 200 * SECOND];
        input[90 * SECOND..91 * SECOND].fill(0.0);
        let mut chunker = Chunker::default();
        let mut chunks = Vec::new();
        for part in input.chunks(7_777) {
            chunks.extend(chunker.push(part));
        }
        chunks.extend(chunker.finish());
        assert_eq!(chunks.len(), 2);
        assert!(
            (90_000..=91_000).contains(&chunks[1].start_ms),
            "{}",
            chunks[1].start_ms
        );
        let joined: Vec<f32> = chunks.into_iter().flat_map(|c| c.samples).collect();
        assert_eq!(joined, input);
    }

    #[test]
    fn speech_without_a_pause_is_still_cut() {
        let mut chunker = Chunker::default();
        let chunks = chunker.push(&vec![0.3; 400 * SECOND]);
        assert!(chunks.iter().all(|c| c.samples.len() <= MAX_CHUNK));
        assert!(chunks.len() >= 3);
        assert!(Chunker::default().finish().is_none());
    }
}
