use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::models::PlaybackState;

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Detects a clean single HTTP image MIME strictly from magic bytes first (immune to Windows SMTC
/// returning invalid multi-value strings like `"image/jpeg,image/jpe,image/jpg"`).
/// Returns `None` for non-image/corrupted payloads so garbage never enters `CoverStore`.
pub(crate) fn detect_image_mime(bytes: &[u8], raw_mime: &str) -> Option<String> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg".to_string());
    }
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png".to_string());
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp".to_string());
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif".to_string());
    }
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return Some("image/bmp".to_string());
    }
    if let Some(first) = raw_mime.split([',', ';']).next() {
        let clean = first.trim().to_ascii_lowercase();
        if clean.starts_with("image/")
            && clean.len() <= 32
            && clean
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'+' | b'.'))
        {
            return Some(clean);
        }
    }
    None
}

pub(crate) fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
        let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
        return (w > 0 && h > 0).then_some((w, h));
    }
    let mut data = bytes.strip_prefix(&[0xff, 0xd8])?;
    while data.first() == Some(&0xff) {
        while data.first() == Some(&0xff) {
            data = &data[1..];
        }
        let (&marker, segment) = data.split_first()?;
        match marker {
            0xd9 | 0xda => return None,
            0x01 | 0xd0..=0xd7 => {
                data = segment;
                continue;
            }
            _ => {}
        }
        let len = u16::from_be_bytes(segment.get(..2)?.try_into().ok()?) as usize;
        let payload = segment.get(2..len)?;
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let h = u16::from_be_bytes(payload.get(1..3)?.try_into().ok()?);
            let w = u16::from_be_bytes(payload.get(3..5)?.try_into().ok()?);
            return (w > 0 && h > 0).then_some((w.into(), h.into()));
        }
        data = &segment[len..];
    }
    None
}

/// Builds a stable normalized track identity combining title, artist, and album.
/// Distinguishes same-title/same-artist songs from different albums (e.g. studio vs compilation/live)
/// without embedding volatile duration ticks that would cause false track changes.
pub(crate) fn make_track_key(title: &str, artist: &str, album: &str) -> String {
    let t = title.trim();
    let a = artist.trim();
    let al = album.trim();
    if t.is_empty() && a.is_empty() {
        return String::new();
    }
    format!("{t}\0{a}\0{al}")
}

#[derive(Clone)]
pub struct CoverAsset {
    pub id: String,
    pub bytes: Arc<[u8]>,
    pub mime: String,
}

/// Bounded 4-entry cover ring using `Arc<[u8]>` (zero large buffer cloning under RwLock)
/// and content-hashed IDs safe with `Cache-Control: immutable` across app restarts.
#[derive(Clone, Default)]
pub struct CoverStore {
    entries: Arc<RwLock<VecDeque<CoverAsset>>>,
}

impl CoverStore {
    pub fn insert(&self, asset: CoverAsset) {
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|e| e.id != asset.id);
            guard.push_back(asset);
            while guard.len() > 4 {
                guard.pop_front();
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<(Arc<[u8]>, String)> {
        let guard = self.entries.read().ok()?;
        let found = guard.iter().rev().find(|e| e.id == id)?;
        Some((Arc::clone(&found.bytes), found.mime.clone()))
    }
}

/// Result produced asynchronously by the dedicated cover worker thread.
pub struct CoverReady {
    pub track_generation: u64,
    pub track_key: String,
    pub asset: CoverAsset,
    pub hash: u64,
}

/// Outcome of one SMTC poll/event step.
pub struct SmtcStep {
    pub playback: PlaybackState,
    pub track_changed: bool,
    pub album_updated: bool,
    pub duration_confirmed: bool,
    pub seek_or_loop_jump: bool,
    pub has_pending_cover_check: bool,
    pub connected_changed: bool,
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use windows::core::{AgileReference, HSTRING, Interface};
    use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
    use windows::Media::Control::{
        CurrentSessionChangedEventArgs, GlobalSystemMediaTransportControlsSession,
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus, MediaPropertiesChangedEventArgs,
        PlaybackInfoChangedEventArgs, SessionsChangedEventArgs, TimelinePropertiesChangedEventArgs,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    const FILETIME_UNIX_DIFF_SECS: i64 = 11_644_473_600;

    // Dirty flags set by WinRT event callbacks (zero COM work inside callbacks!)
    const DIRTY_SESSIONS: u8 = 1 << 0;
    const DIRTY_MEDIA: u8 = 1 << 1;
    const DIRTY_PLAYBACK: u8 = 1 << 2;
    const DIRTY_TIMELINE: u8 = 1 << 3;

    fn now_filetime_100ns() -> i64 {
        let dur = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        (dur.as_secs() as i64 + FILETIME_UNIX_DIFF_SECS) * 10_000_000
            + (dur.subsec_nanos() as i64 / 100)
    }

    fn process_nonce() -> u32 {
        let pid = std::process::id();
        let ms = (now_epoch_ms() & 0xFFFF_FFFF) as u32;
        pid.wrapping_mul(2654435761) ^ ms
    }

    struct CoverJob {
        track_generation: u64,
        track_key: String,
        thumb: Option<AgileReference<IRandomAccessStreamReference>>,
        title: String,
        artist: String,
        album: String,
        reject_stale_hash: Option<u64>,
        default_cover_hash: Option<u64>,
    }

    /// Single dedicated coalescing cover worker (MTA COM): never blocks SMTC timeline or controls.
    struct CoverWorker {
        slot: Arc<(Mutex<Option<CoverJob>>, Condvar)>,
    }

    impl CoverWorker {
        fn spawn(
            nonce: u32,
            on_ready: Arc<dyn Fn(CoverReady) + Send + Sync>,
        ) -> Self {
            let slot: Arc<(Mutex<Option<CoverJob>>, Condvar)> =
                Arc::new((Mutex::new(None), Condvar::new()));
            let worker_slot = Arc::clone(&slot);

            std::thread::Builder::new()
                .name("lyra-cover-worker".into())
                .spawn(move || unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    let mut attempted = None;
                    let mut upgraded = false;
                    loop {
                        let job = {
                            let (lock, cvar) = &*worker_slot;
                            let mut guard = lock.lock().unwrap();
                            while guard.is_none() {
                                guard = cvar.wait(guard).unwrap();
                            }
                            guard.take().unwrap()
                        };

                        let key = (job.track_generation, job.track_key.clone());
                        let tried = attempted.as_ref() == Some(&key);
                        if tried && upgraded {
                            continue;
                        }
                        let original = job.thumb.and_then(|t| t.resolve().ok())
                            .and_then(|t| read_thumbnail_bytes(&t))
                            .filter(|(bytes, _)| {
                                let hash = Some(fnv1a_hash(bytes));
                                hash != job.default_cover_hash && hash != job.reject_stale_hash
                            });
                        let large = original.as_ref().and_then(|(b, _)| image_dimensions(b))
                            .is_some_and(|(w, h)| w >= 500 && h >= 500);
                        let hd = if large {
                            attempted = Some(key);
                            upgraded = true;
                            None
                        } else if tried {
                            None
                        } else {
                            // Bound the entire lookup, including DNS, both hosts and image transfer.
                            // Late results can only reach this job's private receiver.
                            attempted = Some(key);
                            let (tx, rx) = std::sync::mpsc::channel();
                            tauri::async_runtime::spawn_blocking(move || {
                                let _ = tx.send(crate::catalog::hd_cover(&job.title, &job.artist, &job.album));
                            });
                            let deadline = Instant::now() + Duration::from_millis(2500);
                            let result = loop {
                                let left = deadline.saturating_duration_since(Instant::now());
                                match rx.recv_timeout(left.min(Duration::from_millis(100))) {
                                    Ok(result) => break result,
                                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break None,
                                    Err(_) if Instant::now() >= deadline => break None,
                                    Err(_) => {
                                        if worker_slot.0.lock().unwrap().as_ref().is_some_and(|next| {
                                            next.track_generation != job.track_generation
                                                || next.track_key != job.track_key
                                        }) {
                                            break None;
                                        }
                                    }
                                }
                            };
                            upgraded = result.is_some();
                            result
                        };
                        let thumb_hash = original.as_ref().map(|(b, _)| fnv1a_hash(b));
                        let Some((bytes, mime)) = hd.or(original) else { continue };
                        let hash = fnv1a_hash(&bytes);
                        let asset = CoverAsset {
                            id: format!("c{nonce:08x}_{hash:016x}"),
                            bytes: Arc::from(bytes),
                            mime,
                        };
                        on_ready(CoverReady {
                            track_generation: job.track_generation,
                            track_key: job.track_key,
                            asset,
                            // Compare future SMTC thumbnails against the original, not the download.
                            hash: thumb_hash.unwrap_or(hash),
                        });
                    }
                })
                .ok();

            Self { slot }
        }

        fn submit(&self, job: CoverJob) {
            let (lock, cvar) = &*self.slot;
            if let Ok(mut guard) = lock.lock() {
                *guard = Some(job);
                cvar.notify_one();
            }
        }
    }

