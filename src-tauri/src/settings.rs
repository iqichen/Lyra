use std::fs;
use std::path::PathBuf;
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use crate::models::AppSettings;

pub fn data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lyra")
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn load_settings() -> AppSettings {
    read_settings(&settings_path())
}

fn read_settings(path: &std::path::Path) -> AppSettings {
    if let Ok(content) = fs::read_to_string(path) {
        if let Ok(mut parsed) = serde_json::from_str::<AppSettings>(&content) {
            // Safety: never auto-enable live headphone monitoring on cold start.
            parsed.vocal.monitor_enabled = false;
            // Overlay visibility is session-only, including for legacy settings.
            parsed.overlay_hidden = true;
            parsed.exclusive_mode = true;
            parsed.bilingual = true;
            // Retire legacy names without rewriting anyone's saved sound.
            match parsed.vocal_preset.as_str() {
                "warm" => parsed.vocal_preset = crate::models::DEFAULT_PRESET.into(),
                "dry" => {
                    parsed.vocal.bypass = true;
                    parsed.vocal_preset = "custom".into();
                }
                "studio" | "hall" | "ktv" => parsed.vocal_preset = "custom".into(),
                _ => {}
            }
            parsed.master_volume = parsed.master_volume.min(100);
            parsed.speaker_mix.master = parsed.speaker_mix.master.min(100);
            parsed.font_size = parsed.font_size.clamp(22, 44);
            parsed.lyric_color = crate::models::normalize_lyric_color(&parsed.lyric_color);
            // Zero is an intentional mute. Preserve it across restarts.
            let default_speaker = crate::models::default_speaker_mix();
            for (value, maximum, fallback) in [
                (&mut parsed.vocal.monitor_volume, 1.0, crate::models::default_monitor_volume()),
                (&mut parsed.vocal.bgm_volume, 1.2, crate::models::default_bgm_volume()),
                (&mut parsed.speaker_mix.monitor, 1.0, default_speaker.monitor),
                (&mut parsed.speaker_mix.bgm, 1.2, default_speaker.bgm),
            ] {
                *value = if value.is_finite() && *value >= 0.0 {
                    value.min(maximum)
                } else {
                    fallback
                };
            }
            return parsed;
        }
    }
    AppSettings::default()
}

fn write_atomic(settings: &AppSettings) {
    write_to(&data_dir(), settings)
}

fn write_to(dir: &std::path::Path, settings: &AppSettings) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut clone = settings.clone();
    clone.vocal.monitor_enabled = false;
    let Ok(json) = serde_json::to_string_pretty(&clone) else {
        return;
    };
    let tmp = dir.join("settings.json.tmp");
    let dst = dir.join("settings.json");
    if fs::write(&tmp, &json).is_ok() && fs::rename(&tmp, &dst).is_err() {
        let _ = fs::write(&dst, &json);
        let _ = fs::remove_file(&tmp);
    }
}

enum SaveCmd {
    Schedule(Box<AppSettings>),
    Flush(mpsc::Sender<()>),
}

static SAVE_TX: OnceLock<mpsc::Sender<SaveCmd>> = OnceLock::new();

fn save_tx() -> &'static mpsc::Sender<SaveCmd> {
    SAVE_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SaveCmd>();
        std::thread::Builder::new()
            .name("lyra-settings-writer".into())
            .spawn(move || {
                let mut pending: Option<AppSettings> = None;
                loop {
                    let cmd = if pending.is_some() {
                        match rx.recv_timeout(Duration::from_millis(350)) {
                            Ok(c) => Some(c),
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                if let Some(s) = pending.take() {
                                    write_atomic(&s);
                                }
                                None
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => {
                                if let Some(s) = pending.take() {
                                    write_atomic(&s);
                                }
                                break;
                            }
                        }
                    } else {
                        match rx.recv() {
                            Ok(c) => Some(c),
                            Err(_) => break,
                        }
                    };

                    if let Some(c) = cmd {
                        match c {
                            SaveCmd::Schedule(s) => pending = Some(*s),
                            SaveCmd::Flush(reply) => {
                                if let Some(s) = pending.take() {
                                    write_atomic(&s);
                                }
                                let _ = reply.send(());
                            }
                        }
                    }
                }
            })
            .expect("failed to spawn settings writer thread");
        tx
    })
}

/// Non-blocking 350ms debounced atomic save (dragging sliders/windows never stalls on disk I/O).
pub fn save_settings(settings: &AppSettings) {
    let _ = save_tx().send(SaveCmd::Schedule(Box::new(settings.clone())));
}

/// Flushes any pending debounced settings to disk before exiting.
pub fn flush_settings() {
    let (tx, rx) = mpsc::channel();
    if save_tx().send(SaveCmd::Flush(tx)).is_ok() {
        let _ = rx.recv_timeout(Duration::from_millis(800));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volumes_default_to_half_and_restore_the_last_mix_without_opening_the_mic() {
        let dir = std::env::temp_dir().join(format!("lyra-volume-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut s = read_settings(&path);
        assert!(s.exclusive_mode && s.bilingual);
        assert_eq!((s.vocal.monitor_volume, s.vocal.bgm_volume), (0.45, 0.5));
        assert_eq!(s.master_volume, 40);
        assert_eq!(s.speaker_mix, crate::models::default_speaker_mix());
        let mut legacy = serde_json::to_value(&s).unwrap();
        legacy.as_object_mut().unwrap().remove("masterVolume");
        legacy.as_object_mut().unwrap().remove("speakerMix");
        legacy["overlayHidden"] = false.into();
        legacy["exclusiveMode"] = false.into();
        legacy["bilingual"] = false.into();
        let v = legacy["vocal"].as_object_mut().unwrap();
        v.remove("monitorVolume");
        v.remove("bgmVolume");
        v.insert("gainDb".into(), 11.into());
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        s = read_settings(&path);
        assert!(s.overlay_hidden);
        assert!(s.exclusive_mode && s.bilingual);
        assert_eq!(s.lyric_color, "amber");
        assert_eq!((s.vocal.monitor_volume, s.vocal.bgm_volume, s.vocal.gain_db), (0.45, 0.5, 11.));
        assert_eq!(s.master_volume, 40);
        assert_eq!(s.speaker_mix, crate::models::default_speaker_mix());
        s.lyric_color = "sky".into();
        write_to(&dir, &s);
        assert_eq!(read_settings(&path).lyric_color, "sky");
        s.lyric_color = "invalid".into();
        write_to(&dir, &s);
        assert_eq!(read_settings(&path).lyric_color, "amber");
        for (master, voice, bgm) in [(76, 0.63, 0.37), (0, 0., 1.2), (100, 1., 0.), (120, 0., 0.)] {
            s.master_volume = master;
            s.vocal.monitor_volume = voice;
            s.vocal.bgm_volume = bgm;
            s.vocal.monitor_enabled = true;
            write_to(&dir, &s);
            s = read_settings(&path);
            assert_eq!((s.vocal.monitor_volume, s.vocal.bgm_volume), (voice, bgm));
            assert_eq!(s.master_volume, master.min(100));
            assert!(!s.vocal.monitor_enabled);
        }
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
