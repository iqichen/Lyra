use serde::{Deserialize, Serialize};

fn default_compression() -> f32 { 0.20 }

fn default_denoise() -> f32 {
    0.0
}

pub(crate) fn default_monitor_volume() -> f32 {
    0.45
}

pub(crate) fn default_bgm_volume() -> f32 {
    0.50
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VocalParams {
    #[serde(default = "default_compression")]
    pub compression: f32,
    pub gain_db: f32,
    #[serde(default = "default_monitor_volume")]
    pub monitor_volume: f32,
    #[serde(default = "default_bgm_volume")]
    pub bgm_volume: f32,
    pub highpass_hz: f32,
    #[serde(default = "default_denoise")]
    pub denoise: f32,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub de_ess: f32,
    #[serde(default)]
    pub quiet_reduction_db: f32,
    #[serde(default = "default_body")]
    pub body_db: f32,
    pub presence_db: f32,
    pub wet: f32,
    pub room: f32,
    pub damping: f32,
    pub monitor_enabled: bool,
}

fn default_body() -> f32 {
    -2.5
}

#[derive(Clone, Copy, Serialize)]
pub struct VocalPreset {
    pub id: &'static str,
    group: &'static str,
    label: &'static str,
    desc: &'static str,
    #[serde(skip)]
    tuning: [f32; 8],
}

const fn preset(id: &'static str, group: &'static str, label: &'static str,
                desc: &'static str, tuning: [f32; 8]) -> VocalPreset {
    VocalPreset { id, group, label, desc, tuning }
}

pub const DEFAULT_PRESET: &str = "close";
// HPF Hz, 320 Hz dB, presence dB, de-essing %, expander dB, wet %, room %, damping %.
// Keep the catalog and UI ordering in one place. The first row matches the user's approved mix.
#[rustfmt::skip]
pub const PRESETS: &[VocalPreset] = &[
    preset("close",   "近唱", "耳畔暖声", "贴耳柔和 · 轻混响", [75.,  0.,  -0.5, 50.,  9.,  7., 33., 60.]),
    preset("detail",  "近唱", "细节特写", "清晰咬字 · 无混响", [82., -1.,   0.5, 42.,  5.,  0., 20., 55.]),
    preset("breath",  "近唱", "气声轻唱", "保留气息 · 短尾音", [68.,  0.5,  1.,  32.,  2.,  9., 25., 43.]),
    preset("night",   "近唱", "深夜低语", "收敛高频 · 静底噪", [90.,  1.,  -2.,  67., 13.,  4., 24., 78.]),
    preset("ballad",  "流行", "抒情慢歌", "柔和延展 · 中尾音", [78.,  0.,   0.,  48.,  6., 17., 55., 58.]),
    preset("bright",  "流行", "晴空日系", "明亮轻盈 · 透气感", [98., -1.5, 2.,  52.,  7., 12., 42., 35.]),
    preset("groove",  "流行", "律动节拍", "突出节奏 · 紧尾音", [95., -2.,   1.5, 45., 10.,  4., 18., 65.]),
    preset("power",   "流行", "高音主唱", "柔化尖峰 · 厚中频", [85.,  1.,  -1.,  72.,  7., 13., 47., 67.]),
    preset("velvet",  "音色", "丝绒低音", "低频饱满 · 暖暗色", [60.,  1.5, -1.5, 52.,  6.,  8., 36., 72.]),
    preset("silver",  "音色", "清透银声", "削弱闷感 · 亮泛音", [88., -3.,   2.5, 44.,  6.,  8., 30., 30.]),
    preset("soft",    "音色", "柔雾去齿", "强去齿音 · 柔高频", [80.,  0.,  -2.5, 82.,  8., 11., 40., 80.]),
    preset("radio",   "音色", "电台独白", "突出中频 · 干净近声", [105., 2.,  -0.5, 58., 12.,  0., 20., 60.]),
    preset("wood",    "空间", "木屋弹唱", "小空间 · 温润短响", [72.,  0.5, -0.5, 40.,  6., 14., 29., 70.]),
    preset("club",    "空间", "小型现场", "人声靠前 · 活泼反射", [90., -1.5, 1.,  48.,  8., 20., 49., 39.]),
    preset("theatre", "空间", "剧院舞台", "宽阔声场 · 温暖尾韵", [83., -0.5, 0.,  57.,  6., 26., 70., 64.]),
    preset("aurora",  "空间", "极光回廊", "空灵长响 · 明亮泛音", [100.,-2.,   1.5, 60.,  4., 34., 83., 36.]),
];

impl Default for VocalParams {
    fn default() -> Self { Self::from_preset(DEFAULT_PRESET, None) }
}

impl VocalParams {
    pub fn from_preset(id: &str, base: Option<&VocalParams>) -> Self {
        let row = PRESETS.iter().find(|p| p.id == id).unwrap_or(&PRESETS[0]);
        let [highpass_hz, body_db, presence_db, de_ess, quiet_reduction_db, wet, room, damping] = row.tuning;
        Self {
            compression: default_compression(),
            gain_db: base.map_or(14.0, |p| p.gain_db),
            monitor_volume: base.map_or_else(default_monitor_volume, |p| p.monitor_volume),
            bgm_volume: base.map_or_else(default_bgm_volume, |p| p.bgm_volume),
            monitor_enabled: base.is_some_and(|p| p.monitor_enabled),
            // Continuous AI denoising is an independent latency choice.
            denoise: base.map_or(0.0, |p| p.denoise),
            bypass: false,
            highpass_hz, body_db, presence_db, quiet_reduction_db,
            de_ess: de_ess / 100.0, wet: wet / 100.0, room: room / 100.0, damping: damping / 100.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FontOption {
    pub id: String,
    pub label: String,
    pub family: String,
    pub format: String,
    pub revision: String,
}

fn default_lyric_font() -> String {
    String::new()
}

pub const LYRIC_COLORS: &[&str] = &["amber", "moon", "sky", "sakura", "mint", "violet"];

pub fn normalize_lyric_color(id: &str) -> String {
    if LYRIC_COLORS.contains(&id) {
        id.to_string()
    } else {
        "amber".to_string()
    }
}

fn default_lyric_color() -> String {
    "amber".to_string()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VolumeMix {
    pub master: u32,
    pub monitor: f32,
    pub bgm: f32,
}

pub fn default_speaker_mix() -> VolumeMix {
    VolumeMix {
        master: 75,
        monitor: 0.75,
        bgm: 0.70,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_master_volume")]
    pub master_volume: u32,
    #[serde(default = "default_speaker_mix")]
    pub speaker_mix: VolumeMix,
    pub overlay_x: Option<i32>,
    pub overlay_y: Option<i32>,
    pub font_size: u32,
    pub offset_ms: i64,
    pub click_through: bool,
    pub overlay_hidden: bool,
    pub bilingual: bool,
    #[serde(default = "default_lyric_font")]
    pub lyric_font: String,
    #[serde(default = "default_lyric_color")]
    pub lyric_color: String,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    #[serde(default)]
    pub exclusive_mode: bool,
    #[serde(default)]
    pub bgm_device: Option<String>,
    #[serde(default)]
    pub profile: Option<crate::calibration::Profile>,
    pub vocal_preset: String,
    pub vocal: VocalParams,
}

pub fn default_master_volume() -> u32 {
    40
}

impl AppSettings {
    pub fn active_master(&self, speaker_mode: bool) -> u32 {
        if speaker_mode {
            self.speaker_mix.master
        } else {
            self.master_volume
        }
    }

    pub fn active_vocal(&self, speaker_mode: bool) -> VocalParams {
        let mut vocal = self.vocal.clone();
        if speaker_mode {
            vocal.monitor_volume = self.speaker_mix.monitor;
            vocal.bgm_volume = self.speaker_mix.bgm;
        }
        vocal
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            master_volume: default_master_volume(),
            speaker_mix: default_speaker_mix(),
            overlay_x: None,
            overlay_y: None,
            font_size: 32,
            offset_ms: 0,
            click_through: false,
            overlay_hidden: true,
            bilingual: true,
            lyric_font: default_lyric_font(),
            lyric_color: default_lyric_color(),
            input_device: None,
            output_device: None,
            exclusive_mode: true,
            bgm_device: None,
            profile: None,
            vocal_preset: DEFAULT_PRESET.into(),
            vocal: VocalParams::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Microphone,
    Cable,
    Headphones,
    Speaker,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub id: String,
    pub kind: DeviceKind,
    pub name: String,
    pub is_default: bool,
    pub is_input: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTelemetry {
    pub bgm_pitch_semitones: i8,
    pub bgm_pitch_delay_ms: f32,
    pub session_id: u64,
    pub bridge_reconnecting: bool,
    pub output_format: String,
    pub bgm_format: String,
    pub recording: bool,
    pub recording_sec: u64,
    pub recording_failed: bool,
    pub feedback_limited: bool,
    pub speaker_mode: bool,
    pub speaker_percent: u32,
    pub online: bool,
    pub recovering: bool,
    pub monitor_enabled: bool,
    pub latency_ms: Option<f32>,
    pub output_rate: u32,
    pub output_period: u32,
    pub denoise_delay_ms: f32,
    pub mic_queue_ms: f32,
    pub dropped_frames: u32,
    pub raw_mode: bool,
    pub exclusive_active: bool,
    pub bgm_active: bool,
    pub xruns: u32,
    pub input_rms_db: f32,
    pub input_treble_db: f32,
    pub input_peak_db: f32,
    pub vocal_rms_db: f32,
    pub vocal_peak_db: f32,
    pub output_rms_db: f32,
    pub output_peak_db: f32,
    pub clipping: bool,
    pub error: String,
    pub active_input: String,
    pub active_output: String,
    pub active_bgm: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrackDetails {
    pub subtitle: String,
    pub album_artist: String,
    pub genres: Vec<String>,
    pub track_number: i32,
    pub album_track_count: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    pub connected: bool,
    pub is_playing: bool,
    pub from_smtc: bool,
    pub can_seek: bool,
    pub playback_rate: f64,
    pub details: TrackDetails,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track_key: String,
    pub track_generation: u64,
    pub revision: u64,
    pub position_ms: i64,
    pub duration_ms: i64,
    /// Content-hashed versioned cover token served via `lyracover://` protocol.
    pub cover_id: Option<String>,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LyricWord {
    pub text: String,
    pub start_ms: i64,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub start_ms: i64,
    pub duration_ms: i64,
    pub text: String,
    pub translation: Option<String>,
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LyricsPayload {
    pub track_key: String,
    pub track_generation: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source: String,
    pub has_translation: bool,
    pub duration_ms: i64,
    pub lines: Vec<LyricLine>,
}

/// Atomic media snapshot combining playback state and matched lyrics under a single revision.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSnapshot {
    pub playback: PlaybackState,
    pub lyrics: Option<LyricsPayload>,
}

#[cfg(test)]
mod preset_tests {
    use super::*;

    #[test]
    fn sixteen_distinct_presets_keep_input_levels_and_monitor_state() {
        let base = VocalParams {
            gain_db: 11.0,
            monitor_volume: 0.8,
            bgm_volume: 0.5,
            denoise: 0.15,
            monitor_enabled: true,
            bypass: true,
            ..Default::default()
        };
        assert_eq!(PRESETS.len(), 16);
        assert_eq!(PRESETS[0].id, DEFAULT_PRESET);
        assert_eq!(PRESETS[0].tuning, [75., 0., -0.5, 50., 9., 7., 33., 60.]);
        for (i, row) in PRESETS.iter().enumerate() {
            assert_eq!(PRESETS.iter().filter(|p| p.group == row.group).count(), 4);
            for earlier in &PRESETS[..i] {
                assert_ne!(row.label, earlier.label);
                assert_ne!(row.id, earlier.id);
                assert_ne!(row.tuning, earlier.tuning);
            }
            let next = VocalParams::from_preset(row.id, Some(&base));
            assert_eq!(next.gain_db, base.gain_db);
            assert_eq!(next.monitor_volume, base.monitor_volume);
            assert_eq!(next.bgm_volume, base.bgm_volume);
            assert_eq!(next.denoise, base.denoise);
            assert!(next.monitor_enabled && !next.bypass);
        }
    }
}