    /// Reads QQ Music's known default placeholder cover (`Albumdefault.png`) hash once if present,
    /// so placeholder art is treated as missing rather than locking out the real album cover.
    fn load_qq_default_cover_hash() -> Option<u64> {
        let p = dirs::data_dir()?
            .join("Tencent")
            .join("QQMusic")
            .join("QQMusicCache")
            .join("QQMusicPicture")
            .join("Albumdefault.png");
        let bytes = std::fs::read(p).ok()?;
        if bytes.is_empty() {
            None
        } else {
            Some(fnv1a_hash(&bytes))
        }
    }

    struct ClientSeek {
        sent: Instant,
        restore_pause: bool,
        pause_sent: Option<Instant>,
    }

    pub(super) fn client_seek_target(position: i64, duration: i64, playing: bool) -> (u32, bool) {
        let sec = position.clamp(0, duration.max(0)) / 1000;
        (sec.min(u32::MAX as i64) as u32, !playing)
    }

    /// Event-driven + low-frequency-fallback Windows 11 SMTC tracker for QQ Music.
    pub struct SmtcTracker {
        dirty: Arc<AtomicU8>,
        wake: Arc<dyn Fn() + Send + Sync>,
        cover_worker: CoverWorker,
        default_cover_hash: Option<u64>,

        manager: Option<GlobalSystemMediaTransportControlsSessionManager>,
        mgr_tokens: Option<(EventRegistrationToken, EventRegistrationToken)>,
        mgr_retry_at: Instant,
        mgr_retry_count: u32,

        session: Option<GlobalSystemMediaTransportControlsSession>,
        session_ptr: usize,
        session_tokens: Option<(
            EventRegistrationToken,
            EventRegistrationToken,
            EventRegistrationToken,
        )>,
        consecutive_read_errors: u32,

        // Track metadata & generation
        connected: bool,
        track_generation: u64,
        cached_title: String,
        cached_artist: String,
        cached_album: String,
        details: crate::models::TrackDetails,
        cached_track_key: String,
        last_meta_fetch: Instant,

        // Cover settle / dedup state (mirrors async CoverWorker commits)
        cached_cover_id: Option<String>,
        cached_cover_hash: Option<u64>,
        prev_track_cover_hash: Option<u64>,
        prev_track_album: String,
        cover_settle_until: Instant,
        cover_retry_until: Instant,
        last_cover_submit: Instant,

        // Playback & timeline anchor state
        playing: bool,
        client_seek: Option<ClientSeek>,
        playback_rate: f64,
        start_ms: i64,
        min_seek_ms: i64,
        max_seek_ms: i64,
        end_ms: i64,
        prev_raw_pos_ms: i64,
        prev_tl_updated: i64,
        anchor_pos_ms: i64,
        anchor_instant: Instant,
        timeline_confirmed: bool,
        track_switched_at: Instant,
        paused_at: Option<Instant>,
    }

