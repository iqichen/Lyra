use crate::models::{AppSettings, VocalParams};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceTuning {
    gain_db: f32,
    compression: f32,
    reduction: f32,
    de_ess: f32,
    presence: f32,
    body: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    tuning: VoiceTuning,
    original: VocalParams,
    preset: String,
}

impl Profile {
    pub fn adjust(&self, vocal: &mut VocalParams) {
        let t = &self.tuning;
        vocal.compression = t.compression.clamp(0.16, 0.23);
        vocal.de_ess = (vocal.de_ess + t.de_ess.clamp(0., 0.12)).clamp(0., 1.);
        vocal.quiet_reduction_db =
            (vocal.quiet_reduction_db + t.reduction.clamp(-2., 3.)).clamp(0., 18.);
        vocal.presence_db = (vocal.presence_db + t.presence.clamp(-1., 0.5)).clamp(-4., 8.);
        vocal.body_db = (vocal.body_db + t.body.clamp(0., 0.5)).clamp(-6., 4.);
    }
}

pub fn apply(s: &mut AppSettings, tuning: Option<VoiceTuning>) {
    let mut original = s
        .profile
        .take()
        .map(|old| (old.original, old.preset))
        .unwrap_or_else(|| (s.vocal.clone(), s.vocal_preset.clone()));
    original.0.monitor_enabled = false;
    let mut vocal = original.0.clone();
    if let Some(tuning) = tuning {
        // Recalibrating a factory preset starts at the factory curve to avoid stacking.
        if crate::models::PRESETS
            .iter()
            .any(|p| p.id == s.vocal_preset)
            && s.vocal_preset != original.1
        {
            vocal = VocalParams::from_preset(&s.vocal_preset, Some(&s.vocal));
        } else if s.vocal_preset != original.1 {
            vocal = s.vocal.clone();
        }
        vocal.gain_db = tuning.gain_db.clamp(-12., 22.);
        let profile = Profile {
            tuning,
            original: original.0,
            preset: original.1,
        };
        profile.adjust(&mut vocal);
        s.profile = Some(profile);
    } else {
        s.vocal_preset = original.1;
    }
    vocal.monitor_volume = s.vocal.monitor_volume;
    vocal.bgm_volume = s.vocal.bgm_volume;
    vocal.denoise = s.vocal.denoise;
    vocal.monitor_enabled = s.vocal.monitor_enabled;
    vocal.bypass = s.vocal.bypass;
    s.vocal = vocal;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calibration_is_reversible_and_does_not_stack() {
        let mut s = AppSettings::default();
        let t = VoiceTuning {
            gain_db: 12.,
            compression: 0.16,
            reduction: 3.,
            de_ess: 0.12,
            presence: -1.,
            body: 0.5,
        };
        let old = s.vocal.clone();
        apply(&mut s, Some(t.clone()));
        apply(&mut s, Some(t));
        assert_eq!(s.vocal.gain_db, 12.);
        assert_eq!(s.vocal.de_ess, old.de_ess + 0.12);
        s.vocal.bgm_volume = 0.37;
        apply(&mut s, None);
        assert_eq!(s.vocal.gain_db, old.gain_db);
        assert_eq!(s.vocal.de_ess, old.de_ess);
        assert_eq!(s.vocal.bgm_volume, 0.37);
    }
}
