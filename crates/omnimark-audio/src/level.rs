//! Raises quiet passages to a normal speech level and finds pieces with no sound at all.

use crate::resample::RATE;

const BLOCK: usize = RATE as usize / 2;
/// A block takes the loudest level of this many neighbours on each side, so the short pauses
/// inside speech are not raised.
const NEIGHBOURS: usize = 4;
const TARGET_DB: f32 = -23.0;
/// Below this there is no speech to save, only noise.
const SILENCE_DB: f32 = -65.0;
const MAX_GAIN_DB: f32 = 36.0;

fn db(samples: &[f32]) -> f32 {
    let mean = samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32;
    10.0 * (mean + 1e-12).log10()
}

/// True when no half second is louder than the silence limit.
pub fn is_silent(samples: &[f32]) -> bool {
    samples.chunks(BLOCK).all(|block| db(block) < SILENCE_DB)
}

/// Raises quiet passages in place; normal and loud ones stay as they are.
pub fn raise_quiet(samples: &mut [f32]) {
    let levels: Vec<f32> = samples.chunks(BLOCK).map(db).collect();
    let gains: Vec<f32> = (0..levels.len())
        .map(|i| {
            let from = i.saturating_sub(NEIGHBOURS);
            let to = (i + NEIGHBOURS + 1).min(levels.len());
            let level = levels[from..to].iter().copied().fold(f32::MIN, f32::max);
            if level < SILENCE_DB {
                return 1.0;
            }
            10f32.powf((TARGET_DB - level).clamp(0.0, MAX_GAIN_DB) / 20.0)
        })
        .collect();
    if gains.iter().all(|gain| *gain == 1.0) {
        return;
    }
    for (index, sample) in samples.iter_mut().enumerate() {
        // Linear between block centres, so the level never jumps.
        let position = (index as f32 / BLOCK as f32 - 0.5).clamp(0.0, (gains.len() - 1) as f32);
        let left = position as usize;
        let right = (left + 1).min(gains.len() - 1);
        let gain = gains[left] + (gains[right] - gains[left]) * position.fract();
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amplitude: f32, seconds: usize) -> Vec<f32> {
        (0..seconds * RATE as usize)
            .map(|i| (i as f32 * 0.17).sin() * amplitude)
            .collect()
    }

    #[test]
    fn raises_a_quiet_passage_and_leaves_the_normal_one() {
        let mut samples = tone(0.12, 10);
        samples.extend(tone(0.002, 10));
        let before = samples.clone();
        raise_quiet(&mut samples);
        assert_eq!(samples[..6 * RATE as usize], before[..6 * RATE as usize]);
        assert!((db(&samples[16 * RATE as usize..]) - TARGET_DB).abs() < 1.0);
        assert!(samples.iter().all(|s| s.abs() <= 1.0));
    }

    #[test]
    fn silence_is_found_and_never_raised() {
        let mut samples = tone(0.0003, 3);
        let before = samples.clone();
        assert!(is_silent(&samples));
        raise_quiet(&mut samples);
        assert_eq!(samples, before);
        assert!(!is_silent(&tone(0.002, 3)));
        assert!(is_silent(&[]));
    }
}