    impl SmtcTracker {
        pub fn new(
            wake: Arc<dyn Fn() + Send + Sync>,
            on_cover_ready: Arc<dyn Fn(CoverReady) + Send + Sync>,
        ) -> Self {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let past = Instant::now() - Duration::from_secs(60);
            let nonce = process_nonce();
            Self {
                dirty: Arc::new(AtomicU8::new(
                    DIRTY_SESSIONS | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE,
                )),
                wake,
                cover_worker: CoverWorker::spawn(nonce, on_cover_ready),
                default_cover_hash: load_qq_default_cover_hash(),
                manager: None,
                mgr_tokens: None,
                mgr_retry_at: past,
                mgr_retry_count: 0,
                session: None,
                session_ptr: 0,
                session_tokens: None,
                consecutive_read_errors: 0,
                connected: false,
                track_generation: 0,
                cached_title: String::new(),
                cached_artist: String::new(),
                cached_album: String::new(),
                details: Default::default(),
                cached_track_key: String::new(),
                last_meta_fetch: past,
                cached_cover_id: None,
                cached_cover_hash: None,
                prev_track_cover_hash: None,
                prev_track_album: String::new(),
                cover_settle_until: past,
                cover_retry_until: past,
                last_cover_submit: past,
                playing: false,
                client_seek: None,
                playback_rate: 1.0,
                start_ms: 0,
                min_seek_ms: 0,
                max_seek_ms: 0,
                end_ms: 0,
                prev_raw_pos_ms: -1,
                prev_tl_updated: 0,
                anchor_pos_ms: 0,
                anchor_instant: Instant::now(),
                timeline_confirmed: false,
                track_switched_at: past,
                paused_at: None,
            }
        }

        /// Called by the main SMTC loop when the async CoverWorker commits a verified cover.
        pub fn note_cover_committed(&mut self, generation: u64, key: &str, id: String, hash: u64) -> bool {
            if generation != self.track_generation || key != self.cached_track_key
                || self.cached_cover_id.as_ref() == Some(&id)
            {
                return false;
            }
            self.cached_cover_id = Some(id);
            self.cached_cover_hash = Some(hash);
            true
        }

        fn detach_session(&mut self) {
            if let (Some(sess), Some((t_media, t_pb, t_tl))) =
                (self.session.take(), self.session_tokens.take())
            {
                let _ = sess.RemoveMediaPropertiesChanged(t_media);
                let _ = sess.RemovePlaybackInfoChanged(t_pb);
                let _ = sess.RemoveTimelinePropertiesChanged(t_tl);
            }
            self.session_ptr = 0;
            self.consecutive_read_errors = 0;
        }

        fn detach_manager(&mut self) {
            self.detach_session();
            if let (Some(mgr), Some((t_s, t_c))) = (self.manager.take(), self.mgr_tokens.take()) {
                let _ = mgr.RemoveSessionsChanged(t_s);
                let _ = mgr.RemoveCurrentSessionChanged(t_c);
            }
        }

        /// Resets ALL track, cover, and timeline state cleanly when QQ Music exits or swaps sessions.
        fn reset_session_state(&mut self) {
            let past = Instant::now() - Duration::from_secs(60);
            self.detach_session();
            self.connected = false;
            self.cached_title.clear();
            self.cached_artist.clear();
            self.cached_album.clear();
            self.details = Default::default();
            self.cached_track_key.clear();
            self.last_meta_fetch = past;
            self.cached_cover_id = None;
            self.cached_cover_hash = None;
            self.prev_track_cover_hash = None;
            self.prev_track_album.clear();
            self.cover_settle_until = past;
            self.cover_retry_until = past;
            self.last_cover_submit = past;
            self.playing = false;
            self.client_seek = None;
            self.playback_rate = 1.0;
            self.start_ms = 0;
            self.min_seek_ms = 0;
            self.max_seek_ms = 0;
            self.end_ms = 0;
            self.prev_raw_pos_ms = -1;
            self.prev_tl_updated = 0;
            self.anchor_pos_ms = 0;
            self.anchor_instant = Instant::now();
            self.timeline_confirmed = false;
            self.track_switched_at = past;
            self.paused_at = None;
        }

        fn ensure_manager(&mut self) -> bool {
            if self.manager.is_some() {
                return true;
            }
            let now = Instant::now();
            if now < self.mgr_retry_at {
                return false;
            }
            let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
                self.schedule_mgr_retry();
                return false;
            };
            let Ok(mgr) = op.get() else {
                self.schedule_mgr_retry();
                return false;
            };

            let d1 = Arc::clone(&self.dirty);
            let w1 = Arc::clone(&self.wake);
            let t_sessions = mgr.SessionsChanged(&TypedEventHandler::<
                GlobalSystemMediaTransportControlsSessionManager,
                SessionsChangedEventArgs,
            >::new(move |_, _| {
                d1.fetch_or(DIRTY_SESSIONS, Ordering::Release);
                (w1)();
                Ok(())
            }));

            let d2 = Arc::clone(&self.dirty);
            let w2 = Arc::clone(&self.wake);
            let t_current = mgr.CurrentSessionChanged(&TypedEventHandler::<
                GlobalSystemMediaTransportControlsSessionManager,
                CurrentSessionChangedEventArgs,
            >::new(move |_, _| {
                d2.fetch_or(DIRTY_SESSIONS, Ordering::Release);
                (w2)();
                Ok(())
            }));

            if let (Ok(ts), Ok(tc)) = (t_sessions, t_current) {
                self.mgr_tokens = Some((ts, tc));
            }
            self.manager = Some(mgr);
            self.mgr_retry_count = 0;
            self.dirty.fetch_or(
                DIRTY_SESSIONS | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE,
                Ordering::Release,
            );
            true
        }

        fn schedule_mgr_retry(&mut self) {
            self.mgr_retry_count = self.mgr_retry_count.saturating_add(1);
            let secs = match self.mgr_retry_count {
                1 => 1,
                2 => 2,
                _ => 5,
            };
            self.mgr_retry_at = Instant::now() + Duration::from_secs(secs);
        }

