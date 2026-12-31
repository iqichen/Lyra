//! Causal stereo phase vocoder. Pack L+iR into one complex FFT. Applying
//! conjugate rotations to mirrored bins shifts both channels identically,
//! including hard-panned or out-of-phase material.
use std::f32::consts::TAU;

const N: usize = 2048;
const HOP: usize = N / 4;
const HALF: usize = N / 2;
const MASK: usize = N - 1;

#[derive(Clone, Copy, Default)]
struct C(f32, f32);

impl C {
    fn mul(self, b: Self) -> Self {
        Self(self.0 * b.0 - self.1 * b.1, self.0 * b.1 + self.1 * b.0)
    }
    fn conj(self) -> Self {
        Self(self.0, -self.1)
    }
    fn power(self) -> f32 {
        self.0 * self.0 + self.1 * self.1
    }
    fn add(&mut self, b: Self) {
        self.0 += b.0;
        self.1 += b.1;
    }
    fn unit(angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        Self(c, s)
    }
}

struct Fft {
    swaps: Vec<(usize, usize)>,
    roots: Vec<C>,
}

impl Fft {
    fn new() -> Self {
        Self {
            swaps: (0..N)
                .filter_map(|i| {
                    let j = i.reverse_bits() >> (usize::BITS - N.ilog2());
                    (j > i).then_some((i, j))
                })
                .collect(),
            roots: (0..HALF)
                .map(|i| C::unit(-TAU * i as f32 / N as f32))
                .collect(),
        }
    }

    // Unnormalized. Inverse scaling is folded into synthesis.
    fn run(&self, x: &mut [C], inverse: bool) {
        for &(i, j) in &self.swaps {
            x.swap(i, j);
        }
        let mut width = 2;
        while width <= N {
            for chunk in x.chunks_exact_mut(width) {
                let (a, b) = chunk.split_at_mut(width / 2);
                for ((l, r), &w) in a
                    .iter_mut()
                    .zip(b)
                    .zip(self.roots.iter().step_by(N / width))
                {
                    let t = r.mul(if inverse { w.conj() } else { w });
                    *r = C(l.0 - t.0, l.1 - t.1);
                    l.add(t);
                }
            }
            width *= 2;
        }
    }
}

pub(crate) struct Pitch {
    fft: Fft,
    window: Vec<f32>,
    input: Vec<C>,
    ola: Vec<C>,
    spectrum: Vec<C>,
    previous: Vec<C>,
    shifted: Vec<C>,
    power: Vec<f32>,
    rotation: Vec<f32>,
    cursor: usize,
    warmup: usize,
    fade: usize,
    fade_len: usize,
    active: bool,
    ratio: f32,
    delay_ms: f32,
}

