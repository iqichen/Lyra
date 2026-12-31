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

#[derive(Clone, Copy, Default)]
struct Section {
    b: [f64; 3],
    a: [f64; 2],
    state: [f64; 2],
}

impl Section {
    // RBJ low/high pass sections. None selects a notch.
    fn new(rate: f64, hz: f64, q: f64, high: Option<bool>) -> Self {
        let (sin, cos) = (std::f64::consts::TAU * hz / rate).sin_cos();
        let alpha = sin / (2. * q);
        let b = match high {
            Some(true) => [(1. + cos) / 2., -1. - cos, (1. + cos) / 2.],
            Some(false) => [(1. - cos) / 2., 1. - cos, (1. - cos) / 2.],
            None => [1., -2. * cos, 1.],
        };
        Self {
            b: b.map(|x| x / (1. + alpha)),
            a: [-2. * cos / (1. + alpha), (1. - alpha) / (1. + alpha)],
            state: [0.; 2],
        }
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.state[0];
        self.state[0] = self.b[1] * x - self.a[0] * y + self.state[1];
        self.state[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

struct Band {
    filters: [Section; 6],
    range: std::ops::RangeInclusive<f64>,
    stride: usize,
    phase: usize,
    rate: f64,
    history: [f64; 2],
    sums: [f64; 3],
    n: usize,
    last_hz: f64,
    first: f64,
    streak: usize,
}

impl Band {
    fn new(rate: u32, low: bool) -> Self {
        let (lo, hi, analysis_rate): (f64, f64, u32) = if low {
            (140., 750., 3000)
        } else {
            (750., 8500., 24000)
        };
        let stride = (rate / analysis_rate).max(1) as usize;
        let rate = rate as f64;
        // Sixth-order Butterworth skirts isolate harmonics in the other band.
        let filters = std::array::from_fn(|i| {
            let q = [0.517638, std::f64::consts::FRAC_1_SQRT_2, 1.931852][i % 3];
            let hz = if i < 3 { lo } else { hi.min(rate * 0.49) };
            Section::new(rate, hz, q, Some(i < 3))
        });
        Self {
            filters,
            range: lo * 0.995..=hi * 1.005,
            stride,
            phase: 0,
            rate: rate / stride as f64,
            history: [0.; 2],
            sums: [0.; 3],
            n: 0,
            last_hz: 0.,
            first: 0.,
            streak: 0,
        }
    }

    #[inline]
    fn detect(&mut self, mut x: f64) -> Option<(f64, f64, bool)> {
        for section in &mut self.filters {
            x = section.tick(x);
        }
        // Longer AR lag for bass gives useful curvature even at 192 kHz.
        self.phase += 1;
        if self.phase < self.stride {
            return None;
        }
        self.phase = 0;
        let [z, prev] = self.history;
        let y = x + prev;
        self.history = [x, z];
        self.sums[0] += z * z;
        self.sums[1] += z * y;
        self.sums[2] += y * y;
        self.n += 1;
        if self.n < (self.rate * 0.020) as usize {
            return None;
        }
        let [power, cross, yy] = std::mem::take(&mut self.sums);
        let level = (power / self.n as f64).sqrt();
        self.n = 0;
        let k = cross / power.max(1e-12);
        let hz = (k * 0.5).clamp(-1., 1.).acos() * self.rate / std::f64::consts::TAU;
        // Normalize prediction error by curvature to reject harmonic vowels.
        let residual = (yy - k * cross) / power.max(1e-12);
        if level < 0.022
            || !self.range.contains(&hz)
            || residual > 0.025 * (2. - k).powi(2).min(0.1)
        {
            self.streak = 0;
            return None;
        }
        if self.streak == 0 || (hz - self.last_hz).abs() > hz * 0.015 {
            self.first = level;
            self.streak = 0;
        }
        self.last_hz = hz;
        self.streak += 1;
        if self.streak < 5 || level < 0.075 {
            return None;
        }
        Some((hz, level, level > self.first * 1.6))
    }
}

#[derive(Clone, Copy, Default)]
struct Notch {
    hz: f64,
    level: f64,
    channels: [Section; 2],
    mix: f32,
}

/// Speaker only. Keep notches and emergency attenuation until mic off.
pub struct FeedbackGuard {
    rate: f32,
    bands: [Band; 2],
    slots: [Notch; 3],
    used: usize,
    pub limited: bool,
    gain: f32,
}

impl FeedbackGuard {
    pub fn new(rate: u32) -> Self {
        Self {
            rate: rate as f32,
            bands: [Band::new(rate, true), Band::new(rate, false)],
            slots: [Notch::default(); 3],
            used: 0,
            limited: false,
            gain: 1.,
        }
    }

    #[inline]
    pub fn process_stereo(&mut self, mut l: f32, mut r: f32, detect_in: f32) -> (f32, f32) {
        if self.limited {
            self.gain += (0.25 - self.gain) * (500. / self.rate);
        } else {
            let input = if detect_in.is_finite() {
                detect_in as f64
            } else {
                0.
            };
            for band in &mut self.bands {
                let Some((hz, level, rising)) = band.detect(input) else {
                    continue;
                };
                if let Some(slot) = self.slots[..self.used]
                    .iter()
                    .find(|s| (s.hz - hz).abs() <= s.hz * 0.06)
                {
                    // Both bands may see the same onset near 750 Hz.
                    if slot.mix < 1. {
                        band.streak = 0;
                    } else if level > slot.level * 1.18 || rising {
                        self.limited = true;
                    }
                } else if rising {
                    if self.used == self.slots.len() {
                        self.limited = true;
                        break;
                    }
                    self.slots[self.used] = Notch {
                        hz,
                        level,
                        channels: [Section::new(self.rate as f64, hz, 10., None); 2],
                        mix: 0.,
                    };
                    self.used += 1;
                    band.streak = 0;
                }
            }
        }
        for slot in &mut self.slots[..self.used] {
            slot.mix = (slot.mix + 40. / self.rate).min(1.);
            l += slot.mix * (slot.channels[0].tick(l as f64) as f32 - l);
            r += slot.mix * (slot.channels[1].tick(r as f64) as f32 - r);
        }
        (l * self.gain, r * self.gain)
    }

    #[cfg(test)]
    fn process(&mut self, x: f32) -> f32 {
        self.process_stereo(x, x, x);
        self.gain
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_notch_rejects_bass_under_upper_voice() {
        let mut g = FeedbackGuard::new(48000);
        let mut tone: f64 = 0.;
        let mut quadrature = 0.;
        let mut voice = 0.;
        for i in 0..24000 {
            let t = i as f64 * std::f64::consts::TAU / 48000.;
            let bass = (240. * t).sin();
            let upper = (1800. * t).sin();
            let x = bass * (0.04 + 0.20 * (i as f64 / 4800.).min(1.))
                + 0.08 * upper
                + 0.04 * (3600. * t).sin();
            let (l, r) = g.process_stereo(x as f32, -x as f32, x as f32);
            assert_eq!(l, -r);
            if i >= 12000 {
                tone += l as f64 * bass;
                quadrature += l as f64 * (240. * t).cos();
                voice += l as f64 * upper;
            }
        }
        let db = 20. * (tone.hypot(quadrature) / (6000. * 0.24)).abs().log10();
        eprintln!(
            "240 Hz: {db:.2} dB, center {:.3} Hz, voice {:.5}",
            g.slots[0].hz,
            voice / 6000.
        );
        assert_eq!(g.used, 1);
        assert!(!g.limited && db <= -10.);
        assert!((voice / 6000. - 0.08).abs() < 0.001);
    }

    #[test]
    fn speaker_vowels_and_loud_steady_notes_do_not_notch() {
        for harmonics in [false, true] {
            let mut g = FeedbackGuard::new(48000);
            for i in 0..48000 {
                let w = i as f32 * std::f32::consts::TAU * 210. / 48000.;
                let x = if harmonics {
                    (w.sin() + 0.35 * (2. * w).sin() + 0.2 * (3. * w).sin())
                        * (0.04 + 0.35 * (i as f32 / 9000.).min(1.))
                } else {
                    0.4 * w.sin()
                };
                g.process_stereo(x, x, x);
            }
            assert_eq!(g.used, 0);
            assert!(!g.limited);
        }
    }

    #[test]
    fn speaker_band_edges_use_one_slot_each() {
        for rate in [44100, 48000, 96000] {
            for hz in [140., 750., 8500.] {
                let mut g = FeedbackGuard::new(rate);
                for i in 0..rate / 3 {
                    let t = i as f64 / rate as f64;
                    let x =
                        (std::f64::consts::TAU * hz * t).sin() * (0.04 + 0.22 * (10. * t).min(1.));
                    g.process_stereo(0., 0., x as f32);
                }
                assert_eq!(g.used, 1, "{rate} Hz, {hz} Hz");
                assert!(!g.limited, "{rate} Hz, {hz} Hz");
            }
        }
    }

    #[test]
    fn speaker_simultaneous_rising_bands_escalate_after_notches() {
        let mut g = FeedbackGuard::new(48000);
        for i in 0..19200 {
            let t = i as f64 * std::f64::consts::TAU / 48000.;
            let x = ((240. * t).sin() + (2200. * t).sin())
                * (0.04 + 0.36 * (i as f64 / 14400.).min(1.));
            g.process_stereo(0., 0., x as f32);
            if i == 7200 {
                assert_eq!(g.used, 2);
                assert!(!g.limited);
            }
        }
        assert!(g.limited);
        assert!((g.gain - 0.25).abs() < 0.001);
    }

    #[test]
    fn speaker_four_resonances_exhaust_slots() {
        let mut g = FeedbackGuard::new(48000);
        for (n, hz) in [240., 510., 2200., 7100.].into_iter().enumerate() {
            for i in 0..14400 {
                let w = i as f64 * std::f64::consts::TAU * hz / 48000.;
                let x = w.sin() * (0.04 + 0.2 * (i as f64 / 4800.).min(1.));
                g.process_stereo(0., 0., x as f32);
            }
            assert_eq!(g.used, (n + 1).min(3));
            assert_eq!(g.limited, n == 3);
        }
        assert!((g.gain - 0.25).abs() < 0.001);
    }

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