        fn is_qq_music_aumid(aumid: &str) -> i32 {
            let lower = aumid.trim().to_ascii_lowercase();
            if lower == "tencent.qqmusic" {
                return 3;
            }
            if lower == "qqmusic.exe" || lower.ends_with("\\qqmusic.exe") {
                return 2;
            }
            if lower.contains("qqmusic") {
                return 1;
            }
            0
        }

        /// Picks the best active QQ Music session (exact AUMID > Playing > currently bound > current system session).
        fn resolve_session(&mut self) -> Option<bool> {
            let mgr = self.manager.as_ref()?;
            let sessions = match mgr.GetSessions() {
                Ok(s) => s,
                Err(_) => {
                    self.detach_manager();
                    self.schedule_mgr_retry();
                    return None;
                }
            };

            let current_ptr = mgr
                .GetCurrentSession()
                .ok()
                .map(|s| s.as_raw() as usize)
                .unwrap_or(0);

            let mut best: Option<(i32, GlobalSystemMediaTransportControlsSession, usize)> = None;
            let count = sessions.Size().unwrap_or(0);
            for i in 0..count {
                let Ok(cand) = sessions.GetAt(i) else {
                    continue;
                };
                let app_id = cand
                    .SourceAppUserModelId()
                    .map(|h| h.to_string_lossy())
                    .unwrap_or_default();
                let aumid_rank = Self::is_qq_music_aumid(&app_id);
                if aumid_rank == 0 {
                    continue;
                }

                let status = cand
                    .GetPlaybackInfo()
                    .and_then(|p| p.PlaybackStatus())
                    .ok();
                if status == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed) {
                    continue;
                }

                let ptr = cand.as_raw() as usize;
                let mut score = aumid_rank * 100;
                if status == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                {
                    score += 50;
                } else if status
                    == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused)
                {
                    score += 20;
                }
                if ptr == self.session_ptr && self.session_ptr != 0 {
                    score += 15;
                }
                if ptr == current_ptr && current_ptr != 0 {
                    score += 10;
                }

                if best.as_ref().map(|b| score > b.0).unwrap_or(true) {
                    best = Some((score, cand, ptr));
                }
            }

            let Some((_, target, target_ptr)) = best else {
                return Some(false);
            };

