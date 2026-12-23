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
/// The peak limit follows the sound in steps of 10 ms.
const STEP: usize = RATE as usize / 100;
const PEAK: f32 = 0.99;
const STEADY_DB: f32 = 10.0;

fn db(samples: &[f32]) -> f32 {
    let mean = samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32;
    10.0 * (mean + 1e-12).log10()
}

/// Level of one block. A tap or click is loud but short: a level that less than a tenth of the
/// block reaches does not count.
fn steady_db(block: &[f32]) -> f32 {
    let mut steps: Vec<f32> = block.chunks(STEP).map(db).collect();
    steps.sort_by(f32::total_cmp);
    db(block).min(steps[(steps.len() - 1) * 9 / 10])
}

/// Linear between the centres of blocks, so the value never jumps.
fn between(values: &[f32], block: usize, index: usize) -> f32 {
    let position = (index as f32 / block as f32 - 0.5).clamp(0.0, (values.len() - 1) as f32);
    let left = position as usize;
    let right = (left + 1).min(values.len() - 1);
    values[left] + (values[right] - values[left]) * position.fract()
}

/// The largest value among each entry and its `reach` neighbours on both sides.
fn loudest_near(values: &[f32], reach: usize) -> Vec<f32> {
    (0..values.len())
        .map(|i| {
            let near = &values[i.saturating_sub(reach)..(i + reach + 1).min(values.len())];
            near.iter().copied().fold(f32::MIN, f32::max)
        })
        .collect()
}

/// True when no half second is louder than the silence limit.
pub fn is_silent(samples: &[f32]) -> bool {
    samples.chunks(BLOCK).all(|block| db(block) < SILENCE_DB)
}

/// True when the sound is about equally loud all the time, like noise. Speech has pauses: clean
/// speech varies by 17 dB and more, noise by 7 dB and less.
pub fn is_steady(samples: &[f32]) -> bool {
    let mut levels: Vec<f32> = samples.chunks(10 * STEP).map(db).collect();
    levels.sort_by(f32::total_cmp);
    let at = |percent: usize| levels[(levels.len() - 1) * percent / 100];
    levels.is_empty() || at(95) - at(5) < STEADY_DB
}

/// Raises quiet passages in place, never so far that a peak is cut off; normal and loud ones stay
/// as they are.
pub fn raise_quiet(samples: &mut [f32]) {
    let levels: Vec<f32> = samples.chunks(BLOCK).map(steady_db).collect();
    let gains: Vec<f32> = loudest_near(&levels, NEIGHBOURS)
        .into_iter()
        .map(|level| {
            if level < SILENCE_DB {
                return 1.0;
            }
            10f32.powf((TARGET_DB - level).clamp(0.0, MAX_GAIN_DB) / 20.0)
        })
        .collect();
    if gains.iter().all(|gain| *gain == 1.0) {
        return;
    }
    let peaks: Vec<f32> = samples
        .chunks(STEP)
        .map(|step| step.iter().fold(0.0, |peak: f32, s| peak.max(s.abs())))
        .collect();
    let limits: Vec<f32> = loudest_near(&peaks, 1)
        .into_iter()
        .map(|peak| (PEAK / peak.max(1e-6)).max(1.0))
        .collect();
    for (index, sample) in samples.iter_mut().enumerate() {
        *sample *= between(&gains, BLOCK, index).min(between(&limits, STEP, index));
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
    fn a_tap_is_not_cut_off_and_does_not_keep_the_speech_quiet() {
        let mut samples = tone(0.002, 10);
        let tap = 5 * RATE as usize;
        for (i, sample) in samples[tap..tap + 400].iter_mut().enumerate() {
            *sample = 0.6 * (i as f32 * 0.17).sin();
        }
        let before = samples.clone();
        raise_quiet(&mut samples);
        assert!(samples.iter().all(|s| s.abs() <= 1.0));
        // The gain is even across the tap: its shape is kept.
        let gain = samples[tap + 200] / before[tap + 200];
        assert!((1.0..=1.7).contains(&gain), "{gain}");
        for i in (tap + 50..tap + 350).filter(|i| before[*i].abs() > 0.1) {
            assert!((samples[i] / before[i] - gain).abs() < 0.01);
        }
        for second in [3, 6] {
            let from = second * RATE as usize;
            assert!((db(&samples[from..from + BLOCK]) - TARGET_DB).abs() < 1.0);
        }
    }

    #[test]
    fn only_a_sound_without_pauses_is_steady() {
        let mut samples = tone(0.1, 10);
        assert!(is_steady(&samples) && is_steady(&[]));
        for pause in samples.chunks_mut(RATE as usize).step_by(4) {
            pause.iter_mut().for_each(|s| *s *= 0.1);
        }
        assert!(!is_steady(&samples));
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