impl Pitch {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            fft: Fft::new(),
            window: (0..N)
                .map(|i| 0.5 - 0.5 * (TAU * i as f32 / N as f32).cos())
                .collect(),
            input: vec![C::default(); N],
            ola: vec![C::default(); N],
            spectrum: vec![C::default(); N],
            previous: vec![C::default(); N],
            shifted: vec![C::default(); N],
            power: vec![0.; HALF + 1],
            rotation: vec![0.; HALF + 1],
            cursor: 0,
            warmup: 0,
            fade: 0,
            fade_len: (rate as usize / 40).max(1),
            active: false,
            ratio: 1.,
            delay_ms: 1000. * N as f32 / rate.max(1) as f32,
        }
    }

    pub(crate) fn latency_ms(&self) -> f32 {
        if self.active {
            self.delay_ms
        } else {
            0.
        }
    }

    pub(crate) fn reset(&mut self) {
        self.active = false;
    }

    pub(crate) fn process(&mut self, left: &mut [f32], right: &mut [f32], semitones: i8) {
        debug_assert_eq!(left.len(), right.len());
        if !self.active && semitones == 0 {
            return;
        }
        let target = (semitones.clamp(-6, 6) as f32 / 12.).exp2();
        if !self.active {
            self.active = true;
            self.cursor = 0;
            self.fade = 0;
            self.warmup = N;
            self.ratio = target;
            self.input.fill(C::default());
            self.ola.fill(C::default());
            self.previous.fill(C::default());
            self.rotation.fill(0.);
        }
        for (l, r) in left.iter_mut().zip(right) {
            if semitones == 0 && self.fade == 0 {
                self.reset();
                return;
            }
            let clean = |x: f32| {
                if x.is_finite() {
                    x.clamp(-16., 16.)
                } else {
                    0.
                }
            };
            let dry = C(clean(*l), clean(*r));
            let i = self.cursor;
            self.input[i] = dry;
            let wet = std::mem::take(&mut self.ola[i]);
            if self.warmup > 0 {
                self.warmup -= 1;
            } else if semitones == 0 {
                self.fade -= 1;
            } else {
                self.fade = (self.fade + 1).min(self.fade_len);
            }
            let t = self.fade as f32 / self.fade_len as f32;
            let mix = t * t * (3. - 2. * t);
            *l = dry.0 * (1. - mix) + wet.0 * mix;
            *r = dry.1 * (1. - mix) + wet.1 * mix;
            self.cursor = (i + 1) & MASK;
            if self.cursor.is_multiple_of(HOP) {
                // Keep the old tuning while fading to dry. Slew large jumps
                // across overlapping frames without resetting the oscillators.
                if semitones != 0 {
                    self.ratio += (target - self.ratio).clamp(-0.125, 0.125);
                }
                self.frame();
            }
        }
        if self.fade == 0 && semitones == 0 {
            self.reset();
        }
    }

    fn frame(&mut self) {
        for (i, (&w, x)) in self.window.iter().zip(&mut self.spectrum).enumerate() {
            let s = self.input[(i + self.cursor) & MASK];
            *x = C(w * s.0, w * s.1);
        }
        self.fft.run(&mut self.spectrum, false);
        self.shifted.fill(C::default());
        let x = &self.spectrum;
        for k in 1..HALF {
            self.power[k] = x[k].power() + x[N - k].power();
        }

        // Partition at midpoints between peaks in combined stereo energy.
        let mut start = 1;
        let mut last = 0;
        for k in 1..HALF {
            let p = self.power[k];
            if p > 1e-16 && p > self.power[k - 1] && p >= self.power[k + 1] {
                if last != 0 {
                    let end = (last + k) / 2 + 1;
                    self.region(start, end, last);
                    start = end;
                }
                last = k;
            }
        }
        if last != 0 {
            self.region(start, HALF, last);
        }
        std::mem::swap(&mut self.previous, &mut self.spectrum);
        self.fft.run(&mut self.shifted, true);
        // Four periodic Hann^2 windows sum to 3/2. Read before
        // writing at cursor, giving an exact N-sample frame delay.
        for (i, (&w, &x)) in self.window.iter().zip(&self.shifted).enumerate() {
            let g = w * (2. / (3. * N as f32));
            self.ola[(self.cursor + i) & MASK].add(C(g * x.0, g * x.1));
        }
    }

    fn region(&mut self, start: usize, end: usize, k: usize) {
        // Stereo cross-spectrum: L*conj(prev_L) + R*conj(prev_R),
        // up to a factor of two. Remove the nominal hop advance.
        let mut cross = self.spectrum[k].mul(self.previous[k].conj());
        cross.add(self.spectrum[N - k].conj().mul(self.previous[N - k]));
        // HOP = N/4, so the correction is a multiple of -pi/2.
        let residual = match k % 4 {
            0 => cross,
            1 => C(cross.1, -cross.0),
            2 => C(-cross.0, -cross.1),
            _ => C(-cross.1, cross.0),
        };
        let advance = TAU * HOP as f32 / N as f32;
        let onset = cross.power() < 1e-30;
        let freq = k as f32
            + if onset {
                0.
            } else {
                residual.1.atan2(residual.0) / advance
            };
        let delta = (self.ratio - 1.) * freq;
        // The source already advances at freq. Accumulate only the
        // difference, inheriting phase from the previous peak region.
        let phase = if onset {
            0.
        } else {
            (self.rotation[k] + delta * advance) % TAU
        };
        self.rotation[start..end].fill(phase);
        let shift = delta.round() as isize;
        // Translate the whole lobe, preserving all relative phases (IPL).
        // Odd translations need a pi correction for the window center.
        let rot = C::unit(phase + if shift & 1 != 0 { TAU / 2. } else { 0. });
        for i in start..end {
            let j = (i as isize + shift) as usize;
            if j > 0 && j < HALF {
                self.shifted[j].add(self.spectrum[i].mul(rot));
                self.shifted[N - j].add(self.spectrum[N - i].mul(rot.conj()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    const RATE: u32 = 48000;
    fn tone(i: usize, hz: f32) -> f32 {
        0.5 * (TAU * hz * i as f32 / RATE as f32).sin()
    }
    fn sine(n: usize) -> Vec<f32> {
        (0..n).map(|i| tone(i, 440.)).collect()
    }

    #[test]
    fn impulse_delay() {
        for rate in [44100, RATE, 96000] {
            let mut pitch = Pitch::new(rate);
            let mut l = vec![0.; 6 * N];
            let mut r = l.clone();
            let input = 3 * N;
            l[input] = 1.;
            pitch.process(&mut l, &mut r, 3);
            let (peak, value) = l
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .unwrap();
            assert!(value.abs() > 0.5);
            assert_eq!(peak - input, N);
            assert_eq!(
                pitch.latency_ms(),
                (peak - input) as f32 * 1000. / rate as f32
            );
        }
    }

    #[test]
    fn frequency() {
        for st in [2, -2, 5, -6, 6] {
            let mut pitch = Pitch::new(RATE);
            let mut l = sine(48000);
            let mut r = l.clone();
            pitch.process(&mut l, &mut r, st);
            let mut crossings = Vec::new();
            for (i, w) in l[9600..].windows(2).enumerate() {
                if w[0] <= 0. && w[1] > 0. {
                    crossings.push(i as f32 - w[0] / (w[1] - w[0]));
                }
            }
            assert!(crossings.len() > 200);
            let measured = (crossings.len() - 1) as f32 * RATE as f32
                / (crossings.last().unwrap() - crossings[0]);
            let expected = 440. * (st as f32 / 12.).exp2();
            eprintln!("{st:+} measured {measured:.3} Hz, expected {expected:.3}");
            assert!((measured - expected).abs() < 0.3);
        }
    }

    #[test]
    fn stereo_lock() {
        for gain in [1., -1., 0.] {
            let mut pitch = Pitch::new(RATE);
            let mut l = sine(24000);
            let mut r: Vec<_> = l.iter().map(|x| x * gain).collect();
            pitch.process(&mut l, &mut r, -3);
            let energy = l[6000..].iter().map(|x| x * x).sum::<f32>();
            let error = l
                .iter()
                .zip(&r)
                .map(|(x, y)| (x * gain - y).powi(2))
                .sum::<f32>();
            assert!(energy > 900. && error < energy * 1e-6, "{energy} {error}");
        }
    }

    #[test]
    fn bypass_and_switches() {
        let mut pitch = Pitch::new(RATE);
        let dry = sine(96000);
        let mut l = dry.clone();
        let mut r = dry.clone();
        pitch.process(&mut l, &mut r, 0);
        assert_eq!(l, dry);
        assert_eq!(r, dry);
        assert_eq!(pitch.latency_ms(), 0.);
        for (i, (a, b)) in l.chunks_mut(143).zip(r.chunks_mut(143)).enumerate() {
            let st = match i {
                0..=80 => 6,
                81..=160 => -6,
                161..=165 => 0,
                166..=400 => (i / 13 % 13) as i8 - 6,
                401..=550 => (i % 13) as i8 - 6,
                _ => 0,
            };
            pitch.process(a, b, st);
            if i == 80 {
                assert!((pitch.latency_ms() - 42.66667).abs() < 0.001);
            }
        }
        for channel in [l, r] {
            assert!(channel.iter().all(|x| x.is_finite() && x.abs() < 1.));
            let jump = channel
                .windows(2)
                .map(|w| (w[0] - w[1]).abs())
                .fold(0f32, f32::max);
            assert!(jump < 0.12, "jump {jump}");
            assert_eq!(channel[82000..], dry[82000..]);
        }
        assert_eq!(pitch.latency_ms(), 0.);
    }

    #[test]
    fn realtime_budget() {
        let mut pitch = Pitch::new(RATE);
        let mut seed = 17u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as f32 / u32::MAX as f32 - 0.5
        };
        let mut total = 0;
        let mut peak = 0;
        let mut l = [0.; 144];
        let mut r = [0.; 144];
        for i in 0..1050 {
            l.fill_with(&mut noise);
            r.fill_with(&mut noise);
            let start = Instant::now();
            pitch.process(&mut l, &mut r, 4);
            let ns = start.elapsed().as_nanos();
            std::hint::black_box((&l, &r));
            if i >= 50 {
                total += ns;
                peak = peak.max(ns);
            }
        }
        eprintln!("1000 stereo blocks @ 48 kHz / 144 frames: mean {:.2} us, peak {:.2} us, latency {:.3} ms",total as f64/1e6,peak as f64/1e3,pitch.latency_ms());
        assert!(total / 1000 < 500_000 && peak < 3_000_000);
    }
}