            let same_session = self.session.as_ref().is_some_and(|cur| cur == &target);
            if !same_session {
                self.reset_session_state();
                let d_m = Arc::clone(&self.dirty);
                let w_m = Arc::clone(&self.wake);
                let tm = target.MediaPropertiesChanged(&TypedEventHandler::<
                    GlobalSystemMediaTransportControlsSession,
                    MediaPropertiesChangedEventArgs,
                >::new(move |_, _| {
                    d_m.fetch_or(DIRTY_MEDIA, Ordering::Release);
                    (w_m)();
                    Ok(())
                }));

                let d_p = Arc::clone(&self.dirty);
                let w_p = Arc::clone(&self.wake);
                let tp = target.PlaybackInfoChanged(&TypedEventHandler::<
                    GlobalSystemMediaTransportControlsSession,
                    PlaybackInfoChangedEventArgs,
                >::new(move |_, _| {
                    d_p.fetch_or(DIRTY_PLAYBACK, Ordering::Release);
                    (w_p)();
                    Ok(())
                }));

                let d_t = Arc::clone(&self.dirty);
                let w_t = Arc::clone(&self.wake);
                let tt = target.TimelinePropertiesChanged(&TypedEventHandler::<
                    GlobalSystemMediaTransportControlsSession,
                    TimelinePropertiesChangedEventArgs,
                >::new(move |_, _| {
                    d_t.fetch_or(DIRTY_TIMELINE, Ordering::Release);
                    (w_t)();
                    Ok(())
                }));

                if let (Ok(a), Ok(b), Ok(c)) = (tm, tp, tt) {
                    self.session_tokens = Some((a, b, c));
                }
                self.session = Some(target);
                self.session_ptr = target_ptr;
                self.dirty.fetch_or(
                    DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE,
                    Ordering::Release,
                );
            }
            Some(true)
        }

        pub fn predicted_position_ms(&self) -> i64 {
            let mut pos = if self.playing {
                let elapsed = self.anchor_instant.elapsed().as_secs_f64() * 1000.0;
                self.anchor_pos_ms + (elapsed * self.playback_rate).round() as i64
            } else {
                self.anchor_pos_ms
            };
            if self.end_ms > 1_000 && pos > self.end_ms {
                pos = self.end_ms;
            }
            pos.max(0)
        }

        pub fn poll(&mut self, force_sessions_check: bool) -> SmtcStep {
            let was_connected = self.connected;
            let flags = self.dirty.swap(0, Ordering::AcqRel);

            if !self.ensure_manager() {
                if was_connected {
                    self.reset_session_state();
                    self.track_generation = self.track_generation.wrapping_add(1);
                }
                return self.disconnected_step(was_connected);
            }

            if self.session.is_none() || force_sessions_check || (flags & DIRTY_SESSIONS) != 0 {
                match self.resolve_session() {
                    Some(true) => {}
                    Some(false) | None => {
                        if was_connected {
                            self.reset_session_state();
                            self.track_generation = self.track_generation.wrapping_add(1);
                        } else {
                            self.reset_session_state();
                        }
                        return self.disconnected_step(was_connected);
                    }
                }
            }

            let Some(session) = self.session.clone() else {
                return self.disconnected_step(was_connected);
            };

            let now = Instant::now();
            let mut seek_or_loop_jump = false;
            let mut track_changed = false;
            let mut album_updated = false;
            let mut duration_confirmed = false;

            // 1. Read PlaybackInfo (preserving last trusted state on transient COM failure)
            let prev_playing = self.playing;
            let predicted_before = self.predicted_position_ms();
            let prev_rate = self.playback_rate;
            let mut pb_read_ok = false;
            if let Ok(info) = session.GetPlaybackInfo() {
                if let Ok(status) = info.PlaybackStatus() {
                    if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed {
                        self.reset_session_state();
                        self.track_generation = self.track_generation.wrapping_add(1);
                        return self.disconnected_step(was_connected);
                    }
                    self.playing =
                        status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
                    pb_read_ok = true;
                }
                self.playback_rate = info.PlaybackRate().and_then(|r| r.Value()).ok()
                    .filter(|r| r.is_finite() && (0.25..=4.0).contains(r))
                    .unwrap_or(1.0);
                if self.playback_rate != prev_rate {
                    self.anchor_pos_ms = predicted_before;
                    self.anchor_instant = Instant::now();
                }
            }

            // 2. Sample TimelineProperties AND capture Instant IMMEDIATELY before any slow metadata/cover call
            let tl_sample_instant = Instant::now();
            let tl_sample_time = now_filetime_100ns();
            let mut tl_read_ok = false;
            let mut tl_start_ms = self.start_ms;
            let mut tl_end_ms = self.end_ms;
            let mut tl_norm_pos_ms = self.prev_raw_pos_ms.max(0);
            let mut tl_updated_100ns = self.prev_tl_updated;
            let mut tl_min_seek = self.min_seek_ms;
            let mut tl_max_seek = self.max_seek_ms;

            if let Ok(tl) = session.GetTimelineProperties() {
                if let (Ok(end_ts), Ok(pos_ts)) = (tl.EndTime(), tl.Position()) {
                    let s_ms = tl
                        .StartTime()
                        .ok()
                        .map(|d| (d.Duration / 10_000).max(0))
                        .unwrap_or(0);
                    let raw_end = (end_ts.Duration / 10_000).max(0);
                    let raw_pos = (pos_ts.Duration / 10_000).max(0);
                    tl_start_ms = s_ms;
                    tl_end_ms = if s_ms > 0 && raw_end > s_ms {
                        raw_end - s_ms
                    } else {
                        raw_end
                    };
                    tl_norm_pos_ms = if s_ms > 0 && raw_pos >= s_ms {
                        raw_pos - s_ms
                    } else {
                        raw_pos
                    };
                    tl_updated_100ns = tl
                        .LastUpdatedTime()
                        .ok()
                        .map(|dt| dt.UniversalTime)
                        .unwrap_or(0);
                    tl_min_seek = tl
                        .MinSeekTime()
                        .ok()
                        .map(|d| (d.Duration / 10_000).max(0))
                        .unwrap_or(s_ms);
                    tl_max_seek = tl
                        .MaxSeekTime()
                        .ok()
                        .map(|d| (d.Duration / 10_000).max(0))
                        .unwrap_or(raw_end);
                    tl_read_ok = true;
                }
            }

            if !pb_read_ok && !tl_read_ok {
                self.consecutive_read_errors = self.consecutive_read_errors.saturating_add(1);
                if self.consecutive_read_errors >= 4 {
                    self.reset_session_state();
                    self.track_generation = self.track_generation.wrapping_add(1);
                    return self.disconnected_step(was_connected);
                }
            } else {
                self.consecutive_read_errors = 0;
            }

            let pos_changed = tl_read_ok && tl_norm_pos_ms != self.prev_raw_pos_ms;
            let end_changed = tl_read_ok && tl_end_ms != self.end_ms;
            let tl_updated_changed =
                tl_read_ok && tl_updated_100ns > 0 && tl_updated_100ns != self.prev_tl_updated;
            let major_pos_jump = pos_changed
                && self.prev_raw_pos_ms >= 0
                && (tl_norm_pos_ms - self.prev_raw_pos_ms).abs() > 3_000;

            // 3. Fetch MediaProperties on event, track/timeline jump, cover retry window, or low-freq fallback
            let cover_waiting = (self.cached_cover_id.is_none() && now < self.cover_retry_until)
                || now < self.cover_settle_until;
            let meta_fallback_ms: u128 = if cover_waiting { 450 } else { 8_000 };
            let need_meta = !was_connected
                || (flags & DIRTY_MEDIA) != 0
                || end_changed
                || major_pos_jump
                || self.cached_title.is_empty()
                || self.last_meta_fetch.elapsed().as_millis() >= meta_fallback_ms;

            if need_meta {
                self.last_meta_fetch = now;
                if let Ok(op) = session.TryGetMediaPropertiesAsync() {
                    if let Ok(props) = op.get() {
                        let new_title = props
                            .Title()
                            .map(|h| h.to_string_lossy().trim().to_string())
                            .unwrap_or_default();
                        let new_artist = props
                            .Artist()
                            .map(|h| h.to_string_lossy().trim().to_string())
                            .unwrap_or_default();
                        let new_album = props
                            .AlbumTitle()
                            .map(|h| h.to_string_lossy().trim().to_string())
                            .unwrap_or_default();

                        let genres = props.Genres().ok().map(|items| {
                            (0..items.Size().unwrap_or(0).min(16))
                                .filter_map(|i| items.GetAt(i).ok())
                                .map(|s| s.to_string_lossy())
                                .filter(|s| !s.trim().is_empty())
                                .collect()
                        }).unwrap_or_default();
                        self.details = crate::models::TrackDetails {
                            genres,
                            subtitle: props.Subtitle().map(|v| v.to_string_lossy()).unwrap_or_default(),
                            album_artist: props.AlbumArtist().map(|v| v.to_string_lossy()).unwrap_or_default(),
                            album_track_count: props.AlbumTrackCount().unwrap_or_default(),
                            track_number: props.TrackNumber().unwrap_or_default(),
                        };
                        // Handle late-arriving album on the exact same title+artist without clearing state!
                        let same_title_artist = !self.cached_title.is_empty()
                            && new_title == self.cached_title
                            && new_artist == self.cached_artist;
                        let late_album_fill = same_title_artist
                            && self.cached_album.is_empty()
                            && !new_album.is_empty();

                        let new_key = make_track_key(&new_title, &new_artist, &new_album);
                        if late_album_fill {
                            self.cached_album = new_album;
                            self.cached_track_key = new_key;
                            album_updated = true;
                        } else if new_key != self.cached_track_key {
                            track_changed = true;
                            self.track_generation = self.track_generation.wrapping_add(1);
                            self.prev_track_cover_hash = self.cached_cover_hash;
                            self.prev_track_album = if self.cached_artist == new_artist {
                                self.cached_album.clone()
                            } else {
                                String::new()
                            };

                            self.cached_title = new_title;
                            self.cached_artist = new_artist;
                            self.cached_album = new_album;
                            self.cached_track_key = new_key;
                            self.track_switched_at = now;
                            self.timeline_confirmed = !was_connected;

                            // Immediately unbind old cover_id so stale art never sticks across tracks
                            let same_album_reuse = !self.cached_album.is_empty()
                                && self.cached_album == self.prev_track_album
                                && self.cached_cover_id.is_some();
                            if !same_album_reuse {
                                self.cached_cover_id = None;
                                self.cached_cover_hash = None;
                            }
                            self.cover_settle_until = now + Duration::from_secs(8);
                            self.cover_retry_until = now + Duration::from_secs(20);
                        }

                        // Submit cover read asynchronously to the dedicated coalescing CoverWorker
                        let need_cover = track_changed || album_updated
                            || (flags & DIRTY_MEDIA) != 0
                            || ((self.cached_cover_id.is_none() && now < self.cover_retry_until)
                                || now < self.cover_settle_until)
                                && self.last_cover_submit.elapsed().as_millis() >= 420;

                        if need_cover && !self.cached_track_key.is_empty() {
                            let thumb = props.Thumbnail().ok().and_then(|t| AgileReference::new(&t).ok());
                            self.last_cover_submit = now;
                            let reject_stale = if !self.cached_album.is_empty()
                                && self.cached_album == self.prev_track_album
                            {
                                None
                            } else {
                                self.prev_track_cover_hash
                            };
                            self.cover_worker.submit(CoverJob {
                                track_generation: self.track_generation,
                                track_key: self.cached_track_key.clone(),
                                title: self.cached_title.clone(),
                                artist: self.cached_artist.clone(),
                                album: self.cached_album.clone(),
                                thumb,
                                reject_stale_hash: reject_stale,
                                default_cover_hash: self.default_cover_hash,
                            });
                        }
                    }
                }
            }

            // /seekto resumes playback. Wait for Playing, then request Pause without
            // waiting on WinRT. Stop retrying on confirmation, track change or timeout.
            if track_changed || self.client_seek.as_ref().is_some_and(|s| s.sent.elapsed() >= Duration::from_millis(2500)) {
                self.client_seek = None;
            }
            if let Some(seek) = &mut self.client_seek {
                if seek.restore_pause && pb_read_ok {
                    if self.playing {
                        if seek.pause_sent.is_none_or(|at| at.elapsed() >= Duration::from_millis(350)) {
                            let _ = session.TryPauseAsync();
                            seek.pause_sent = Some(Instant::now());
                        }
                    } else if seek.pause_sent.is_some() {
                        seek.restore_pause = false;
                    }
                    self.playing = false;
                }
            }

            // 4. Reconcile TimelineProperties with track switches, pause-freeze, and single-track loop
            let age_ms = if tl_updated_100ns > 0 {
                (tl_sample_time - tl_updated_100ns) / 10_000
            } else {
                -1
            };
            let media_age_ms = (age_ms as f64 * self.playback_rate).round() as i64;

            if tl_read_ok {
                let prev_end = self.end_ms;
                self.start_ms = tl_start_ms;
                self.min_seek_ms = tl_min_seek;
                self.max_seek_ms = tl_max_seek;

                // Detect stale previous-track timeline right at track switch (Title updated before Timeline!)
                let stale_prev_tl = track_changed
                    && was_connected
                    && !pos_changed
                    && !end_changed
                    && tl_norm_pos_ms > 5_000;

                if stale_prev_tl {
                    // Hold at 0ms & wait briefly (~150ms) for QQ Music to push the new song's timeline
                    self.anchor_pos_ms = 0;
                    self.anchor_instant = tl_sample_instant;
                    self.end_ms = 0;
                    self.timeline_confirmed = false;
                } else {
                    self.end_ms = tl_end_ms;
                    if !self.timeline_confirmed
                        && (pos_changed
                            || end_changed
                            || tl_norm_pos_ms <= 5_000
                            || self.track_switched_at.elapsed().as_millis() >= 600)
                    {
                        self.timeline_confirmed = true;
                        if tl_end_ms > 1_000 && prev_end != tl_end_ms {
                            duration_confirmed = true;
                        }
                    }

                    // Single-track loop detection: same track, playing, near end -> jumped near 0
                    let looped_to_start = !track_changed
                        && self.playing
                        && prev_playing
                        && pos_changed
                        && tl_end_ms > 10_000
                        && predicted_before >= tl_end_ms.saturating_sub(8_000)
                        && tl_norm_pos_ms <= 3_500;

                    // Ignore pre-command samples in transit and whole-second rounding.
                    let readback = if self.playing && tl_updated_changed && (0..2_000).contains(&age_ms) {
                        tl_norm_pos_ms + media_age_ms
                    } else {
                        tl_norm_pos_ms
                    };
                    let settling = self.client_seek.as_ref().is_some_and(|s| {
                        s.sent.elapsed() < Duration::from_millis(600)
                            || (readback - predicted_before).abs() <= 1_100
                    });
                    if settling {
                        self.anchor_pos_ms = predicted_before;
                        self.anchor_instant = tl_sample_instant;
                    } else if !self.playing {
                        if prev_playing {
                            self.paused_at = Some(tl_sample_instant);
                            // On fresh Pause: if QQ Music hasn't refreshed Position yet, freeze at predicted
                            // position instead of jumping backwards to an old raw Position!
                            if pos_changed || (tl_updated_changed && (0..2_000).contains(&age_ms)) {
                                self.anchor_pos_ms = tl_norm_pos_ms;
                            } else {
                                self.anchor_pos_ms = predicted_before;
                            }
                            self.anchor_instant = tl_sample_instant;
                        } else if pos_changed {
                            // User scrubbed while paused
                            self.anchor_pos_ms = tl_norm_pos_ms;
                            self.anchor_instant = tl_sample_instant;
                            seek_or_loop_jump = true;
                        } else if self
                            .paused_at
                            .is_some_and(|t| t.elapsed().as_millis() >= 900)
                            && tl_updated_changed
                            && (0..2_500).contains(&age_ms)
                        {
                            self.anchor_pos_ms = tl_norm_pos_ms;
                            self.anchor_instant = tl_sample_instant;
                        }
                    } else {
                        self.paused_at = None;
                        if !was_connected {
                            let plausible_age = tl_updated_100ns > 0
                                && (0..600_000).contains(&age_ms)
                                && (tl_end_ms <= 1_000 || tl_norm_pos_ms + media_age_ms <= tl_end_ms + 2_000);
                            self.anchor_pos_ms = if plausible_age {
                                tl_norm_pos_ms + media_age_ms
                            } else {
                                tl_norm_pos_ms
                            };
                            self.anchor_instant = tl_sample_instant;
                        } else if track_changed || looped_to_start {
                            let fresh_age = tl_updated_changed && (0..2_000).contains(&age_ms);
                            self.anchor_pos_ms = if fresh_age {
                                tl_norm_pos_ms + media_age_ms
                            } else {
                                tl_norm_pos_ms
                            };
                            self.anchor_instant = tl_sample_instant;
                            if looped_to_start {
                                seek_or_loop_jump = true;
                            }
                        } else if !prev_playing {
                            // Resumed from Pause: NEVER add old paused LastUpdatedTime gap!
                            let fresh_age = tl_updated_changed && (0..2_000).contains(&age_ms);
                            if pos_changed || fresh_age {
                                self.anchor_pos_ms = if fresh_age {
                                    tl_norm_pos_ms + media_age_ms
                                } else {
                                    tl_norm_pos_ms
                                };
                            } else {
                                // Keep frozen pause anchor until QQ Music pushes a fresh position
                                self.anchor_pos_ms = predicted_before;
                            }
                            self.anchor_instant = tl_sample_instant;
                        } else if pos_changed {
                            let fresh_age = tl_updated_changed && (0..2_000).contains(&age_ms);
                            let next_pos = if fresh_age {
                                tl_norm_pos_ms + media_age_ms
                            } else {
                                tl_norm_pos_ms
                            };
                            if (next_pos - predicted_before).abs() > 1_100 {
                                seek_or_loop_jump = true;
                            }
                            self.anchor_pos_ms = next_pos;
                            self.anchor_instant = tl_sample_instant;
                        } else if tl_updated_changed && (0..2_000).contains(&age_ms) {
                            let next_pos = tl_norm_pos_ms + media_age_ms;
                            if (next_pos - predicted_before).abs() > 1_100 {
                                seek_or_loop_jump = true;
                            }
                            self.anchor_pos_ms = next_pos;
                            self.anchor_instant = tl_sample_instant;
                        }
                    }

                    self.prev_raw_pos_ms = tl_norm_pos_ms;
                    self.prev_tl_updated = tl_updated_100ns;
                }
            }

            if self.end_ms <= 1_000 && self.prev_raw_pos_ms <= 0 && self.cached_title.is_empty() {
                if was_connected {
                    self.reset_session_state();
                    self.track_generation = self.track_generation.wrapping_add(1);
                }
                return self.disconnected_step(was_connected);
            }

            self.connected = true;
            let pos = self.predicted_position_ms();
            let has_pending_cover_check =
                (self.cached_cover_id.is_none() && now < self.cover_retry_until)
                    || now < self.cover_settle_until
                    || self.client_seek.is_some()
                    || !self.timeline_confirmed;

            SmtcStep {
                playback: PlaybackState {
                    connected: true,
                    is_playing: self.playing,
                    from_smtc: true,
                    can_seek: self.end_ms > 0,
                    playback_rate: self.playback_rate,
                    details: self.details.clone(),
                    title: self.cached_title.clone(),
                    artist: self.cached_artist.clone(),
                    album: self.cached_album.clone(),
                    track_key: self.cached_track_key.clone(),
                    track_generation: self.track_generation,
                    revision: 0,
                    position_ms: pos,
                    duration_ms: self.end_ms,
                    cover_id: self.cached_cover_id.clone(),
                    timestamp_ms: now_epoch_ms(),
                },
                track_changed,
                album_updated,
                duration_confirmed,
                seek_or_loop_jump,
                has_pending_cover_check,
                connected_changed: !was_connected,
            }
        }

        fn disconnected_step(&self, was_connected: bool) -> SmtcStep {
            SmtcStep {
                playback: PlaybackState {
                    track_generation: self.track_generation,
                    timestamp_ms: now_epoch_ms(),
                    ..Default::default()
                },
                track_changed: was_connected,
                album_updated: false,
                duration_confirmed: false,
                seek_or_loop_jump: false,
                has_pending_cover_check: false,
                connected_changed: was_connected,
            }
        }

        /// Controls ONLY the verified QQ Music SMTC session (never sends global media keys that hijack other apps).
        pub fn media_control(&mut self, action: &str) -> bool {
            let Some(session) = &self.session else {
                return false;
            };
            let ok = match action {
                "play_pause" => session
                    .TryTogglePlayPauseAsync()
                    .ok()
                    .and_then(|op| op.get().ok())
                    .unwrap_or(false),
                "pause" => session
                    .TryPauseAsync()
                    .ok()
                    .and_then(|op| op.get().ok())
                    .unwrap_or(false),
                "next" => session
                    .TrySkipNextAsync()
                    .ok()
                    .and_then(|op| op.get().ok())
                    .unwrap_or(false),
                "prev" => session
                    .TrySkipPreviousAsync()
                    .ok()
                    .and_then(|op| op.get().ok())
                    .unwrap_or(false),
                _ => false,
            };
            if ok {
                self.client_seek = None;
                self.dirty
                    .fetch_or(DIRTY_PLAYBACK | DIRTY_TIMELINE | DIRTY_MEDIA, Ordering::Release);
            }
            ok
        }

        pub fn seek_ms(&mut self, position_ms: i64, expected_generation: Option<u64>) -> bool {
            if !self.connected || self.end_ms <= 0 {
                return false;
            }
            if let Some(exp) = expected_generation {
                if exp != self.track_generation {
                    return false;
                }
            }
            let Some(session) = &self.session else {
                return false;
            };
            let native = session.GetPlaybackInfo().and_then(|info| info.Controls())
                .and_then(|controls| controls.IsPlaybackPositionEnabled()).unwrap_or(false);
            if !native {
                let (sec, restore_pause) = client_seek_target(position_ms, self.end_ms, self.playing);
                if crate::catalog::seek_client(sec).is_err() {
                    return false;
                }
                self.anchor_pos_ms = i64::from(sec) * 1000;
                self.anchor_instant = Instant::now();
                self.client_seek = Some(ClientSeek {
                    sent: self.anchor_instant,
                    restore_pause,
                    pause_sent: None,
                });
                self.dirty.fetch_or(DIRTY_TIMELINE, Ordering::Release);
                return true;
            }
            let raw_target = self.start_ms.saturating_add(position_ms.clamp(0, self.end_ms));
            let clamped_raw = if self.max_seek_ms > self.min_seek_ms {
                raw_target.clamp(self.min_seek_ms, self.max_seek_ms)
            } else {
                raw_target
            };
            let ticks = clamped_raw.saturating_mul(10_000);
            let ok = session
                .TryChangePlaybackPositionAsync(ticks)
                .ok()
                .and_then(|op| op.get().ok())
                .unwrap_or(false);
            if ok {
                self.client_seek = None;
                self.anchor_pos_ms = (clamped_raw - self.start_ms).max(0);
                self.anchor_instant = Instant::now();
                self.dirty.fetch_or(DIRTY_TIMELINE, Ordering::Release);
            }
            ok
        }
    }

    impl Drop for SmtcTracker {
        fn drop(&mut self) {
            self.detach_manager();
        }
    }

    fn read_thumbnail_bytes(thumb: &IRandomAccessStreamReference) -> Option<(Vec<u8>, String)> {
        const MAX_COVER_BYTES: u64 = 6 * 1024 * 1024;
        let stream = thumb.OpenReadAsync().ok()?.get().ok()?;
        let _ = stream.Seek(0);
        let size = stream.Size().ok()?;
        if size == 0 || size > MAX_COVER_BYTES {
            let _ = stream.Close();
            return None;
        }
        let raw_mime = stream
            .ContentType()
            .map(|h: HSTRING| h.to_string_lossy())
            .unwrap_or_default();
        let reader = DataReader::CreateDataReader(&stream).ok()?;
        let total = size as usize;
        let mut bytes = Vec::with_capacity(total);
        while bytes.len() < total {
            let remaining = (total - bytes.len()).min(256 * 1024) as u32;
            let loaded = reader.LoadAsync(remaining).ok()?.get().ok()? as usize;
            if loaded == 0 {
                break;
            }
            let start = bytes.len();
            bytes.resize(start + loaded, 0);
            reader.ReadBytes(&mut bytes[start..]).ok()?;
        }
        let _ = reader.Close();
        let _ = stream.Close();
        // Reject truncated streams instead of caching half-decoded images!
        if bytes.len() != total {
            return None;
        }
        let mime = detect_image_mime(&bytes, &raw_mime)?;
        Some((bytes, mime))
    }
}

