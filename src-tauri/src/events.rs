//! Publish atomic media snapshots and route audio status to the two windows.
use std::sync::{atomic::Ordering, mpsc, Arc};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

use super::{AppState, LyricJob, MediaCommand};
use crate::lyrics::{load_lyrics_for_track_cancelable, spawn_lyrics_dir_watcher};
use crate::models::PlaybackState;
use crate::smtc::{CoverReady, SmtcTracker};

type PendingSeek = (i64, Option<u64>, Instant, mpsc::SyncSender<bool>);

pub(super) fn spawn_background_loops(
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
                    let loaded = load_lyrics_for_track_cancelable(&job, || {
                        state_l.active_track_gen.load(Ordering::Acquire) != target_gen
                    });

                    let update = loaded
                        .and_then(|payload| state_l.media.lock().unwrap().commit_lyrics(payload));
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
            let mut rec_track: Option<(u64, i64, i64)> = None;

            loop {
                let mut had_command = false;
                let mut manual_skip = false;
                let mut pending_seek: Option<PendingSeek> = None;

                let handle_cmd = |cmd: MediaCommand,
                                  tracker: &mut SmtcTracker,
                                  pending_seek: &mut Option<PendingSeek>,
                                  had_command: &mut bool,
                                  manual_skip: &mut bool| {
                    match cmd {
                        MediaCommand::Wake => {}
                        MediaCommand::Control(action, reply) => {
                            if action == "next" || action == "prev" {
                                *manual_skip = true;
                            }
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
                            if let Some((_, _, _, old_reply)) = pending_seek.replace((
                                position_ms,
                                track_generation,
                                deadline,
                                reply,
                            )) {
                                let _ = old_reply.send(false);
                            }
                            *had_command = true;
                        }
                        MediaCommand::CoverReady(ready) => {
                            // Publish via the normal poll only. Timestamp and position
                            // must always be sampled together, even for artwork-only updates.
                            if tracker.note_cover_committed(
                                ready.track_generation,
                                &ready.track_key,
                                ready.asset.id.clone(),
                                ready.hash,
                            ) {
                                state_smtc.cover.insert(ready.asset);
                            }
                        }
                    }
                };

                match media_rx.recv_timeout(poll_interval) {
                    Ok(cmd) => {
                        handle_cmd(
                            cmd,
                            &mut tracker,
                            &mut pending_seek,
                            &mut had_command,
                            &mut manual_skip,
                        );
                        // Brief 15ms coalescing window for WinRT event bursts (Media + Playback + Timeline)
                        let until = Instant::now() + Duration::from_millis(15);
                        while let Some(wait) = until.checked_duration_since(Instant::now()) {
                            let Ok(more) = media_rx.recv_timeout(wait) else {
                                break;
                            };
                            handle_cmd(
                                more,
                                &mut tracker,
                                &mut pending_seek,
                                &mut had_command,
                                &mut manual_skip,
                            );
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

                // While recording, auto-pause QQ Music and finalize the WAV when the song ends naturally
                // instead of rolling straight into the next track.
                let mut rec_near_end = false;
                let rec_tel = state_smtc.audio.telemetry();
                if !rec_tel.recording {
                    rec_track = None;
                } else {
                    if manual_skip {
                        rec_track = None;
                    }
                    let mut should_finish = false;
                    if let Some((rec_gen, last_pos, last_dur)) = rec_track {
                        if step.track_changed && rec_gen != pb.track_generation {
                            if rec_tel.recording_sec >= 1
                                && last_dur > 5_000
                                && last_pos + 5_000 >= last_dur
                            {
                                should_finish = true;
                            } else {
                                rec_track = (pb.connected && pb.duration_ms > 5_000).then_some((
                                    pb.track_generation,
                                    pb.position_ms,
                                    pb.duration_ms,
                                ));
                            }
                        } else if rec_gen == pb.track_generation && pb.connected && pb.duration_ms > 5_000 {
                            let remaining = pb.duration_ms - pb.position_ms;
                            rec_track = Some((
                                rec_gen,
                                pb.position_ms.max(last_pos),
                                pb.duration_ms,
                            ));
                            if pb.is_playing && rec_tel.recording_sec >= 1 && remaining <= 350 {
                                should_finish = true;
                            } else if pb.is_playing && remaining <= 4_000 {
                                rec_near_end = true;
                            }
                        }
                    } else if pb.connected && pb.duration_ms > 5_000 {
                        rec_track = Some((pb.track_generation, pb.position_ms, pb.duration_ms));
                        if pb.is_playing && pb.duration_ms - pb.position_ms <= 4_000 {
                            rec_near_end = true;
                        }
                    }

                    if should_finish {
                        rec_track = None;
                        rec_near_end = false;
                        let _ = tracker.media_control("pause");
                        if let Ok(name) = state_smtc.audio.set_recording(false, None) {
                            let _ = app_smtc.emit("lyra://recording-finished", &name);
                        }
                        had_command = true;
                    }
                }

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
                                let predicted = prev.position_ms
                                    + (elapsed as f64 * prev.playback_rate).round() as i64;
                                elapsed >= 1_000 || (pb.position_ms - predicted).abs() > 350
                            })
                    }
                };

                // Atomic MediaState update under a single lock!
                {
                    let mut media = state_smtc.media.lock().unwrap();
                    if step.track_changed {
                        state_smtc.audio.set_bgm_pitch(0);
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
                } else if rec_near_end {
                    Duration::from_millis(80)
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

    // Only changes in live indicators are sent to the overlay.
    std::thread::Builder::new()
        .name("lyra-telemetry-loop".into())
        .spawn(move || {
            let mut previous = None;
            loop {
                if state.ktv_active.load(Ordering::Relaxed) {
                    let t = state.audio.telemetry();
                    let flags = (
                        t.monitor_enabled,
                        t.recording,
                        t.feedback_limited,
                        t.bridge_reconnecting,
                    );
                    if previous != Some(flags) {
                        previous = Some(flags);
                        let _ = app.emit_to("overlay", "lyra://audio-telemetry", &t);
                    }
                    let _ = app.emit_to("stage", "lyra://audio-telemetry", &t);
                    std::thread::sleep(Duration::from_millis(45));
                } else {
                    previous = None;
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        })
        .ok();
}
