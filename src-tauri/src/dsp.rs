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
        let f = freq_hz.clamp(20.0, max_f.min(400.0));
        let w0 = 2.0 * PI * (f / sr.max(8000.0));
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * 0.70710678);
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

/// Studio-grade, zero-allocation hard-real-time vocal DSP chain:
/// Smoothed Preamp Gain -> 2nd-order Butterworth HPF ->
/// Boxiness Cut (-2.5dB @ 320Hz) -> Vocal Warmth (+1.4dB @ 185Hz) ->
/// Air/Presence Shelf (@ 4.2kHz) -> Vocal Compressor w/ Makeup ->
/// 6ms Tight Pre-Delay + Full 8-Comb / 4-Allpass Stereo Freeverb (auto-bypassed when dry) ->
/// Smooth Analog-Style Soft Limiter.
pub struct VocalDsp {
    sample_rate: f32,
    hpf: Biquad,
    mud_cut: Biquad,
    warmth: Biquad,
    presence: Biquad,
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
            hpf: Biquad::identity(),
            mud_cut,
            warmth,
            presence: Biquad::identity(),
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
        self.hpf.reset();
        self.mud_cut.reset();
        self.warmth.reset();
        self.presence.reset();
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

    /// Updates block-rate targets & filter coefficients once per audio buffer (zero per-sample powf/cos/sin).
    #[inline]
    pub fn prepare_block(&mut self, p: &VocalParams) {
        self.gain_target = 10.0_f32.powf(p.gain_db.clamp(-18.0, 30.0) / 20.0);
        self.vol_target = p.monitor_volume.clamp(0.0, 1.0) * 1.25;
        self.wet_target = p.wet.clamp(0.0, 1.0);
        self.feedback_target = 0.68 + 0.27 * p.room.clamp(0.0, 1.0);
        self.damping_target = 0.15 + 0.50 * p.damping.clamp(0.0, 1.0);
        self.hpf.set_highpass(self.sample_rate, p.highpass_hz);
        self.presence
            .set_highshelf(self.sample_rate, 4200.0, p.presence_db.clamp(-6.0, 8.0));
    }

    #[inline]
    pub fn process_sample(&mut self, mono_in: f32) -> (f32, f32, bool) {
        // Smooth slider targets per sample so dragging never causes zipper clicks
        self.gain_cur += (self.gain_target - self.gain_cur) * self.param_smooth;
        self.vol_cur += (self.vol_target - self.vol_cur) * self.param_smooth;
        self.wet_cur += (self.wet_target - self.wet_cur) * self.param_smooth;

        // 1. Preamp input gain
        let mut x = mono_in * self.gain_cur;

        // 2. Butterworth HPF + Studio Vocal EQ
        x = self.hpf.process(x);
        x = self.mud_cut.process(x);
        x = self.warmth.process(x);
        x = self.presence.process(x);

        // 3. Vocal Compressor with gentle automatic makeup (+3.4 dB)
        let abs_x = x.abs();
        let comp_coeff = if abs_x > self.comp_env {
            self.comp_attack
        } else {
            self.comp_release
        };
        self.comp_env += (abs_x - self.comp_env) * comp_coeff;
        const COMP_THRESH: f32 = 0.14;
        if self.comp_env > COMP_THRESH {
            let over = self.comp_env / COMP_THRESH;
            x *= over.powf(-0.66);
        }
        x *= 1.48;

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

        let dry_mix = 1.0 - self.wet_cur * 0.28;
        let raw_l = (x * dry_mix + wl * self.wet_cur * 1.35) * self.vol_cur;
        let raw_r = (x * dry_mix + wr * self.wet_cur * 1.35) * self.vol_cur;

        let clipped = raw_l.abs() > 0.96 || raw_r.abs() > 0.96;
        let out_l = (raw_l * 1.02).tanh() * 0.96;
        let out_r = (raw_r * 1.02).tanh() * 0.96;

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
    fn dsp_produces_finite_stereo_reverb() {
        let mut dsp = VocalDsp::new(48000);
        let params = VocalParams::from_preset("ktv", None);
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
        let mut params = VocalParams::from_preset("studio", None);
        params.presence_db = 6.0;
        dsp.prepare_block(&params);
        for i in 0..2000 {
            let s = (i as f32 * 0.2).sin() * 0.3;
            let (l, r, _) = dsp.process_sample(s);
            assert!(l.is_finite() && r.is_finite() && l.abs() <= 1.0 && r.abs() <= 1.0);
        }
    }
}
