mod adaptive;
mod audio;
mod backing;
mod calibration;
mod catalog;
mod dsp;
mod fonts;
mod lyrics;
mod models;
mod recording;
mod qrc_crypto;
mod settings;
mod smtc;

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::http::Response;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, State, WindowEvent};

use crate::audio::VocalAudioEngine;
use crate::fonts::FontRegistry;
use crate::lyrics::{load_lyrics_for_track_cancelable, spawn_lyrics_dir_watcher};
use crate::models::{
    AppSettings, AudioDeviceInfo, AudioTelemetry, FontOption, LyricsPayload, MediaSnapshot,
    PlaybackState, VocalParams,
};
use crate::settings::{flush_settings, load_settings, save_settings};
use crate::smtc::{CoverReady, CoverStore, SmtcTracker};

// Lock-free statics for ultra-fast WH_MOUSE_LL middle-click hit testing (zero mutexes in hook!)
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_VISIBLE: AtomicBool = AtomicBool::new(false);
static SWALLOW_MBUTTON_UP: AtomicBool = AtomicBool::new(false);
static MIDDLE_CLICK_TX: OnceLock<mpsc::SyncSender<()>> = OnceLock::new();

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapPayload {
    presets: &'static [models::VocalPreset],
    settings: AppSettings,
    playback: PlaybackState,
    lyrics: Option<LyricsPayload>,
    fonts: Vec<FontOption>,
    devices: Vec<AudioDeviceInfo>,
    telemetry: AudioTelemetry,
    ktv_active: bool,
}

enum MediaCommand {
    Wake,
    Control(String, mpsc::SyncSender<bool>),
    Seek {
        position_ms: i64,
        track_generation: Option<u64>,
        deadline: Instant,
        reply: mpsc::SyncSender<bool>,
    },
    CoverReady(CoverReady),
}

struct LyricJob {
    gen: u64,
    track_key: String,
    title: String,
    artist: String,
    album: String,
    duration_ms: i64,
    max_attempts: usize,
}

/// Single atomic source of truth for playback state + matched lyrics under one lock & revision.
#[derive(Default)]
struct MediaState {
    revision: u64,
    track_generation: u64,
    playback: PlaybackState,
    lyrics: Option<LyricsPayload>,
}

impl MediaState {
    fn commit_lyrics(&mut self, payload: LyricsPayload) -> Option<MediaSnapshot> {
        // Album metadata can change the key without changing the generation.
        if payload.track_generation != self.track_generation
            || payload.track_key != self.playback.track_key
            || self.lyrics.as_ref() == Some(&payload)
        {
            return None;
        }
        self.revision = self.revision.wrapping_add(1);
        self.playback.revision = self.revision;
        self.lyrics = Some(payload);
        Some(self.snapshot())
    }

    fn snapshot(&self) -> MediaSnapshot {
        MediaSnapshot {
            playback: self.playback.clone(),
            lyrics: self.lyrics.clone(),
        }
    }
}

struct AppState {
    settings: Mutex<AppSettings>,
    media: Mutex<MediaState>,
    active_track_gen: AtomicU64,
    fonts: FontRegistry,
    cover: CoverStore,
    audio: VocalAudioEngine,
    ktv_active: AtomicBool,
    media_tx: mpsc::Sender<MediaCommand>,
}

fn emit_settings(app: &AppHandle, s: &AppSettings) {
    let _ = app.emit("lyra://settings", s);
}

fn build_tray_menu(app: &AppHandle, state: &AppState) -> tauri::Result<Menu<tauri::Wry>> {
    let s = state.settings.lock().unwrap().clone();
    let font_list = state.fonts.list();

    let ktv_item = MenuItem::with_id(app, "ktv", "打开 Lyra 主舞台", true, None::<&str>)?;
    let toggle_item = CheckMenuItem::with_id(
        app, "toggle", "显示/隐藏悬浮歌词", true, !s.overlay_hidden, None::<&str>,
    )?;
    let lock_item = CheckMenuItem::with_id(
        app,
        "lock",
        "锁定/解锁歌词穿透",
        true,
        s.click_through,
        None::<&str>,
    )?;
    let bi_item = CheckMenuItem::with_id(app, "bilingual", "双语翻译", true, s.bilingual, None::<&str>)?;
    let surface_item = CheckMenuItem::with_id(
        app,
        "surface-dark",
        "桌面背景适配",
        true,
        s.overlay_surface == "dark",
        None::<&str>,
    )?;

    let mut font_check_items: Vec<CheckMenuItem<tauri::Wry>> = Vec::new();
    for f in &font_list {
        let item = CheckMenuItem::with_id(
            app,
            format!("font:{}", f.id),
            &f.label,
            true,
            s.lyric_font == f.id,
            None::<&str>,
        )?;
        font_check_items.push(item);
    }
    let open_fonts_item = MenuItem::with_id(app, "fonts:open", "打开 fonts 文件夹…", true, None::<&str>)?;
    let refresh_fonts_item = MenuItem::with_id(app, "fonts:refresh", "刷新字体列表", true, None::<&str>)?;
    let font_sep = PredefinedMenuItem::separator(app)?;

    let mut font_refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = font_check_items
        .iter()
        .map(|i| i as &dyn tauri::menu::IsMenuItem<tauri::Wry>)
        .collect();
    if !font_refs.is_empty() {
        font_refs.push(&font_sep);
    }
    font_refs.push(&open_fonts_item);
    font_refs.push(&refresh_fonts_item);
    let font_submenu = Submenu::with_items(app, "歌词字体", true, &font_refs)?;

    let size_options: &[u32] = &[32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52];
    let mut size_items: Vec<CheckMenuItem<tauri::Wry>> = Vec::new();
    for sz in size_options {
        let item = CheckMenuItem::with_id(
            app,
            format!("size:{sz}"),
            format!("{sz} px"),
            true,
            s.font_size == *sz,
            None::<&str>,
        )?;
        size_items.push(item);
    }
    let size_refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = size_items
        .iter()
        .map(|i| i as &dyn tauri::menu::IsMenuItem<tauri::Wry>)
        .collect();
    let size_submenu = Submenu::with_items(app, "歌词字号", true, &size_refs)?;

    let sep = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 Lyra", true, None::<&str>)?;

    Menu::with_items(
        app,
        &[
            &ktv_item,
            &toggle_item,
            &lock_item,
            &bi_item,
            &surface_item,
            &font_submenu,
            &size_submenu,
            &sep,
            &quit_item,
        ],
    )
}

