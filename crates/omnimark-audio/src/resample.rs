//! Streaming conversion of mono audio to 16 kHz with a windowed-sinc polyphase filter.

pub const RATE: u32 = 16_000;
/// Zero crossings of the filter on each side.
const CROSSINGS: f64 = 16.0;
/// Pass band as a part of the lower Nyquist frequency.
const ROLLOFF: f64 = 0.94;

pub struct Resampler {
    up: u64,
    down: u64,
    half: usize,
    /// `up` filters of `2 * half` taps.
    taps: Vec<f32>,
    /// Input not fully used yet; `buffer[0]` is input sample `base`.
    buffer: Vec<f32>,
    base: i64,
    received: u64,
    produced: u64,
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

impl Resampler {
    /// `rate` must not be zero.
    pub fn new(rate: u32) -> Self {
        let divisor = gcd(u64::from(rate), u64::from(RATE));
        let (up, down) = (u64::from(RATE) / divisor, u64::from(rate) / divisor);
        let cutoff = ROLLOFF * (f64::from(RATE) / f64::from(rate)).min(1.0);
        let half = (CROSSINGS / cutoff).ceil() as usize;
        let mut taps = Vec::with_capacity(up as usize * 2 * half);
        for phase in 0..up {
            let offset = phase as f64 / up as f64;
            let row: Vec<f64> = (0..2 * half)
                .map(|k| {
                    let x = k as f64 - (half as f64 - 1.0) - offset;
                    let angle = std::f64::consts::PI * cutoff * x;
                    let sinc = if angle.abs() < 1e-9 {
                        1.0
                    } else {
                        angle.sin() / angle
                    };
                    let window = (std::f64::consts::FRAC_PI_2 * x / half as f64).cos();
                    sinc * window * window
                })
                .collect();
            let sum: f64 = row.iter().sum();
            taps.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Self {
            up,
            down,
            half,
            taps,
            buffer: vec![0.0; half],
            base: -(half as i64),
            received: 0,
            produced: 0,
        }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.received += input.len() as u64;
        self.buffer.extend_from_slice(input);
        self.run(out);
    }

    /// Flushes the filter; the output length then matches the input duration.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        self.buffer.resize(self.buffer.len() + self.half, 0.0);
        self.run(out);
    }

    fn run(&mut self, out: &mut Vec<f32>) {
        let width = 2 * self.half;
        loop {
            let position = self.produced * self.down;
            let center = position / self.up;
            if center >= self.received {
                break;
            }
            let start = (center as i64 - self.half as i64 + 1 - self.base) as usize;
            let Some(window) = self.buffer.get(start..start + width) else {
                break;
            };
            let row = (position % self.up) as usize * width;
            let taps = &self.taps[row..row + width];
            out.push(window.iter().zip(taps).map(|(a, b)| a * b).sum());
            self.produced += 1;
        }
        let next = (self.produced * self.down / self.up) as i64;
        let used = (next - self.half as i64 + 1 - self.base).clamp(0, self.buffer.len() as i64);
        self.buffer.drain(..used as usize);
        self.base += used;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64, seconds: f64) -> Vec<f32> {
        (0..(f64::from(rate) * seconds) as usize)
            .map(|i| (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }

    fn convert(rate: u32, input: &[f32], step: usize) -> Vec<f32> {
        let mut resampler = Resampler::new(rate);
        let mut out = Vec::new();
        for part in input.chunks(step) {
            resampler.push(part, &mut out);
        }
        resampler.finish(&mut out);
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn keeps_a_tone_and_the_duration_at_common_rates() {
        for rate in [8_000, 11_025, 16_000, 22_050, 44_100, 48_000, 96_000] {
            let out = convert(rate, &tone(rate, 440.0, 1.0), 1000);
            assert!(out.len().abs_diff(16_000) <= 1, "{rate}: {}", out.len());
            let expected = tone(RATE, 440.0, 1.0);
            let error: Vec<f32> = out[200..15_800]
                .iter()
                .zip(&expected[200..15_800])
                .map(|(a, b)| a - b)
                .collect();
            assert!(rms(&error) < 0.005, "{rate}: {}", rms(&error));
        }
    }

    #[test]
    fn removes_what_16_khz_cannot_carry() {
        let out = convert(48_000, &tone(48_000, 12_000.0, 1.0), 4096);
        assert!(rms(&out[200..15_800]) < 0.001);
    }

    #[test]
    fn block_size_does_not_change_the_result() {
        let input = tone(44_100, 1_000.0, 0.3);
        assert_eq!(convert(44_100, &input, 7), convert(44_100, &input, 5_000));
    }
}
