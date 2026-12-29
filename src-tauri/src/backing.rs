//! Stereo fractional-delay filter for the accompaniment only.
//! The microphone stays on its separate low-latency four-sample path.
const TAPS: usize = 24;
const PHASES: usize = 512;

pub struct BackingSrc {
    table: Box<[[f32; TAPS]]>,
    // Mirroring lets the inner loop read a contiguous window without wrapping.
    history: [[f32; 2]; TAPS * 2],
    cursor: usize,
    phase: f64,
}

impl BackingSrc {
    pub fn new(input: u32, output: u32) -> Self {
        let cutoff = (output as f64 / input as f64).min(1.0);
        let mut table = Vec::with_capacity(PHASES + 1);
        for i in 0..=PHASES {
            let offset = i as f64 / PHASES as f64;
            let kernel: [f64; TAPS] = std::array::from_fn(|k| {
                let distance = k as f64 - (TAPS / 2 - 1) as f64 - offset;
                let x = std::f64::consts::PI * distance;
                let w = 2.0 * x / TAPS as f64;
                let window = 0.42 + 0.50 * w.cos() + 0.08 * (2. * w).cos();
                let sinc = if x.abs() < 1e-12 {
                    cutoff
                } else {
                    (x * cutoff).sin() / x
                };
                window * sinc
            });
            let sum: f64 = kernel.iter().sum();
            table.push(kernel.map(|v| (v / sum) as f32));
        }
        Self {
            table: table.into_boxed_slice(),
            history: [[0.; 2]; TAPS * 2],
            cursor: 0,
            phase: 0.,
        }
    }

    pub fn reset(&mut self) {
        self.history.fill([0.; 2]);
        self.cursor = 0;
        self.phase = 0.;
    }

    pub fn needed(&self, frames: usize, ratio: f64) -> usize {
        (self.phase + frames as f64 * ratio).floor() as usize
    }

    #[inline]
    pub fn next(&mut self, step: f64, mut pop: impl FnMut() -> Option<[f32; 2]>) -> [f32; 2] {
        self.phase += step;
        while self.phase >= 1. {
            self.phase -= 1.;
            let pair = pop().unwrap_or(self.history[self.cursor + TAPS - 1]);
            self.history[self.cursor] = pair;
            self.history[self.cursor + TAPS] = pair;
            self.cursor = (self.cursor + 1) % TAPS;
        }
        let window = &self.history[self.cursor..self.cursor + TAPS];
        let pos = self.phase * PHASES as f64;
        let index = pos as usize;
        let frac = (pos - index as f64) as f32;
        let a = &self.table[index];
        let b = &self.table[index + 1];
        let mut sum = [0.; 2];
        for k in 0..TAPS {
            let weight = a[k] + frac * (b[k] - a[k]);
            sum[0] += window[k][0] * weight;
            sum[1] += window[k][1] * weight;
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_impulse_and_history_reset() {
        let mut src = BackingSrc::new(48000, 48000);
        for i in 0..96 {
            let frame = src.next(1., || Some(if i == 0 { [1., -0.5] } else { [0.; 2] }));
            let expected = if i == 12 { 1. } else { 0. };
            assert!((frame[0] - expected).abs() < 1e-6);
            assert_eq!(frame[0], -2. * frame[1]);
        }
        for _ in 0..50 {
            src.next(0.9999, || Some([0.7, -0.3]));
        }
        src.reset();
        assert_eq!(src.next(1., || Some([0.; 2])), [0.; 2]);
    }

    #[test]
    fn high_band_and_dc_stay_flat_during_drift() {
        let mut src = BackingSrc::new(48000, 48000);
        for hz in [1000., 8000., 12000., 16000., 18000., 20000.] {
            let mut worst = 0.0f64;
            for kernel in &src.table {
                let (mut x, mut y) = (0., 0.);
                for (i, weight) in kernel.iter().enumerate() {
                    let theta = i as f64 * std::f64::consts::TAU * hz / 48000.;
                    x += theta.cos() * *weight as f64;
                    y += theta.sin() * *weight as f64;
                }
                worst = worst.max((20. * x.hypot(y).log10()).abs());
            }
            eprintln!("{hz} Hz worst deviation {worst:.4} dB");
            assert!(worst < if hz <= 18000. { 0.01 } else { 0.2 });
        }
        for block in 0..700 {
            let mut count = 0;
            let step = if block < 350 { 1.00021 } else { 0.99991 };
            let needed = src.needed(160, step);
            for _ in 0..160 {
                let out = src.next(step, || {
                    count += 1;
                    Some([0.25, -0.75])
                });
                if block > 0 {
                    assert!((out[0] - 0.25).abs() < 1e-6);
                    assert!((out[1] + 0.75).abs() < 1e-6);
                }
            }
            assert_eq!(count, needed);
        }
    }

    #[test]
    #[ignore = "run with the optimized profile"]
    fn timing() {
        let mut src = BackingSrc::new(48000, 48000);
        let mut times = Vec::new();
        for _ in 0..3000 {
            let start = std::time::Instant::now();
            for _ in 0..160 {
                std::hint::black_box(
                    src.next(1.00012, || Some(std::hint::black_box([0.25, -0.45]))),
                );
            }
            times.push(start.elapsed());
        }
        times.sort_unstable();
        eprintln!(
            "160 stereo frames p50 {:?}, p99 {:?}",
            times[1500], times[2970]
        );
    }
}