fn sync_tray_menu(app: &AppHandle, state: &AppState) {
    if let Some(tray) = app.tray_by_id("lyra-tray") {
        if let Ok(menu) = build_tray_menu(app, state) {
            let _ = tray.set_menu(Some(menu));
        }
    }
}

fn open_fonts_folder_impl(state: &AppState) {
    let dir = state.fonts.dir().to_path_buf();
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
    }
}

fn refresh_fonts_impl(app: &AppHandle, state: &AppState) -> Vec<FontOption> {
    let _ = state.fonts.refresh();
    let list = state.fonts.list();

    // Ensure selected font still exists; if deleted, gracefully fall back to first available font
    let settings_changed = {
        let mut s = state.settings.lock().unwrap();
        let next = state
            .fonts
            .resolve_valid_id(&s.lyric_font)
            .unwrap_or_default();
        if next != s.lyric_font {
            s.lyric_font = next;
            save_settings(&s);
            Some(s.clone())
        } else {
            None
        }
    };

    let _ = app.emit("lyra://fonts", &list);
    if let Some(updated) = settings_changed {
        emit_settings(app, &updated);
    }
    sync_tray_menu(app, state);
    list
}

fn toggle_click_through_impl(app: &AppHandle, state: &AppState, locked: bool) {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.click_through = locked;
        save_settings(&s);
        s.clone()
    };
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.set_ignore_cursor_events(locked);
    }
    emit_settings(app, &updated);
    sync_tray_menu(app, state);
}

fn set_overlay_hidden_impl(app: &AppHandle, state: &AppState, hidden: bool) {
    if !hidden {
        if let Some(stage) = app.get_webview_window("stage") {
            if stage.is_visible().unwrap_or(false) && !stage.is_minimized().unwrap_or(false)
                && stage.minimize().is_err()
            {
                return;
            }
        }
    }
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.overlay_hidden = hidden;
        save_settings(&s);
        s.clone()
    };
    if let Some(overlay) = app.get_webview_window("overlay") {
        if hidden {
            let _ = overlay.hide();
        } else {
            let _ = overlay.show();
            let _ = overlay.set_ignore_cursor_events(updated.click_through);
        }
    }
    OVERLAY_VISIBLE.store(!hidden, Ordering::Relaxed);
    sync_tray_menu(app, state);
    emit_settings(app, &updated);
}

fn set_lyric_font_impl(app: &AppHandle, state: &AppState, font: String) -> AppSettings {
    let resolved = state.fonts.resolve_valid_id(&font).unwrap_or(font);
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.lyric_font = resolved;
        save_settings(&s);
        s.clone()
    };
    emit_settings(app, &updated);
    sync_tray_menu(app, state);
    updated
}

fn set_overlay_surface_impl(app: &AppHandle, state: &AppState, surface: String) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.overlay_surface = if surface == "dark" {
            "dark".to_string()
        } else {
            "light".to_string()
        };
        save_settings(&s);
        s.clone()
    };
    emit_settings(app, &updated);
    sync_tray_menu(app, state);
    updated
}

fn hide_overlay_for_stage(app: &AppHandle, state: &AppState) {
    let hidden = state.settings.lock().unwrap().overlay_hidden;
    if !hidden || app.get_webview_window("overlay").is_some_and(|w| w.is_visible().unwrap_or(false)) {
        set_overlay_hidden_impl(app, state, true);
    }
}

fn enter_ktv_impl(app: &AppHandle, state: &AppState) {
    hide_overlay_for_stage(app, state);
    let was_active = state.ktv_active.swap(true, Ordering::AcqRel);
    if let Some(stage) = app.get_webview_window("stage") {
        let _ = stage.show();
        let _ = stage.unminimize();
        let _ = stage.set_focus();
    }
    // A pending async stop can still report online when the stage reopens.
    if !was_active || !state.audio.telemetry().online {
        let mut s = state.settings.lock().unwrap();
        s.vocal.monitor_enabled = false;
        state.audio.update_params(&s.vocal);
        state.audio.start_fire_and_forget(
            s.input_device.as_deref(),
            s.output_device.as_deref(),
            s.bgm_device.as_deref(),
            s.exclusive_mode,
        );
    }
    let _ = app.emit("lyra://mode", true);
}

fn quit_app(app: &AppHandle, state: &AppState) {
    save_settings(&state.settings.lock().unwrap());
    state.audio.stop_sync();
    flush_settings();
    app.exit(0);
}
fn exit_ktv_impl(app: &AppHandle, state: &AppState) {
    state.ktv_active.store(false, Ordering::Relaxed);

    let updated_settings = {
        let mut s = state.settings.lock().unwrap();
        s.vocal.monitor_enabled = false;
        save_settings(&s);
        s.clone()
    };
    state.audio.update_params(&updated_settings.vocal);
    state.audio.stop_async();

    if let Some(stage) = app.get_webview_window("stage") {
        let _ = stage.hide();
    }
    emit_settings(app, &updated_settings);
    let _ = app.emit("lyra://mode", false);
}

#[tauri::command]
fn is_stage_fullscreen(app: AppHandle) -> Result<bool, String> {
    let stage = app.get_webview_window("stage").ok_or("Stage unavailable")?;
    stage.is_fullscreen().map_err(|e| e.to_string())
}

#[tauri::command]
fn toggle_stage_fullscreen(app: AppHandle) -> Result<bool, String> {
    let stage = app.get_webview_window("stage").ok_or("Stage unavailable")?;
    // tao must know we're fullscreen before WM_NCCALCSIZE computes shadow insets.
    let entering = !stage.is_fullscreen().map_err(|e| e.to_string())?;
    stage.set_fullscreen(entering).map_err(|e| e.to_string())?;
    stage.is_fullscreen().map_err(|e| e.to_string())
}

#[cfg(windows)]
fn stage_restored(pending: &AtomicBool, event: &WindowEvent, minimized: bool) -> bool {
    // WM_SIZE can precede the focus notification on both minimize and restore.
    if minimized {
        pending.store(true, Ordering::Relaxed);
        return false;
    }
    matches!(event, WindowEvent::Focused(true)) && pending.swap(false, Ordering::Relaxed)
}

#[cfg(all(windows, test))]
mod stage_tests {
    use super::*;

    #[test]
    fn popup_focus_and_resize_do_not_refresh_the_taskbar() {
        let pending = AtomicBool::new(false);
        let resized = WindowEvent::Resized(tauri::PhysicalSize::new(3840, 2160));
        for event in [WindowEvent::Focused(false), resized, WindowEvent::Focused(true)] {
            assert!(!stage_restored(&pending, &event, false));
        }
    }

