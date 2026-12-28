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
    let path = settings_path();
    if let Ok(content) = fs::read_to_string(&path) {
        if let Ok(mut parsed) = serde_json::from_str::<AppSettings>(&content) {
            // Safety: never auto-enable live headphone monitoring on cold start.
            parsed.vocal.monitor_enabled = false;
            parsed.font_size = parsed.font_size.clamp(24, 60);
            // Allow legitimate 0.0 (muted BGM); only recover NaN or negative values
            if !parsed.vocal.bgm_volume.is_finite() || parsed.vocal.bgm_volume < 0.0 {
                parsed.vocal.bgm_volume = 0.90;
            }
            parsed.vocal.bgm_volume = parsed.vocal.bgm_volume.clamp(0.0, 1.2);
            return parsed;
        }
    }
    AppSettings::default()
}

fn write_atomic(settings: &AppSettings) {
    let dir = data_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut clone = settings.clone();
    clone.vocal.monitor_enabled = false;
    let Ok(json) = serde_json::to_string_pretty(&clone) else {
        return;
    };
    let tmp = dir.join("settings.json.tmp");
    let dst = settings_path();
    if fs::write(&tmp, &json).is_ok() {
        if fs::rename(&tmp, &dst).is_err() {
            let _ = fs::write(&dst, &json);
            let _ = fs::remove_file(&tmp);
        }
    }
}

enum SaveCmd {
    Schedule(AppSettings),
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
                            SaveCmd::Schedule(s) => pending = Some(s),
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
    let _ = save_tx().send(SaveCmd::Schedule(settings.clone()));
}

/// Flushes any pending debounced settings to disk before exiting.
pub fn flush_settings() {
    let (tx, rx) = mpsc::channel();
    if save_tx().send(SaveCmd::Flush(tx)).is_ok() {
        let _ = rx.recv_timeout(Duration::from_millis(800));
    }
}
