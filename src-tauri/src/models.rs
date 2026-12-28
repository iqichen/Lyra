use serde::{Deserialize, Serialize};

fn default_denoise() -> f32 {
    0.0
}

fn default_bgm_volume() -> f32 {
    0.90
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VocalParams {
    pub gain_db: f32,
    pub monitor_volume: f32,
    #[serde(default = "default_bgm_volume")]
    pub bgm_volume: f32,
    pub highpass_hz: f32,
    #[serde(default = "default_denoise")]
    pub denoise: f32,
    pub presence_db: f32,
    pub wet: f32,
    pub room: f32,
    pub damping: f32,
    pub monitor_enabled: bool,
}

impl Default for VocalParams {
    fn default() -> Self {
        Self::from_preset("ktv", None)
    }
}

impl VocalParams {
    pub fn from_preset(preset: &str, base: Option<&VocalParams>) -> Self {
        let mut p = base.cloned().unwrap_or(Self {
            gain_db: 10.0,
            monitor_volume: 0.78,
            bgm_volume: 0.90,
            highpass_hz: 95.0,
            denoise: 0.0,
            presence_db: 2.5,
            wet: 0.24,
            room: 0.58,
            damping: 0.45,
            monitor_enabled: false,
        });

        match preset.to_ascii_lowercase().as_str() {
            "dry" => {
                p.highpass_hz = 80.0;
                p.presence_db = 1.0;
                p.wet = 0.0;
                p.room = 0.30;
                p.damping = 0.50;
            }
            "studio" => {
                p.highpass_hz = 100.0;
                p.presence_db = 3.0;
                p.wet = 0.15;
                p.room = 0.44;
                p.damping = 0.56;
            }
            "hall" => {
                p.highpass_hz = 85.0;
                p.presence_db = 2.0;
                p.wet = 0.35;
                p.room = 0.82;
                p.damping = 0.38;
            }
            _ => {
                // "ktv"
                p.highpass_hz = 95.0;
                p.presence_db = 2.5;
                p.wet = 0.24;
                p.room = 0.58;
                p.damping = 0.45;
            }
        }
        p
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

fn default_overlay_surface() -> String {
    "light".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub overlay_x: Option<i32>,
    pub overlay_y: Option<i32>,
    pub font_size: u32,
    pub offset_ms: i64,
    pub click_through: bool,
    pub overlay_hidden: bool,
    pub bilingual: bool,
    #[serde(default = "default_lyric_font")]
    pub lyric_font: String,
    #[serde(default = "default_overlay_surface")]
    pub overlay_surface: String,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    #[serde(default)]
    pub exclusive_mode: bool,
    #[serde(default)]
    pub bgm_device: Option<String>,
    pub vocal_preset: String,
    pub vocal: VocalParams,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            overlay_x: None,
            overlay_y: None,
            font_size: 40,
            offset_ms: 0,
            click_through: false,
            overlay_hidden: false,
            bilingual: true,
            lyric_font: default_lyric_font(),
            overlay_surface: default_overlay_surface(),
            input_device: None,
            output_device: None,
            exclusive_mode: false,
            bgm_device: None,
            vocal_preset: "ktv".to_string(),
            vocal: VocalParams::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub is_input: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTelemetry {
    pub online: bool,
    pub recovering: bool,
    pub monitor_enabled: bool,
    pub latency_ms: f32,
    pub raw_mode: bool,
    pub exclusive_active: bool,
    pub bgm_active: bool,
    pub xruns: u32,
    pub input_rms_db: f32,
    pub input_peak_db: f32,
    pub vocal_rms_db: f32,
    pub output_rms_db: f32,
    pub output_peak_db: f32,
    pub clipping: bool,
    pub error: String,
    pub active_input: String,
    pub active_output: String,
    pub active_bgm: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    pub connected: bool,
    pub is_playing: bool,
    pub from_smtc: bool,
    pub can_seek: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricWord {
    pub text: String,
    pub start_ms: i64,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub start_ms: i64,
    pub duration_ms: i64,
    pub text: String,
    pub translation: Option<String>,
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