    #[test]
    fn minimize_refreshes_the_taskbar_only_once_after_restore() {
        let pending = AtomicBool::new(false);
        let focus = WindowEvent::Focused(true);
        // Windows also reports non-zero client sizes for minimized windows.
        let small = WindowEvent::Resized(tauri::PhysicalSize::new(314, 50));
        let full = WindowEvent::Resized(tauri::PhysicalSize::new(3840, 2160));
        assert!(!stage_restored(&pending, &small, true));
        assert!(!stage_restored(&pending, &WindowEvent::Focused(false), true));
        assert!(!stage_restored(&pending, &full, false));
        assert!(stage_restored(&pending, &focus, false));
        assert!(!stage_restored(&pending, &WindowEvent::Focused(false), false));
        assert!(!stage_restored(&pending, &focus, false));
    }
}

#[cfg(windows)]
fn refresh_fullscreen_taskbar(stage: &tauri::WebviewWindow) {
    use windows::Win32::{
        Foundation::HWND,
        System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
        UI::Shell::{ITaskbarList2, TaskbarList},
    };

    // After a minimize/restore, Explorer can leave the taskbar above a fullscreen
    // window. It ignores a duplicate "true". Refresh only the Shell's marker.
    let Ok(hwnd) = stage.hwnd() else {
        return;
    };
    let hwnd = HWND(hwnd.0);
    // This runs on the COM-initialized WebView2 UI thread.
    unsafe {
        let Ok(list) = CoCreateInstance::<_, ITaskbarList2>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
        else {
            return;
        };
        if list.HrInit().is_ok() {
            let _ = list.MarkFullscreenWindow(hwnd, false);
            let _ = list.MarkFullscreenWindow(hwnd, true);
        }
    }
}

#[tauri::command]
fn get_bootstrap(window: tauri::WebviewWindow, state: State<'_, Arc<AppState>>) -> BootstrapPayload {
    let settings = state.settings.lock().unwrap().clone();
    let snap = state.media.lock().unwrap().snapshot();
    let fonts = state.fonts.list();
    let telemetry = state.audio.telemetry();
    // Only enumerate WASAPI endpoints for the KTV stage window (skip work on Overlay startup)
    let devices = if window.label() == "stage" {
        VocalAudioEngine::list_devices()
    } else {
        Vec::new()
    };
    BootstrapPayload {
        presets: models::PRESETS,
        settings,
        playback: snap.playback,
        lyrics: snap.lyrics,
        fonts,
        devices,
        telemetry,
        ktv_active: state.ktv_active.load(Ordering::Relaxed),
    }
}

/// Ultra-lightweight atomic media snapshot (no WASAPI enumeration) for window re-show sync.
#[tauri::command]
fn get_media_snapshot(state: State<'_, Arc<AppState>>) -> MediaSnapshot {
    state.media.lock().unwrap().snapshot()
}

#[tauri::command]
fn enter_ktv_mode(app: AppHandle, state: State<'_, Arc<AppState>>) -> AudioTelemetry {
    enter_ktv_impl(&app, &state);
    state.audio.telemetry()
}

#[tauri::command]
fn set_click_through(app: AppHandle, state: State<'_, Arc<AppState>>, locked: bool) {
    toggle_click_through_impl(&app, &state, locked);
}

#[tauri::command]
fn set_overlay_hidden(app: AppHandle, state: State<'_, Arc<AppState>>, hidden: bool) {
    set_overlay_hidden_impl(&app, &state, hidden);
}

#[tauri::command]
fn adjust_offset_ms(app: AppHandle, state: State<'_, Arc<AppState>>, delta: i64) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.offset_ms = (s.offset_ms + delta).clamp(-60_000, 60_000);
        save_settings(&s);
        s.clone()
    };
    emit_settings(&app, &updated);
    updated
}

#[tauri::command]
fn reset_offset_ms(app: AppHandle, state: State<'_, Arc<AppState>>) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.offset_ms = 0;
        save_settings(&s);
        s.clone()
    };
    emit_settings(&app, &updated);
    updated
}

#[tauri::command]
fn set_bilingual(app: AppHandle, state: State<'_, Arc<AppState>>, enabled: bool) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.bilingual = enabled;
        save_settings(&s);
        s.clone()
    };
    emit_settings(&app, &updated);
    sync_tray_menu(&app, &state);
    updated
}

#[tauri::command]
fn adjust_font_size(app: AppHandle, state: State<'_, Arc<AppState>>, delta: i32) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        let next = (s.font_size as i32 + delta).clamp(24, 60) as u32;
        s.font_size = next;
        save_settings(&s);
        s.clone()
    };
    emit_settings(&app, &updated);
    sync_tray_menu(&app, &state);
    updated
}

#[tauri::command]
fn set_lyric_font(app: AppHandle, state: State<'_, Arc<AppState>>, font: String) -> AppSettings {
    set_lyric_font_impl(&app, &state, font)
}

#[tauri::command]
fn refresh_fonts(app: AppHandle, state: State<'_, Arc<AppState>>) -> Vec<FontOption> {
    refresh_fonts_impl(&app, &state)
}