#[cfg(windows)]
pub use win_impl::SmtcTracker;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_sof_and_png_ihdr_dimensions() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x03\x20\0\0\x01\xf4";
        assert_eq!(image_dimensions(png), Some((800, 500)));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc2\0\x0b\x08\0\x96\x02\x58\x01\x01\x11\0";
        assert_eq!(image_dimensions(jpeg), Some((600, 150)));
        for data in [png.as_slice(), jpeg.as_slice()] {
            for n in 0..data.len() {
                assert_eq!(image_dimensions(&data[..n]), None);
            }
        }
        assert_eq!(image_dimensions(b"\xff\xd8\xff\xe0\0\x01"), None);
    }

    #[cfg(windows)]
    #[test]
    fn seekto_clamps_seconds_and_preserves_pause_intent() {
        use super::win_impl::client_seek_target;
        assert_eq!(client_seek_target(0, 180_500, true), (0, false));
        assert_eq!(client_seek_target(-1, 180_500, false), (0, true));
        assert_eq!(client_seek_target(12_999, 180_500, false), (12, true));
        assert_eq!(client_seek_target(i64::MAX, 180_500, true), (180, false));
        assert_eq!(client_seek_target(999, 500, false), (0, true));
    }

    #[test]
    fn sanitizes_multi_value_windows_smtc_mime_and_sniffs_magic() {
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        assert_eq!(
            detect_image_mime(&jpeg, "image/jpeg,image/jpe,image/jpg").as_deref(),
            Some("image/jpeg")
        );
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        assert_eq!(
            detect_image_mime(&png, "image/jpeg,image/jpe").as_deref(),
            Some("image/png")
        );
        let garbage = [0x01, 0x02, 0x03, 0x04];
        assert_eq!(detect_image_mime(&garbage, ""), None);
    }

    #[test]
    fn cover_store_ring_keeps_last_four_without_cloning_wrong_id() {
        let store = CoverStore::default();
        for i in 1..=6u8 {
            store.insert(CoverAsset {
                id: format!("c{i}"),
                bytes: Arc::from([i; 4]),
                mime: "image/jpeg".to_string(),
            });
        }
        assert!(store.get("c1").is_none());
        assert!(store.get("c2").is_none());
        assert_eq!(store.get("c3").unwrap().0.as_ref(), &[3; 4]);
        assert_eq!(store.get("c6").unwrap().0.as_ref(), &[6; 4]);
    }
}
