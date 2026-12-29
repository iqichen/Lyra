//! Independent clock recovery for each capture stream, driven by the render clock.
pub struct Drift {
    nominal: f64,
    rate: f64,
    filtered: f64,
    integral: f64,
}

impl Drift {
    pub fn new(input: u32, output: u32) -> Self {
        Self {
            nominal: input as f64 / output as f64,
            rate: input as f64,
            filtered: 0.,
            integral: 0.,
        }
    }

    pub fn reset(&mut self) {
        self.filtered = 0.;
        self.integral = 0.;
    }

    // Average over many callbacks. Never chase individual packet arrival times.
    pub fn ratio(&mut self, frames: usize, available: usize, target: usize) -> f64 {
        let dt = (frames as f64 * self.nominal / self.rate).min(0.05);
        let surplus = (available as f64 - target as f64) / self.rate;
        self.filtered += (surplus.clamp(-0.005, 0.005) - self.filtered) * dt / (0.7 + dt);
        let error = self.filtered - self.filtered.clamp(-0.00012, 0.00012);
        self.integral = (self.integral + error * dt * 0.04).clamp(-0.00035, 0.00035);
        self.nominal * (1.0 + (error * 0.38 + self.integral).clamp(-0.0005, 0.0005))
    }
}

// Four-point interpolation with a common phase for both stereo channels.
// At integer phase the middle sample passes through unchanged.
#[inline]
pub fn cubic(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 {
    b + 0.5 * t * (c - a + t * (2. * a - 5. * b + 4. * c - d + t * (3. * (b - c) + d - a)))
}

pub struct Resampler<T> {
    history: [T; 4],
    phase: f64,
}

impl<T: Copy + Default> Default for Resampler<T> {
    fn default() -> Self {
        Self {
            history: [T::default(); 4],
            phase: 0.,
        }
    }
}

impl<T: Copy + Default> Resampler<T> {
    pub fn needed(&self, frames: usize, ratio: f64) -> usize {
        (self.phase + frames as f64 * ratio).floor() as usize
    }

    #[inline]
    pub fn next(&mut self, ratio: f64, mut pop: impl FnMut() -> Option<T>) -> ([T; 4], f32) {
        self.phase += ratio;
        while self.phase >= 1. {
            self.phase -= 1.;
            self.history.rotate_left(1);
            self.history[3] = pop().unwrap_or(self.history[2]);
        }
        (self.history, self.phase as f32)
    }
}

/// Speaker only. A nearly pure tone satisfies x[n]+x[n-2] = 2 cos(w) x[n-1].
/// Require sustained frequency stability and high or rising level. Latch until mic off.
pub struct FeedbackGuard {
    rate: f32,
    x1: f32,
    x2: f32,
    sums: [f64; 3],
    n: usize,
    last_hz: f32,
    first: f32,
    streak: u32,
    pub limited: bool,
    gain: f32,
}

impl FeedbackGuard {
    pub fn new(rate: u32) -> Self {
        Self {
            rate: rate as f32,
            x1: 0.,
            x2: 0.,
            sums: [0.; 3],
            n: 0,
            last_hz: 0.,
            first: 0.,
            streak: 0,
            limited: false,
            gain: 1.,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if self.limited {
            self.gain += (0.25 - self.gain) * (500. / self.rate);
            return self.gain;
        }
        let y = (x + self.x2) as f64;
        let z = self.x1 as f64;
        self.sums[0] += z * z;
        self.sums[1] += z * y;
        self.sums[2] += y * y;
        self.x2 = self.x1;
        self.x1 = x;
        self.n += 1;
        if self.n >= (self.rate * 0.02) as usize {
            let [power, cross, yy] = self.sums;
            let level = (power / self.n as f64).sqrt() as f32;
            let k = cross / power.max(1e-12);
            let hz = (0.5 * k as f32).clamp(-1., 1.).acos() * self.rate / std::f32::consts::TAU;
            let residual = (yy - k * cross) / power.max(1e-12);
            self.n = 0;
            self.sums = [0.; 3];
            if level > 0.022 && residual < 0.0025 && (850.0..=10500.0).contains(&hz) {
                if self.streak == 0 || (hz - self.last_hz).abs() > 18. {
                    self.streak = 0;
                    self.first = level;
                }
                self.last_hz = hz;
                self.streak += 1;
                self.limited = (self.streak >= 5 && level > 0.075 && level > self.first * 1.8)
                    || (self.streak >= 9 && level > 0.18);
            } else {
                self.streak = 0;
            }
        }
        self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_clocks_stay_bounded_for_an_hour() {
        for ppm in [-200., -75., 0., 100., 230.] {
            let mut drift = Drift::new(48000, 48000);
            let mut fill = 320.0f64;
            for _ in 0..1_080_000 {
                let ratio = drift.ratio(160, fill.round() as usize, 320);
                fill += 160. * (1. + ppm * 1e-6 - ratio);
                assert!((180.0..460.0).contains(&fill));
                assert!((ratio - 1.).abs() <= 0.000501);
            }
        }
    }

    #[test]
    fn packet_arrivals_do_not_force_periodic_drops_or_repriming() {
        // Capture delivers complete packets, including occasional 0/2 packet ticks.
        for (packet, target, high) in [(160, 320, 480), (480, 960, 1920)] {
            for ppm in [-200., -40., 40., 200.] {
                let mut clock = Drift::new(48000, 48000);
                let mut fill = target;
                let mut phase = 0.0;
                let mut arrival = packet as f64 * 0.4;
                for _ in 0..180_000 {
                    assert!(fill <= high, "would drop frames at {ppm} ppm");
                    phase += 160. * clock.ratio(160, fill, target);
                    assert!(fill >= phase as usize, "would underrun at {ppm} ppm");
                    fill -= phase as usize;
                    phase = phase.fract();
                    arrival += 160. * (1. + ppm * 1e-6);
                    while arrival >= packet as f64 {
                        arrival -= packet as f64;
                        fill += packet;
                    }
                }
            }
        }
    }

    #[test]
    fn integer_rate_is_bit_exact_and_stereo_stays_together() {
        let mut r = Resampler::<[f32; 2]>::default();
        for i in 1..1000 {
            let ([a, b, c, d], t) = r.next(1., || Some([i as f32, -(i as f32)]));
            assert_eq!(cubic(a[0], b[0], c[0], d[0], t), (i - 2).max(0) as f32);
            assert_eq!(b[0], -b[1]);
        }
        assert_eq!(r.needed(160, 1.0003), 160);
    }

    #[test]
    fn catches_rising_whistle_but_leaves_harmonics_and_brief_peaks_alone() {
        for (harmonics, len, expected) in [
            (false, 16000, true),
            (true, 16000, false),
            (false, 3500, false),
        ] {
            let mut guard = FeedbackGuard::new(48000);
            let mut gain = 1.;
            for i in 0..len {
                let phase = i as f32 * std::f32::consts::TAU * 2200. / 48000.;
                let x = phase.sin()
                    + if harmonics {
                        0.4 * (phase * 2.).sin()
                    } else {
                        0.
                    };
                gain = guard.process(x * (0.04 + 0.18 * (i as f32 / 6000.).min(1.)));
            }
            assert_eq!(guard.limited, expected);
            assert!(if expected { gain < 0.26 } else { gain == 1. });
        }
    }
}