#[tauri::command]
async fn set_recording(state: State<'_, Arc<AppState>>, enabled: bool) -> Result<String, String> {
    if enabled && !state.ktv_active.load(Ordering::Acquire) {
        return Err("请先进入 K 歌台".into());
    }
    let audio = state.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.set_recording(enabled))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_recordings_dir() -> Result<(), String> {
    let dir = recording::folder().map_err(|e| e.to_string())?;
    std::process::Command::new("explorer.exe").arg(dir).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn open_fonts_dir(state: State<'_, Arc<AppState>>) {
    open_fonts_folder_impl(&state);
}

#[tauri::command]
fn set_overlay_surface(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    surface: String,
) -> AppSettings {
    set_overlay_surface_impl(&app, &state, surface)
}

#[tauri::command]
async fn media_control(state: State<'_, Arc<AppState>>, action: String) -> Result<bool, String> {
    let tx = state.media_tx.clone();
    let ok = tauri::async_runtime::spawn_blocking(move || {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if tx.send(MediaCommand::Control(action, reply_tx)).is_err() {
            return false;
        }
        reply_rx
            .recv_timeout(Duration::from_millis(800))
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    Ok(ok)
}

#[tauri::command]
async fn media_seek(
    state: State<'_, Arc<AppState>>,
    position_ms: i64,
    track_generation: Option<u64>,
) -> Result<bool, String> {
    let tx = state.media_tx.clone();
    let ok = tauri::async_runtime::spawn_blocking(move || {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + Duration::from_millis(700);
        if tx
            .send(MediaCommand::Seek {
                position_ms,
                track_generation,
                deadline,
                reply: reply_tx,
            })
            .is_err()
        {
            return false;
        }
        reply_rx
            .recv_timeout(Duration::from_millis(800))
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    Ok(ok)
}

#[tauri::command]
async fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    tauri::async_runtime::spawn_blocking(VocalAudioEngine::list_devices)
        .await
        .unwrap_or_default()
}

#[tauri::command]
async fn set_speaker_route(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    output: Option<String>,
) -> Result<AudioTelemetry, String> {
    let shared = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        if !shared.ktv_active.load(Ordering::Acquire) {
            return Err("请先进入 K 歌台".to_string());
        }
        let mix = {
            let mut s = shared.settings.lock().unwrap();
            s.vocal.monitor_enabled = false;
            s.clone()
        };
        shared.audio.update_params(&mix.vocal);
        emit_settings(&app, &mix);
        let external = output.is_some();
        // A temporary route never replaces the saved headphone or Windows defaults.
        let result = shared.audio.start_route(
            mix.input_device.as_deref(),
            output.as_deref().or(mix.output_device.as_deref()),
            mix.bgm_device.as_deref(),
            external || mix.exclusive_mode,
            external,
            Duration::from_secs(5),
        );
        if !shared.ktv_active.load(Ordering::Acquire) {
            shared.audio.stop_async();
        }
        let telemetry = shared.audio.telemetry();
        let _ = app.emit_to("stage", "lyra://audio-telemetry", &telemetry);
        result.map(|_| telemetry)
    })
    .await
    .map_err(|e| format!("切换输出失败: {e}"))?
}

#[tauri::command]
fn set_speaker_volume(state: State<'_, Arc<AppState>>, percent: u32) {
    let mut s = state.settings.lock().unwrap();
    s.master_volume = percent.min(100);
    state.audio.set_speaker_percent(s.master_volume);
    save_settings(&s);
}

#[tauri::command]
async fn set_audio_devices(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    input_device: Option<String>,
    output_device: Option<String>,
) -> Result<AudioTelemetry, String> {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.vocal.monitor_enabled = false;
        s.input_device = input_device.filter(|v| !v.is_empty());
        s.output_device = output_device.filter(|v| !v.is_empty());
        save_settings(&s);
        s.clone()
    };
    restart_audio_devices(app, state, updated, "切换设备失败").await
}

#[tauri::command]
async fn set_bgm_device(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    bgm_device: Option<String>,
) -> Result<AudioTelemetry, String> {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        s.vocal.monitor_enabled = false;
        s.exclusive_mode = true;
        s.bgm_device = bgm_device.filter(|v| !v.is_empty());
        save_settings(&s);
        s.clone()
    };
    restart_audio_devices(app, state, updated, "切换独占配置失败").await
}

async fn restart_audio_devices(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    updated: AppSettings,
    error_context: &str,
) -> Result<AudioTelemetry, String> {
    emit_settings(&app, &updated);

    let audio = state.audio.clone();
    audio.update_params(&updated.vocal);
    let ktv_on = state.ktv_active.load(Ordering::Relaxed);

    let telemetry = tauri::async_runtime::spawn_blocking(move || {
        if ktv_on {
            let _ = audio.start_with_timeout(
                updated.input_device.as_deref(),
                updated.output_device.as_deref(),
                updated.bgm_device.as_deref(),
                updated.exclusive_mode,
                Duration::from_secs(4),
            );
        }
        audio.telemetry()
    })
    .await
    .map_err(|e| format!("{error_context}: {e}"))?;

    let _ = app.emit_to("stage", "lyra://audio-telemetry", &telemetry);
    Ok(telemetry)
}

#[tauri::command]
fn set_vocal_params(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    params: VocalParams,
    preset: Option<String>,
) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        let keep_monitor = s.vocal.monitor_enabled;
        s.vocal = params;
        s.vocal.monitor_enabled = keep_monitor;
        if let Some(p) = preset {
            s.vocal_preset = p;
        }
        save_settings(&s);
        s.clone()
    };
    state.audio.update_params(&updated.vocal);
    emit_settings(&app, &updated);
    updated
}

#[tauri::command]
async fn play_test_tone(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let (in_dev, out_dev, bgm_dev, excl_mode, vocal) = {
        let s = state.settings.lock().unwrap();
        (
            s.input_device.clone(),
            s.output_device.clone(),
            s.bgm_device.clone(),
            s.exclusive_mode,
            s.vocal.clone(),
        )
    };
    let audio = state.audio.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let route = audio.telemetry();
        if !route.online {
            if route.speaker_mode {
                return Err("外放设备不可用，请先重新切换输出".into());
            }
            audio.update_params(&vocal);
            audio.start_with_timeout(
                in_dev.as_deref(),
                out_dev.as_deref(),
                bgm_dev.as_deref(),
                excl_mode,
                Duration::from_secs(4),
            )?;
        }
        audio.trigger_test_tone();
        Ok(())
    })
    .await
    .map_err(|e| format!("测试音触发失败: {e}"))?
}

#[tauri::command]
fn apply_voice_check(
    app: AppHandle, state: State<'_, Arc<AppState>>, tuning: Option<calibration::VoiceTuning>,
) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        calibration::apply(&mut s, tuning);
        save_settings(&s);
        s.clone()
    };
    state.audio.update_params(&updated.vocal);
    emit_settings(&app, &updated);
    updated
}

#[tauri::command]
fn apply_vocal_preset(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    preset: String,
) -> AppSettings {
    let updated = {
        let mut s = state.settings.lock().unwrap();
        if !models::PRESETS.iter().any(|p| p.id == preset) {
            return s.clone();
        }
        s.vocal = VocalParams::from_preset(&preset, Some(&s.vocal));
        if let Some(profile) = s.profile.clone() {
            profile.adjust(&mut s.vocal);
        }
        s.vocal_preset = preset;
        save_settings(&s);
        s.clone()
    };
    state.audio.update_params(&updated.vocal);
    emit_settings(&app, &updated);
    updated
}

