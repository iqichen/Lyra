use std::f32::consts::PI;

use crate::models::VocalParams;

/// Pre-allocated circular delay line for zero-allocation real-time reverb & pre-delay.
struct DelayLine {
    buf: Vec<f32>,
    idx: usize,
    lp_state: f32,
}

impl DelayLine {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            lp_state: 0.0,
        }
    }

    #[inline]
    fn delay(&mut self, input: f32) -> f32 {
        let out = self.buf[self.idx];
        self.buf[self.idx] = input;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }

    #[inline]
    fn comb(&mut self, input: f32, feedback: f32, damping: f32) -> f32 {
        let out = self.buf[self.idx];
        let clean_out = if out.abs() < 1e-18 { 0.0 } else { out };
        self.lp_state = clean_out * (1.0 - damping) + self.lp_state * damping;
        self.buf[self.idx] = input + self.lp_state * feedback;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        clean_out
    }

    #[inline]
    fn allpass(&mut self, input: f32, feedback: f32) -> f32 {
        let delayed = self.buf[self.idx];
        let clean = if delayed.abs() < 1e-18 { 0.0 } else { delayed };
        let out = -input + clean;
        self.buf[self.idx] = input + clean * feedback;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.lp_state = 0.0;
    }
}

/// Direct Form II Transposed biquad filter (HPF / Peaking EQ / High-Shelf) with Nyquist safety guard.
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
    last_param: f32,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
            last_param: f32::NAN,
        }
    }

    fn set_identity(&mut self) {
        self.b0 = 1.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
        self.a1 = 0.0;
        self.a2 = 0.0;
    }

    fn set_highpass(&mut self, sr: f32, freq_hz: f32) {
        if (freq_hz - self.last_param).abs() < 1.0 {
            return;
        }
        self.last_param = freq_hz;
        let max_f = sr * 0.42;
        if freq_hz <= 5.0 || max_f <= 40.0 {
            self.set_identity();
            return;
        }
        let f = freq_hz.clamp(20.0, max_f);
        let w0 = 2.0 * PI * (f / sr.max(8000.0));
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos_w0) * 0.5) / a0;
        self.b1 = -(1.0 + cos_w0) / a0;
        self.b2 = ((1.0 + cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_peaking(&mut self, sr: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if (gain_db - self.last_param).abs() < 0.05 {
            return;
        }
        self.last_param = gain_db;
        if freq_hz >= sr * 0.45 || gain_db.abs() < 0.05 {
            self.set_identity();
            return;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq_hz / sr.max(8000.0));
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    fn set_highshelf(&mut self, sr: f32, freq_hz: f32, gain_db: f32) {
        if (gain_db - self.last_param).abs() < 0.05 {
            return;
        }
        self.last_param = gain_db;
        // Strict Nyquist guard: bypass if 4.2kHz approaches or exceeds Nyquist (e.g. 8kHz BT HFP)
        if gain_db.abs() < 0.05 || freq_hz >= sr * 0.42 {
            self.set_identity();
            return;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq_hz / sr.max(8000.0));
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 * 0.5 * ((a + 1.0 / a) * (1.0 / 0.72 - 1.0) + 2.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

fn smoothing(sr: f32, seconds: f32) -> f32 {
    1.0 - (-1.0 / (seconds * sr)).exp()
}

/// Estimate the room level before preamp gain. Every 10 ms update the
/// estimate using the quietest RMS window from the last ~1.5 seconds.
struct Expander {
    window: usize,
    count: usize,
    sum: f32,
    minima: [f32; 6],
    slot: usize,
    windows: usize,
    floor: f32,
    hold: usize,
    gain: f32,
    min_gain: f32,
    target: f32,
    open: f32,
    close: f32,
}

impl Expander {
    fn new(sr: f32) -> Self {
        Self {
            window: (sr * 0.010).round() as usize,
            count: 0,
            sum: 0.0,
            minima: [1.0; 6],
            slot: 0,
            windows: 0,
            floor: 0.001,
            hold: 0,
            gain: 1.0,
            min_gain: 1.0,
            target: 1.0,
            open: smoothing(sr, 0.001),
            close: smoothing(sr, 0.090),
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.sum += x * x;
        self.count += 1;
        if self.count == self.window {
            let rms = (self.sum / self.window as f32).sqrt();
            self.sum = 0.0;
            self.count = 0;
            // Ignore digital silence while the input is being primed.
            if rms > 1e-6 {
                self.minima[self.slot] = self.minima[self.slot].min(rms);
            }
            self.windows += 1;
            if self.windows == 25 {
                let min = self.minima.iter().copied().fold(1.0, f32::min);
                if min < 1.0 {
                    // Cap learning so sustained singing cannot raise the floor indefinitely.
                    self.floor = min.clamp(0.00016, 0.004);
                }
                self.windows = 0;
                self.slot = (self.slot + 1) % self.minima.len();
                self.minima[self.slot] = 1.0;
            }
            if rms > self.floor * 2.5 {
                self.hold = self.window * 14;
            }
            let ratio = ((rms / self.floor - 1.30) / 1.20).clamp(0.0, 1.0);
            self.target =
                self.min_gain + (1.0 - self.min_gain) * ratio * ratio * (3.0 - 2.0 * ratio);
        }
        // Fast path for consonants. A hold and slow release preserve the ends of phrases.
        if x.abs() > self.floor * 5.5 {
            self.hold = self.window * 14;
        }
        let target = if self.hold > 0 {
            self.hold -= 1;
            1.0
        } else {
            self.target.max(self.min_gain)
        };
        self.gain += (target - self.gain)
            * if target > self.gain {
                self.open
            } else {
                self.close
            };
        x * self.gain
    }
}

/// A steep high-pass drives the detector. Attenuate only the upper band
/// using a complementary one-pole split, with no lookahead or audio FIFO.
struct DeEsser {
    detector: Biquad,
    high: f32,
    full: f32,
    low: f32,
    split: f32,
    detect: f32,
    attack: f32,
    release: f32,
    amount: f32,
    reduction: f32,
}

impl DeEsser {
    fn new(sr: f32) -> Self {
        let mut detector = Biquad::identity();
        detector.set_highpass(sr, 5200.0);
        let k = (PI * (4200.0 / sr).min(0.40)).tan();
        Self {
            detector,
            high: 0.0,
            full: 0.0,
            low: 0.0,
            split: k / (1.0 + k),
            detect: smoothing(sr, 0.002),
            attack: smoothing(sr, 0.002),
            release: smoothing(sr, 0.055),
            amount: 0.0,
            reduction: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let high = self.detector.process(x);
        self.high += (high * high - self.high) * self.detect;
        self.full += (x * x - self.full) * self.detect;
        let fraction = self.high / (self.full + 0.000025);
        let target = self.amount * 0.8 * ((fraction - 0.12) / 0.50).clamp(0.0, 1.0);
        let coeff = if target > self.reduction {
            self.attack
        } else {
            self.release
        };
        self.reduction += coeff * (target - self.reduction);
        let delta = (x - self.low) * self.split;
        let low = self.low + delta;
        self.low = low + delta;
        x - self.reduction * (x - low)
    }
}

#[inline]
fn limit(x: f32) -> f32 {
    if x.abs() <= 0.80 {
        x
    } else {
        x.signum() * (0.80 + 0.16 * ((x.abs() - 0.80) / 0.16).tanh())
    }
}

struct PeakLimiter {
    gain: f32,
    target: f32,
    hold: u32,
    hold_frames: u32,
    attack: f32,
    release: f32,
}

impl PeakLimiter {
    fn new(sr: f32) -> Self {
        Self {
            gain: 1.0,
            target: 1.0,
            hold: 0,
            hold_frames: (sr * 0.006) as u32,
            attack: smoothing(sr, 0.0003),
            release: smoothing(sr, 0.065),
        }
    }

    #[inline]
    fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let peak = l.abs().max(r.abs());
        let wanted = if peak > 0.80 {
            (0.80 + (peak - 0.80).min(0.24) * 0.5) / peak
        } else {
            1.0
        };
        // Hold across zero crossings so gain doesn't follow the waveform.
        if wanted <= self.target || self.hold == 0 {
            self.target = wanted;
            self.hold = if wanted < self.gain {
                self.hold_frames
            } else {
                0
            };
        } else {
            self.hold -= 1;
        }
        let coeff = if self.target < self.gain {
            self.attack
        } else {
            self.release
        };
        self.gain += coeff * (self.target - self.gain);
        // f32 rounding otherwise stalls the final fraction of the release.
        if self.target == 1.0 && self.gain > 0.9999 {
            self.gain = 1.0;
        }
        let safety = |x: f32| {
            if x.abs() > 0.94 {
                x.signum() * (0.94 + 0.02 * ((x.abs() - 0.94) / 0.02).tanh())
            } else {
                x
            }
        };
        (safety(l * self.gain), safety(r * self.gain))
    }
}

/// Causal vocal processing. The reverb delay is only on the wet branch.
pub struct VocalDsp {
    sample_rate: f32,
    speaker_mode: bool,
    limiter: PeakLimiter,
    hpf: Biquad,
    mud_cut: Biquad,
    warmth: Biquad,
    presence: Biquad,
    expander: Expander,
    de_esser: DeEsser,
    bypass: bool,
    dry_fraction: f32,
    initialized: bool,
    threshold: f32,
    comp_env: f32,
    comp_attack: f32,
    comp_release: f32,
    param_smooth: f32,
    gain_cur: f32,
    gain_target: f32,
    vol_cur: f32,
    vol_target: f32,
    wet_cur: f32,
    wet_target: f32,
    feedback_target: f32,
    damping_target: f32,
    reverb_energy: f32,
    pre_delay: DelayLine,
    combs_l: [DelayLine; 8],
    combs_r: [DelayLine; 8],
    allpass_l: [DelayLine; 4],
    allpass_r: [DelayLine; 4],
}

impl VocalDsp {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8000) as f32;
        let scale = sr / 44100.0;
        let s = |n: usize| ((n as f32 * scale).round() as usize).max(16);

        let mut mud_cut = Biquad::identity();
        mud_cut.set_peaking(sr, 320.0, 1.15, -2.5);
        let mut warmth = Biquad::identity();
        warmth.set_peaking(sr, 185.0, 0.9, 1.4);

        const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        const AP_TUNING: [usize; 4] = [556, 441, 341, 225];
        const SPREAD: usize = 23;

        Self {
            sample_rate: sr,
            speaker_mode: false,
            limiter: PeakLimiter::new(sr),
            hpf: Biquad::identity(),
            mud_cut,
            warmth,
            presence: Biquad::identity(),
            expander: Expander::new(sr),
            de_esser: DeEsser::new(sr),
            bypass: false,
            dry_fraction: 0.0,
            initialized: false,
            threshold: 0.2,
            comp_env: 0.0,
            comp_attack: 1.0 - (-1.0 / (0.006 * sr)).exp(),
            comp_release: 1.0 - (-1.0 / (0.110 * sr)).exp(),
            param_smooth: 1.0 - (-1.0 / (0.012 * sr)).exp(), // ~12ms click-free parameter smoothing
            gain_cur: 1.0,
            gain_target: 1.0,
            vol_cur: 0.8,
            vol_target: 0.8,
            wet_cur: 0.0,
            wet_target: 0.0,
            feedback_target: 0.82,
            damping_target: 0.38,
            reverb_energy: 0.0,
            pre_delay: DelayLine::new((0.006 * sr) as usize),
            combs_l: std::array::from_fn(|i| DelayLine::new(s(COMB_TUNING[i]))),
            combs_r: std::array::from_fn(|i| DelayLine::new(s(COMB_TUNING[i] + SPREAD))),
            allpass_l: std::array::from_fn(|i| DelayLine::new(s(AP_TUNING[i]))),
            allpass_r: std::array::from_fn(|i| DelayLine::new(s(AP_TUNING[i] + SPREAD))),
        }
    }

    pub fn reset(&mut self) {
        self.limiter = PeakLimiter::new(self.sample_rate);
        self.hpf.reset();
        self.mud_cut.reset();
        self.warmth.reset();
        self.presence.reset();
        self.expander = Expander::new(self.sample_rate);
        self.de_esser = DeEsser::new(self.sample_rate);
        self.initialized = false;
        self.comp_env = 0.0;
        self.reverb_energy = 0.0;
        self.pre_delay.clear();
        for c in self.combs_l.iter_mut().chain(self.combs_r.iter_mut()) {
            c.clear();
        }
        for a in self.allpass_l.iter_mut().chain(self.allpass_r.iter_mut()) {
            a.clear();
        }
    }

    #[cfg(test)]
    pub fn prepare_block(&mut self, p: &VocalParams) {
        self.prepare_block_for_mode(p, false);
    }

    /// Update filter coefficients and control targets once per audio buffer.
    #[inline]
    pub fn prepare_block_for_mode(&mut self, p: &VocalParams, speaker_mode: bool) {
        if self.speaker_mode != speaker_mode {
            self.speaker_mode = speaker_mode;
            self.warmth = Biquad::identity();
            if !speaker_mode {
                self.warmth.set_peaking(self.sample_rate, 185.0, 0.9, 1.4);
            }
            self.hpf.last_param = f32::NAN;
            self.limiter = PeakLimiter::new(self.sample_rate);
        }
        self.threshold = p.compression.clamp(0.16, 0.23);
        self.gain_target = 10.0_f32.powf(p.gain_db.clamp(-18.0, 30.0) / 20.0);
        self.vol_target = p.monitor_volume.clamp(0.0, 1.0) * 1.25;
        if self.bypass && !p.bypass && self.dry_fraction == 1.0 {
            // Clear frozen filter / reverb history before fading out of bypass.
            self.reset();
            self.initialized = true;
        }
        self.bypass = p.bypass;
        self.expander.min_gain = 10.0_f32.powf(-p.quiet_reduction_db.clamp(0.0, 18.0) / 20.0);
        self.de_esser.amount = if self.sample_rate >= 16000.0 {
            p.de_ess.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.mud_cut
            .set_peaking(self.sample_rate, 320.0, 1.15, p.body_db.clamp(-6.0, 4.0));
        self.wet_target = p.wet.clamp(0.0, 1.0);
        if speaker_mode {
            self.wet_target *= 0.45;
        }
        self.feedback_target = 0.68 + 0.27 * p.room.clamp(0.0, 1.0);
        self.damping_target = 0.15 + 0.50 * p.damping.clamp(0.0, 1.0);
        self.hpf.set_highpass(
            self.sample_rate,
            p.highpass_hz
                .clamp(if speaker_mode { 150.0 } else { 0.0 }, 400.0),
        );
        if !self.initialized {
            self.initialized = true;
            self.dry_fraction = if p.bypass { 1.0 } else { 0.0 };
            self.gain_cur = self.gain_target;
            self.vol_cur = self.vol_target;
            self.wet_cur = self.wet_target;
        }
        self.presence
            .set_highshelf(self.sample_rate, 4200.0, p.presence_db.clamp(-6.0, 8.0));
    }

    #[inline]
    pub fn process_sample(&mut self, mono_in: f32) -> (f32, f32, bool) {
        // Smooth slider targets per sample so dragging never causes zipper clicks
        self.gain_cur += (self.gain_target - self.gain_cur) * self.param_smooth;
        self.vol_cur += (self.vol_target - self.vol_cur) * self.param_smooth;
        self.wet_cur += (self.wet_target - self.wet_cur) * self.param_smooth;

        let mono_in = if mono_in.is_finite() { mono_in } else { 0.0 };
        let dry = mono_in * self.gain_cur * self.vol_cur;
        let step = 1.0 / (0.008 * self.sample_rate);
        if self.bypass {
            self.dry_fraction = (self.dry_fraction + step).min(1.0);
            if self.dry_fraction >= 1.0 {
                if self.speaker_mode {
                    let (l, r) = self.limiter.process(dry, dry);
                    return (l, r, dry.abs() > 0.96);
                }
                return (dry, dry, dry.abs() > 0.96);
            }
        } else {
            self.dry_fraction = (self.dry_fraction - step).max(0.0);
        }

        // 2. Butterworth HPF + Studio Vocal EQ
        let mut x = self.expander.process(self.hpf.process(mono_in)) * self.gain_cur;
        x = self.mud_cut.process(x);
        x = self.warmth.process(x);
        x = self.presence.process(x);
        x = self.de_esser.process(x);

        // Soft knee into a 2:1 compressor. Keep quiet passages close to unity.
        let abs_x = x.abs();
        let comp_coeff = if abs_x > self.comp_env {
            self.comp_attack
        } else {
            self.comp_release
        };
        self.comp_env += (abs_x - self.comp_env) * comp_coeff;
        let threshold = self.threshold;
        if self.comp_env > threshold - 0.05 {
            let over = if self.comp_env < threshold + 0.05 {
                let knee = self.comp_env - (threshold - 0.05);
                threshold + knee * knee / 0.20
            } else {
                self.comp_env
            };
            x *= (threshold / over).sqrt();
        }
        x *= 1.20;

        // 4. Stereo Freeverb (auto-bypassed when dry & tail decayed to zero)
        let (wl, wr) = if self.wet_cur > 0.001 || self.reverb_energy > 1e-5 {
            let pre = self.pre_delay.delay(x) * 0.032;
            let fb = self.feedback_target;
            let damp = self.damping_target;
            let mut l = 0.0;
            let mut r = 0.0;
            for c in &mut self.combs_l {
                l += c.comb(pre, fb, damp);
            }
            for c in &mut self.combs_r {
                r += c.comb(pre, fb, damp);
            }
            for a in &mut self.allpass_l {
                l = a.allpass(l, 0.5);
            }
            for a in &mut self.allpass_r {
                r = a.allpass(r, 0.5);
            }
            self.reverb_energy = self.reverb_energy * 0.999 + (l.abs() + r.abs()) * 0.001;
            (l, r)
        } else {
            (0.0, 0.0)
        };

        // Keep the direct voice in front, including in the larger rooms.
        let dry_mix = 1.0 - self.wet_cur * 0.05;
        let raw_l = (x * dry_mix + wl * self.wet_cur * 1.35) * self.vol_cur;
        let raw_r = (x * dry_mix + wr * self.wet_cur * 1.35) * self.vol_cur;

        let clipped = raw_l.abs() > 0.96 || raw_r.abs() > 0.96;
        let blend = |wet: f32| wet + self.dry_fraction * (dry - wet);
        let (out_l, out_r) = if self.speaker_mode {
            self.limiter.process(blend(raw_l), blend(raw_r))
        } else {
            (blend(limit(raw_l)), blend(limit(raw_r)))
        };

        if !out_l.is_finite() || !out_r.is_finite() {
            self.reset();
            return (0.0, 0.0, false);
        }

        (out_l, out_r, clipped)
    }
}

#[inline]
pub fn linear_to_db(val: f32) -> f32 {
    if val <= 1e-5 {
        -100.0
    } else {
        (20.0 * val.log10()).clamp(-100.0, 6.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_eq_and_wet_mix() {
        let mut dsp = VocalDsp::new(48000);
        let p = VocalParams {
            highpass_hz: 60.,
            wet: 0.6,
            ..Default::default()
        };
        dsp.prepare_block_for_mode(&p, true);
        assert_eq!(dsp.hpf.last_param, 150.);
        assert_eq!(dsp.wet_cur, 0.45 * p.wet);
        let mut power = 0.;
        for i in 0..24000 {
            let x = (i as f32 * 80. * 2. * PI / 48000.).sin();
            assert_eq!(dsp.warmth.process(x), x);
            let y = dsp.hpf.process(x);
            if i >= 12000 {
                power += y * y;
            }
        }
        let db = 10. * (power / 6000.).log10();
        eprintln!("80 Hz HPF {db:.2} dB, wet {}", dsp.wet_cur);
        assert!(db < -10.);
        dsp.prepare_block(&p);
        assert_eq!(dsp.hpf.last_param, 60.);
        assert_eq!(dsp.warmth.last_param, 1.4);
        assert_eq!(dsp.wet_target, p.wet);
    }

    #[test]
    fn speaker_limiter_tracks_peaks_without_flattening_cycles() {
        let mut lim = PeakLimiter::new(48000.);
        assert_eq!(lim.process(-0.8, 0.6), (-0.8, 0.6));
        let mut error = 0.;
        let mut power = 0.;
        let mut peak = 0.0_f32;
        for i in 0..24000 {
            let x = (i as f32 * 2. * PI / 48.).sin();
            let (l, r) = lim.process(2. * x, -x);
            assert!(l.abs() <= 0.961);
            if i >= 4800 {
                assert_eq!(r, -0.5 * l);
                peak = peak.max(l.abs());
                error += (l - 0.92 * x).powi(2);
                power += l * l;
            }
        }
        let relative = (error / power).sqrt();
        eprintln!(
            "2x steady peak {peak:.6}, relative RMS error {:.6}%",
            relative * 100.
        );
        assert!((peak - 0.92).abs() < 0.001 && relative < 0.001);
        for _ in 0..3120 {
            lim.process(0., 0.);
        }
        assert!((0.75..0.85).contains(&lim.gain));
    }

    #[test]
    fn dry_is_uncolored_and_does_not_replay_tail() {
        let mut d = VocalDsp::new(48000);
        let p = VocalParams { bypass: true, ..Default::default() };
        let mut p = VocalParams {
            monitor_volume: 0.8,
            gain_db: 0.0,
            ..p
        };
        d.prepare_block(&p);
        for v in [0.3, -0.44, 0.9, 0.0] {
            assert_eq!(d.process_sample(v), (v, v, false));
        }
        p = VocalParams::from_preset("close", Some(&p));
        d.prepare_block(&p);
        for _ in 0..5000 {
            d.process_sample(0.3);
        }
        d.prepare_block(&VocalParams { bypass: true, ..p.clone() });
        for _ in 0..1000 {
            d.process_sample(0.0);
        }
        d.prepare_block(&p);
        for _ in 0..6000 {
            assert_eq!(d.process_sample(0.0).0, 0.0);
        }
    }

    #[test]
    fn presets_preserve_trim_and_keep_quiet_vocals_audible() {
        let mut params = VocalParams {
            gain_db: 14.0,
            monitor_volume: 0.8,
            ..Default::default()
        };
        for mode in crate::models::PRESETS.iter().map(|p| p.id) {
            params = VocalParams::from_preset(mode, Some(&params));
            assert_eq!(params.gain_db, 14.0);
            assert_eq!(params.monitor_volume, 0.8);
            let mut d = VocalDsp::new(48000);
            d.prepare_block(&params);
            for db in [-30.0f32, -20.0] {
                let mut peak = 0.0f32;
                let amp = 10.0_f32.powf(db / 20.0);
                for i in 0..96000 {
                    let v = amp * (i as f32 * 2.0 * PI * 220.0 / 48000.0).sin();
                    let sample = d.process_sample(v).0;
                    if i > 72000 {
                        peak = peak.max(sample.abs());
                    }
                }
                let output = linear_to_db(peak);
                eprintln!("{mode} {db} dBFS -> {output:.1} dBFS");
                assert!(output >= db + 10.0 && output <= -1.0);
            }
        }
        params.gain_db = 7.5;
        assert_eq!(VocalParams::from_preset("close", Some(&params)).gain_db, 7.5);
    }

    #[test]
    fn de_esser_targets_sibilance_and_preserves_midrange() {
        let rms = |freq: f32, amount: f32| {
            let mut d = VocalDsp::new(48000);
            let mut p = VocalParams::from_preset("close", None);
            p.wet = 0.0;
            p.quiet_reduction_db = 0.0;
            p.de_ess = amount;
            d.prepare_block(&p);
            let mut e = 0.0;
            for i in 0..12000 {
                let v = (i as f32 * 2.0 * PI * freq / 48000.0).sin() * 0.045;
                let y = d.process_sample(v).0;
                if i >= 6000 {
                    e += y * y;
                }
            }
            (e / 6000.0f32).sqrt()
        };
        let delta = |f| linear_to_db(rms(f, 0.65) / rms(f, 0.0));
        eprintln!(
            "De-esser change at 1k / 8k: {:.2} / {:.2} dB",
            delta(1000.0),
            delta(8000.0)
        );
        assert!(delta(1000.0).abs() < 0.1);
        assert!(delta(8000.0) < -3.0);
    }

    #[test]
    fn expander_learns_room_opens_fast_and_holds_quiet_tails() {
        let mut gate = Expander::new(48000.0);
        gate.min_gain = 10.0_f32.powf(-12.0 / 20.0);
        let mut seed = 41u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as i32 as f32 / i32::MAX as f32 * 0.008
        };
        for _ in 0..96000 {
            gate.process(noise());
        }
        eprintln!("Room attenuation: {:.1} dB", linear_to_db(gate.gain));
        assert!((gate.gain - gate.min_gain).abs() < 0.01);
        for _ in 0..200 {
            gate.process(0.06);
        }
        assert!(gate.gain > 0.97);
        for _ in 0..4800 {
            gate.process(noise());
        }
        assert!(gate.gain > 0.97);
        for _ in 0..36000 {
            gate.process(noise());
        }
        assert!(gate.gain < 0.28);
    }

    #[test]
    fn limiter_is_linear_below_knee_and_bounded_above() {
        for i in -800..=800 {
            let x = i as f32 / 1000.0;
            assert_eq!(limit(x), x);
        }
        for x in [-50.0, -1.0, 0.81, 1.0, 50.0] {
            assert!(limit(x).abs() < 0.961);
        }
    }

    #[test]
    #[ignore = "run with --profile fast for a local timing profile"]
    fn warm_callback_profile() {
        use std::hint::black_box;
        use std::time::Instant;
        for (rate, frames) in [(44100, 147), (48000, 160), (48000, 480), (96000, 320)] {
            let p = VocalParams::from_preset("close", None);
            let mut d = VocalDsp::new(rate);
            let mut times = Vec::with_capacity(3000);
            let block: Vec<_> = (0..frames)
                .map(|i| {
                    let phase = i as f32 * 2.0 * PI / rate as f32;
                    0.25 * (phase * 330.0).sin() + 0.03 * (phase * 7300.0).sin()
                })
                .collect();
            for i in 0..3100 {
                let t = Instant::now();
                d.prepare_block(black_box(&p));
                for s in &block {
                    let (l, r, _) = black_box(d.process_sample(*s));
                    assert!(l.is_finite() && r.is_finite());
                }
                if i >= 100 {
                    times.push(t.elapsed().as_nanos() as f64 / 1000.0);
                }
            }
            times.sort_unstable_by(f64::total_cmp);
            eprintln!(
                "{rate} Hz x {frames}: p50 {:.1} us, p99 {:.1} us, max {:.1} us, budget {:.1} us",
                times[1500],
                times[2970],
                times[2999],
                frames as f64 * 1e6 / rate as f64
            );
        }
    }

    #[test]
    fn old_custom_settings_keep_gain_and_effects_off() {
        let mut old = serde_json::to_value(VocalParams::default()).unwrap();
        old["gainDb"] = 10.0.into();
        for name in ["bypass", "bodyDb", "deEss", "quietReductionDb"] {
            old.as_object_mut().unwrap().remove(name);
        }
        let p: VocalParams = serde_json::from_value(old).unwrap();
        assert_eq!(
            (p.gain_db, p.body_db, p.de_ess, p.quiet_reduction_db),
            (10.0, -2.5, 0.0, 0.0)
        );
        let warm = VocalParams::from_preset("close", Some(&p));
        assert_eq!(
            (warm.denoise, warm.monitor_enabled, warm.bypass),
            (0.0, false, false)
        );
        assert_eq!(warm.bgm_volume, p.bgm_volume);
    }

    #[test]
    fn dsp_produces_finite_stereo_reverb() {
        let mut dsp = VocalDsp::new(48000);
        let params = VocalParams::from_preset("ballad", None);
        dsp.prepare_block(&params);
        let mut energy = 0.0f32;
        for i in 0..6400 {
            let s = if i < 300 {
                (i as f32 * 0.09).sin() * 0.25
            } else {
                0.0
            };
            let (l, r, _) = dsp.process_sample(s);
            assert!(l.is_finite() && r.is_finite());
            if i > 2000 {
                energy += l.abs() + r.abs();
            }
        }
        assert!(energy > 0.05, "Expected lush audible reverb tail");
    }

    #[test]
    fn dsp_remains_stable_at_low_sample_rate() {
        let mut dsp = VocalDsp::new(8000);
        let mut params = VocalParams::from_preset("silver", None);
        params.presence_db = 6.0;
        dsp.prepare_block(&params);
        for i in 0..2000 {
            let s = (i as f32 * 0.2).sin() * 0.3;
            let (l, r, _) = dsp.process_sample(s);
            assert!(l.is_finite() && r.is_finite() && l.abs() <= 1.0 && r.abs() <= 1.0);
        }
    }
}