#[tauri::command]
async fn set_monitor_enabled(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<AudioTelemetry, String> {
    let route = state.audio.telemetry();
    if enabled && route.speaker_mode && !route.online {
        return Err("外放设备不可用，请先重新切换输出".into());
    }
    let updated = {
        let mut s = state.settings.lock().unwrap();
        if enabled && !state.ktv_active.load(Ordering::Acquire) {
            return Err("主舞台已关闭".into());
        }
        s.vocal.monitor_enabled = enabled;
        s.clone()
    };
    let audio = state.audio.clone();
    let shared = Arc::clone(&state);
    let start_res = tauri::async_runtime::spawn_blocking(move || -> Result<AudioTelemetry, String> {
        let active = audio.telemetry();
        if enabled && active.speaker_mode != route.speaker_mode {
            return Err("输出已切换，请重新开麦".into());
        }
        if enabled && !active.online {
            if active.speaker_mode {
                return Err("外放设备不可用，请先重新切换输出".into());
            }
            audio.start_with_timeout(
                updated.input_device.as_deref(),
                updated.output_device.as_deref(),
                updated.bgm_device.as_deref(),
                updated.exclusive_mode,
                Duration::from_secs(4),
            )?;
        }
        let current = shared.settings.lock().unwrap();
        if !shared.ktv_active.load(Ordering::Acquire) {
            audio.stop_async();
            return Err("主舞台已关闭".into());
        }
        audio.update_params(&current.vocal);
        Ok(audio.telemetry())
    })
    .await
    .map_err(|e| format!("切换耳返失败: {e}"))?;

    match start_res {
        Ok(telemetry) => {
            emit_settings(&app, &state.settings.lock().unwrap().clone());
            let _ = app.emit_to("stage", "lyra://audio-telemetry", &telemetry);
            Ok(telemetry)
        }
        Err(err) => {
            // Roll back monitor_enabled cleanly if device start failed
            let rolled = {
                let mut s = state.settings.lock().unwrap();
                s.vocal.monitor_enabled = false;
                s.clone()
            };
            state.audio.update_params(&rolled.vocal);
            emit_settings(&app, &rolled);
            Err(err)
        }
    }
}

#[cfg(windows)]
fn spawn_middle_click_lock_hook(app: AppHandle, state: Arc<AppState>) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, GetWindowRect, IsIconic, IsWindowVisible,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL,
        WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP,
    };

    let (tx, rx) = mpsc::sync_channel::<()>(4);
    let _ = MIDDLE_CLICK_TX.set(tx);

    let app_toggle = app.clone();
    let state_toggle = Arc::clone(&state);
    std::thread::Builder::new()
        .name("lyra-middle-click-handler".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                let locked = !state_toggle.settings.lock().unwrap().click_through;
                toggle_click_through_impl(&app_toggle, &state_toggle, locked);
            }
        })
        .ok();

    #[inline]
    unsafe fn cursor_in_overlay(l_param: LPARAM) -> bool {
        if !OVERLAY_VISIBLE.load(Ordering::Relaxed) {
            return false;
        }
        let raw_hwnd = OVERLAY_HWND.load(Ordering::Relaxed);
        if raw_hwnd == 0 {
            return false;
        }
        let hwnd = HWND(raw_hwnd as *mut std::ffi::c_void);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let pt = info.pt;
        pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
    }

    unsafe extern "system" fn mouse_hook_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code >= 0 {
            let msg = w_param.0 as u32;
            if msg == WM_MBUTTONDOWN || msg == WM_MBUTTONDBLCLK {
                if cursor_in_overlay(l_param) {
                    SWALLOW_MBUTTON_UP.store(true, Ordering::SeqCst);
                    if let Some(tx) = MIDDLE_CLICK_TX.get() {
                        let _ = tx.try_send(());
                    }
                    return LRESULT(1);
                }
            } else if msg == WM_MBUTTONUP {
                // Only swallow UP paired with our own swallowed DOWN (never break drags from other apps!)
                if SWALLOW_MBUTTON_UP.swap(false, Ordering::SeqCst) {
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, n_code, w_param, l_param)
    }

    std::thread::Builder::new()
        .name("lyra-mouse-hook".into())
        .spawn(move || unsafe {
            let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) else {
                return;
            };
            let mut msg = MSG::default();
            loop {
                let res = GetMessageW(&mut msg, None, 0, 0).0;
                if res <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
        })
        .ok();
}

fn spawn_background_loops(
    app: AppHandle,
    state: Arc<AppState>,
    media_rx: mpsc::Receiver<MediaCommand>,
) {
    // Dedicated single lyrics worker thread with atomic MediaState generation-checked commits!
    let (lyric_tx, lyric_rx) = mpsc::channel::<LyricJob>();
    {
        let app_l = app.clone();
        let state_l = Arc::clone(&state);
        std::thread::Builder::new()
            .name("lyra-lyrics-worker".into())
            .spawn(move || {
                while let Ok(mut job) = lyric_rx.recv() {
                    // Coalesce rapid track skips: always jump straight to the latest job
                    while let Ok(newer) = lyric_rx.try_recv() {
                        job = newer;
                    }
                    let target_gen = job.gen;
                    let loaded = load_lyrics_for_track_cancelable(
                        &job.track_key,
                        target_gen,
                        &job.title,
                        &job.artist,
                        &job.album,
                        job.duration_ms,
                        job.max_attempts,
                        || state_l.active_track_gen.load(Ordering::Acquire) != target_gen,
                    );

                    let update = loaded.and_then(|payload| {
                        state_l.media.lock().unwrap().commit_lyrics(payload)
                    });
                    if let Some(snap) = update {
                        let _ = app_l.emit("lyra://lyrics", &snap);
                    }
                }
            })
            .ok();
    }

    // Zero-CPU Win32 watcher on QQMusicLyricNew: immediately loads newly cached QRC or late _qmts.qrc!
    #[cfg(windows)]
    {
        let state_w = Arc::clone(&state);
        let ltx_w = lyric_tx.clone();
        spawn_lyrics_dir_watcher(move || {
            let job = {
                let media = state_w.media.lock().unwrap();
                let pb = &media.playback;
                let need_refresh = pb.connected
                    && !pb.track_key.is_empty()
                    && media
                        .lyrics
                        .as_ref()
                        .map(|l| !l.has_translation)
                        .unwrap_or(true);
                if need_refresh {
                    Some(LyricJob {
                        gen: media.track_generation,
                        track_key: pb.track_key.clone(),
                        title: pb.title.clone(),
                        artist: pb.artist.clone(),
                        album: pb.album.clone(),
                        duration_ms: pb.duration_ms,
                        max_attempts: 1,
                    })
                } else {
                    None
                }
            };
            if let Some(j) = job {
                let _ = ltx_w.send(j);
            }
        });
    }

    // Event-driven SMTC loop + coalesced media control/seek + smart change-based broadcasting
    let app_smtc = app.clone();
    let state_smtc = Arc::clone(&state);
    let media_tx_wake = state.media_tx.clone();
    let media_tx_cover = state.media_tx.clone();
    std::thread::Builder::new()
        .name("lyra-smtc-tracker".into())
        .spawn(move || {
            let wake_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let _ = media_tx_wake.send(MediaCommand::Wake);
            });
            let cover_cb: Arc<dyn Fn(CoverReady) + Send + Sync> = Arc::new(move |ready| {
                let _ = media_tx_cover.send(MediaCommand::CoverReady(ready));
            });

            let mut tracker = SmtcTracker::new(wake_cb, cover_cb);
            let mut poll_interval = Duration::from_millis(250);
            let mut last_session_check = Instant::now() - Duration::from_secs(10);
            let mut last_emit_instant = Instant::now() - Duration::from_secs(10);
            let mut last_emitted: Option<PlaybackState> = None;

            loop {
                let mut had_command = false;
                let mut pending_seek: Option<(i64, Option<u64>, Instant, mpsc::SyncSender<bool>)> =
                    None;

                let handle_cmd = |cmd: MediaCommand,
                                  tracker: &mut SmtcTracker,
                                  pending_seek: &mut Option<(
                    i64,
                    Option<u64>,
                    Instant,
                    mpsc::SyncSender<bool>,
                )>,
                                  had_command: &mut bool| {
                    match cmd {
                        MediaCommand::Wake => {}
                        MediaCommand::Control(action, reply) => {
                            let ok = tracker.media_control(&action);
                            let _ = reply.send(ok);
                            *had_command = true;
                        }
                        MediaCommand::Seek {
                            position_ms,
                            track_generation,
                            deadline,
                            reply,
                        } => {
                            // Coalesce burst seeks: cancel superseded earlier seek cleanly
                            if let Some((_, _, _, old_reply)) =
                                pending_seek.replace((position_ms, track_generation, deadline, reply))
                            {
                                let _ = old_reply.send(false);
                            }
                            *had_command = true;
                        }
                        MediaCommand::CoverReady(ready) => {
                            // Publish via the normal poll only. Timestamp and position
                            // must always be sampled together, even for artwork-only updates.
                            if tracker.note_cover_committed(
                                ready.track_generation, &ready.track_key, ready.asset.id.clone(), ready.hash,
                            ) {
                                state_smtc.cover.insert(ready.asset);
                            }
                        }
                    }
                };

                match media_rx.recv_timeout(poll_interval) {
                    Ok(cmd) => {
                        handle_cmd(cmd, &mut tracker, &mut pending_seek, &mut had_command);
                        // Brief 15ms coalescing window for WinRT event bursts (Media + Playback + Timeline)
                        let until = Instant::now() + Duration::from_millis(15);
                        while let Some(wait) = until.checked_duration_since(Instant::now()) {
                            let Ok(more) = media_rx.recv_timeout(wait) else { break };
                            handle_cmd(more, &mut tracker, &mut pending_seek, &mut had_command);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }

                if let Some((pos_ms, exp_gen, deadline, reply)) = pending_seek.take() {
                    let ok = if Instant::now() <= deadline {
                        tracker.seek_ms(pos_ms, exp_gen)
                    } else {
                        false
                    };
                    let _ = reply.send(ok);
                }

                let force_sessions = last_session_check.elapsed() >= Duration::from_secs(4);
                if force_sessions {
                    last_session_check = Instant::now();
                }

                let step = tracker.poll(force_sessions);
                let mut pb = step.playback;
                let mut relabeled = None;
                let mut enqueue_lyrics: Option<LyricJob> = None;

                // Determine whether playback state materially changed or needs 1Hz drift calibration
                let should_emit_playback = match &last_emitted {
                    None => true,
                    Some(prev) => {
                        step.connected_changed
                            || step.track_changed
                            || step.album_updated
                            || step.duration_confirmed
                            || step.seek_or_loop_jump
                            || had_command
                            || prev.connected != pb.connected
                            || prev.is_playing != pb.is_playing
                            || prev.can_seek != pb.can_seek
                            || prev.track_generation != pb.track_generation
                            || prev.cover_id != pb.cover_id
                            || prev.duration_ms != pb.duration_ms
                            || prev.title != pb.title
                            || prev.artist != pb.artist
                            || prev.album != pb.album
                            || prev.details != pb.details
                            || prev.playback_rate != pb.playback_rate
                            || (pb.is_playing && {
                                let elapsed = last_emit_instant.elapsed().as_millis() as i64;
                                let predicted = prev.position_ms + (elapsed as f64 * prev.playback_rate).round() as i64;
                                elapsed >= 1_000 || (pb.position_ms - predicted).abs() > 350
                            })
                    }
                };

                // Atomic MediaState update under a single lock!
                {
                    let mut media = state_smtc.media.lock().unwrap();
                    if step.track_changed {
                        state_smtc
                            .active_track_gen
                            .store(pb.track_generation, Ordering::Release);
                        media.track_generation = pb.track_generation;
                        media.lyrics = None;
                        if pb.connected && !pb.track_key.is_empty() {
                            enqueue_lyrics = Some(LyricJob {
                                gen: pb.track_generation,
                                track_key: pb.track_key.clone(),
                                title: pb.title.clone(),
                                artist: pb.artist.clone(),
                                album: pb.album.clone(),
                                duration_ms: pb.duration_ms,
                                max_attempts: 8,
                            });
                        }
                    } else if (step.album_updated || step.duration_confirmed)
                        && pb.connected
                        && !pb.track_key.is_empty()
                    {
                        // Keep already displayed lyrics while the refined search runs.
                        // Republish even if all line counts are identical.
                        if step.album_updated {
                            if let Some(current) = media.lyrics.as_mut() {
                                current.track_key.clone_from(&pb.track_key);
                                current.album.clone_from(&pb.album);
                            }
                        }
                        enqueue_lyrics = Some(LyricJob {
                            gen: pb.track_generation,
                            track_key: pb.track_key.clone(),
                            title: pb.title.clone(),
                            artist: pb.artist.clone(),
                            album: pb.album.clone(),
                            duration_ms: pb.duration_ms,
                            max_attempts: 2,
                        });
                    }

                    if should_emit_playback || step.track_changed {
                        media.revision = media.revision.wrapping_add(1);
                    }
                    pb.revision = media.revision;
                    media.playback = pb.clone();
                    if step.album_updated && media.lyrics.is_some() {
                        relabeled = Some(media.snapshot());
                    }
                }

                if should_emit_playback {
                    last_emitted = Some(pb.clone());
                    last_emit_instant = Instant::now();
                    let _ = app_smtc.emit("lyra://playback", &pb);
                }
                if let Some(snap) = relabeled {
                    let _ = app_smtc.emit("lyra://lyrics", &snap);
                }
                if let Some(job) = enqueue_lyrics {
                    let _ = lyric_tx.send(job);
                }

                // Event-driven low-power fallback cadence (WinRT events wake immediately in ~15ms!)
                poll_interval = if !pb.connected {
                    Duration::from_millis(4_000)
                } else if step.has_pending_cover_check || had_command {
                    Duration::from_millis(350)
                } else if pb.is_playing {
                    Duration::from_millis(1_000)
                } else {
                    Duration::from_millis(3_000)
                };
            }
        })
        .ok();

    // Audio telemetry loop: targeted ONLY to KTV stage window (zero wasted traffic to Overlay)
    std::thread::Builder::new()
        .name("lyra-telemetry-loop".into())
        .spawn(move || loop {
            if state.ktv_active.load(Ordering::Relaxed) {
                let t = state.audio.telemetry();
                let _ = app.emit_to("stage", "lyra://audio-telemetry", &t);
                std::thread::sleep(Duration::from_millis(45));
            } else {
                std::thread::sleep(Duration::from_millis(250));
            }
        })
        .ok();
}

fn setup_tray(app: &AppHandle, state: Arc<AppState>) -> tauri::Result<()> {
    let menu = build_tray_menu(app, &state)?;
    let state_menu = Arc::clone(&state);
    let state_click = Arc::clone(&state);

    let mut builder = TrayIconBuilder::with_id("lyra-tray")
        .tooltip("Lyra")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| {
            let id = event.id().as_ref();
            if id == "fonts:open" {
                open_fonts_folder_impl(&state_menu);
                return;
            }
            if id == "fonts:refresh" {
                refresh_fonts_impl(app, &state_menu);
                return;
            }
            if let Some(font_id) = id.strip_prefix("font:") {
                set_lyric_font_impl(app, &state_menu, font_id.to_string());
                return;
            }
            if let Some(size_str) = id.strip_prefix("size:") {
                if let Ok(sz) = size_str.parse::<u32>() {
                    let updated = {
                        let mut cfg = state_menu.settings.lock().unwrap();
                        cfg.font_size = sz.clamp(24, 60);
                        save_settings(&cfg);
                        cfg.clone()
                    };
                    emit_settings(app, &updated);
                    sync_tray_menu(app, &state_menu);
                }
                return;
            }
            match id {
                "ktv" => enter_ktv_impl(app, &state_menu),
                "toggle" => {
                    let hidden = state_menu.settings.lock().unwrap().overlay_hidden;
                    set_overlay_hidden_impl(app, &state_menu, !hidden);
                }
                "lock" => {
                    let locked = !state_menu.settings.lock().unwrap().click_through;
                    toggle_click_through_impl(app, &state_menu, locked);
                }
                "bilingual" => {
                    let updated = {
                        let mut cfg = state_menu.settings.lock().unwrap();
                        cfg.bilingual = !cfg.bilingual;
                        save_settings(&cfg);
                        cfg.clone()
                    };
                    emit_settings(app, &updated);
                    sync_tray_menu(app, &state_menu);
                }
                "surface-dark" => {
                    let is_dark = state_menu.settings.lock().unwrap().overlay_surface == "dark";
                    let next = if is_dark { "light" } else { "dark" };
                    set_overlay_surface_impl(app, &state_menu, next.to_string());
                }
                "quit" => quit_app(app, &state_menu),
                _ => {}
            }
        })
        .on_tray_icon_event(move |tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                enter_ktv_impl(tray.app_handle(), &state_click);
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Checks if a saved overlay top-left point intersects any currently connected monitor.
fn position_visible_on_any_monitor(overlay: &tauri::WebviewWindow, x: i32, y: i32) -> bool {
    let Ok(monitors) = overlay.available_monitors() else {
        return true;
    };
    if monitors.is_empty() {
        return true;
    }
    // Require at least an 80x40 region inside some active monitor
    let probe_w = 240;
    let probe_h = 80;
    for mon in monitors {
        let p = mon.position();
        let s = mon.size();
        let right = p.x + s.width as i32;
        let bottom = p.y + s.height as i32;
        if x + probe_w > p.x + 40 && x < right - 40 && y + probe_h > p.y + 20 && y < bottom - 20 {
            return true;
        }
    }
    false
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let fonts = FontRegistry::new();
    let cover = CoverStore::default();
    let mut initial_settings = load_settings();

    // Resolve saved font against actual files in `fonts/` (migrates legacy IDs automatically)
    if let Some(valid_id) = fonts.resolve_valid_id(&initial_settings.lyric_font) {
        if valid_id != initial_settings.lyric_font {
            initial_settings.lyric_font = valid_id;
            save_settings(&initial_settings);
        }
    }

    let audio_engine = VocalAudioEngine::new(&initial_settings.vocal);
    audio_engine.set_speaker_percent(initial_settings.master_volume);
    let (media_tx, media_rx) = mpsc::channel::<MediaCommand>();

    let state = Arc::new(AppState {
        settings: Mutex::new(initial_settings.clone()),
        media: Mutex::new(MediaState::default()),
        active_track_gen: AtomicU64::new(0),
        fonts: fonts.clone(),
        cover: cover.clone(),
        audio: audio_engine,
        ktv_active: AtomicBool::new(false),
        media_tx,
    });

    let state_for_setup = Arc::clone(&state);
    let fonts_for_proto = fonts.clone();
    let cover_for_proto = cover.clone();

    tauri::Builder::default()
        .manage(state)
        .register_asynchronous_uri_scheme_protocol("lyrafont", move |_ctx, req, responder| {
            let reg = fonts_for_proto.clone();
            let path = req.uri().path().to_string();
            std::thread::spawn(move || {
                let resp = match reg.read_font_bytes(&path) {
                    Some((bytes, mime)) => Response::builder()
                        .status(200)
                        .header("Content-Type", mime)
                        .header("Access-Control-Allow-Origin", "*")
                        .header("Cache-Control", "public, max-age=31536000, immutable")
                        .body(bytes)
                        .unwrap_or_else(|_| Response::builder().status(500).body(Vec::new()).unwrap()),
                    None => Response::builder()
                        .status(404)
                        .header("Access-Control-Allow-Origin", "*")
                        .header("Cache-Control", "no-store")
                        .body(Vec::new())
                        .unwrap(),
                };
                responder.respond(resp);
            });
        })
        .register_asynchronous_uri_scheme_protocol("lyracover", move |_ctx, req, responder| {
            let store = cover_for_proto.clone();
            let id = req.uri().path().trim_matches('/').to_string();
            let resp = match store.get(&id) {
                Some((bytes, mime)) => Response::builder()
                    .status(200)
                    .header("Content-Type", mime)
                    .header("Access-Control-Allow-Origin", "*")
                    .header("Cache-Control", "public, max-age=3600, immutable")
                    .body(bytes.to_vec())
                    .unwrap_or_else(|_| Response::builder().status(500).body(Vec::new()).unwrap()),
                None => Response::builder()
                    .status(404)
                    .header("Access-Control-Allow-Origin", "*")
                    .header("Cache-Control", "no-store")
                    .body(Vec::new())
                    .unwrap(),
            };
            responder.respond(resp);
        })
        .invoke_handler(tauri::generate_handler![
            toggle_stage_fullscreen,
            is_stage_fullscreen,
            get_bootstrap,
            get_media_snapshot,
            enter_ktv_mode,
            set_click_through,
            set_overlay_hidden,
            adjust_offset_ms,
            reset_offset_ms,
            set_bilingual,
            adjust_font_size,
            set_lyric_font,
            refresh_fonts,
            open_fonts_dir,
            open_recordings_dir,
            set_recording,
            set_overlay_surface,
            media_control,
            media_seek,
            catalog::search_songs,
            catalog::request_song,
            list_audio_devices,
            set_speaker_route,
            set_speaker_volume,
            set_audio_devices,
            set_bgm_device,
            set_vocal_params,
            apply_voice_check,
            apply_vocal_preset,
            set_monitor_enabled,
            play_test_tone,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();

            if let Some(overlay) = app.get_webview_window("overlay") {
                #[cfg(windows)]
                if let Ok(hwnd) = overlay.hwnd() {
                    OVERLAY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
                }

                let placed = match (initial_settings.overlay_x, initial_settings.overlay_y) {
                    (Some(x), Some(y)) if position_visible_on_any_monitor(&overlay, x, y) => {
                        let _ = overlay.set_position(PhysicalPosition::new(x, y));
                        true
                    }
                    _ => false,
                };
                if !placed {
                    if let Ok(Some(mon)) = overlay.primary_monitor() {
                        let size = mon.size();
                        let pos = mon.position();
                        let scale = mon.scale_factor();
                        let win_w = (740.0 * scale) as i32;
                        let win_h = (176.0 * scale) as i32;
                        let x = pos.x + (size.width as i32 - win_w) / 2;
                        let y = pos.y + size.height as i32 - win_h - (54.0 * scale) as i32;
                        let _ = overlay.set_position(PhysicalPosition::new(x, y));
                    }
                }

                let st_move = Arc::clone(&state_for_setup);
                overlay.on_window_event(move |event| {
                    if let WindowEvent::Moved(pos) = event {
                        let mut s = st_move.settings.lock().unwrap();
                        s.overlay_x = Some(pos.x);
                        s.overlay_y = Some(pos.y);
                        save_settings(&s);
                    }
                });
            }

            if let Some(stage) = app.get_webview_window("stage") {
                let h_close = handle.clone();
                let st_close = Arc::clone(&state_for_setup);
                let stage_window = stage.clone();
                #[cfg(windows)]
                let restore_pending = AtomicBool::new(false);
                stage.on_window_event(move |event| {
                    if matches!(event, WindowEvent::Resized(_) | WindowEvent::Focused(_)) {
                        let minimized = stage_window.is_minimized().unwrap_or(false);
                        #[cfg(windows)]
                        if stage_restored(&restore_pending, event, minimized)
                            && stage_window.is_fullscreen().unwrap_or(false)
                            && stage_window.is_visible().unwrap_or(false)
                        {
                            refresh_fullscreen_taskbar(&stage_window);
                        }
                        if matches!(event, WindowEvent::Focused(true))
                            && !minimized && stage_window.is_visible().unwrap_or(false)
                        {
                            hide_overlay_for_stage(&h_close, &st_close);
                        }
                    }
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        if h_close.get_webview_window("overlay")
                            .is_some_and(|w| w.is_visible().unwrap_or(false))
                        {
                            exit_ktv_impl(&h_close, &st_close);
                        } else {
                            quit_app(&h_close, &st_close);
                        }
                    }
                });
            }

            enter_ktv_impl(&handle, &state_for_setup);
            setup_tray(&handle, Arc::clone(&state_for_setup))?;

            // Zero-CPU hot watcher on `<Lyra>/fonts/` directory
            {
                let h_watch = handle.clone();
                let st_watch = Arc::clone(&state_for_setup);
                state_for_setup.fonts.spawn_watcher(move || {
                    refresh_fonts_impl(&h_watch, &st_watch);
                });
            }

            #[cfg(windows)]
            spawn_middle_click_lock_hook(handle.clone(), Arc::clone(&state_for_setup));
            spawn_background_loops(handle, state_for_setup, media_rx);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Lyra");
}

#[cfg(test)]
mod media_tests {
    use super::*;

    #[test]
    fn late_album_and_same_length_corrections_keep_the_latest_key() {
        let mut state = MediaState::default();
        let mut payload = LyricsPayload::default();
        payload.track_key = smtc::make_track_key("Title", "Artist", "");
        state.playback.track_key.clone_from(&payload.track_key);
        assert!(state.commit_lyrics(payload.clone()).is_some());
        let old = payload.clone();
        payload.track_key = smtc::make_track_key("Title", "Artist", "Album");
        state.playback.track_key.clone_from(&payload.track_key);
        let snap = state.commit_lyrics(payload.clone()).unwrap();
        assert_eq!(snap.playback.revision, 2);
        assert_eq!(snap.lyrics.unwrap().track_key, snap.playback.track_key);
        assert!(state.commit_lyrics(old).is_none());
        assert!(state.commit_lyrics(payload.clone()).is_none());
        payload.duration_ms = 184000;
        assert!(state.commit_lyrics(payload.clone()).is_some());
        state.track_generation += 1;
        assert!(state.commit_lyrics(payload).is_none());
    }
}
