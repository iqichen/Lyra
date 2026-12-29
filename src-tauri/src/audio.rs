use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::adaptive::{cubic, Drift, FeedbackGuard, Resampler};
use crate::dsp::{linear_to_db, VocalDsp};
use crate::models::{AudioDeviceInfo, AudioTelemetry, VocalParams};

/// Lock-free atomic vocal parameter block so real-time WASAPI callbacks NEVER lock.
struct AtomicVocalParams {
    compression: AtomicU32,
    gain_db: AtomicU32,
    monitor_volume: AtomicU32,
    bgm_volume: AtomicU32,
    highpass_hz: AtomicU32,
    denoise: AtomicU32,
    bypass: AtomicBool,
    de_ess: AtomicU32,
    body_db: AtomicU32,
    quiet_reduction_db: AtomicU32,
    presence_db: AtomicU32,
    wet: AtomicU32,
    room: AtomicU32,
    damping: AtomicU32,
    monitor_enabled: AtomicBool,
}

impl AtomicVocalParams {
    fn new(p: &VocalParams) -> Self {
        let s = Self {
            compression: AtomicU32::new(0),
            gain_db: AtomicU32::new(0),
            monitor_volume: AtomicU32::new(0),
            bgm_volume: AtomicU32::new(0),
            highpass_hz: AtomicU32::new(0),
            denoise: AtomicU32::new(0),
            bypass: AtomicBool::new(false),
            de_ess: AtomicU32::new(0),
            body_db: AtomicU32::new(0),
            quiet_reduction_db: AtomicU32::new(0),
            presence_db: AtomicU32::new(0),
            wet: AtomicU32::new(0),
            room: AtomicU32::new(0),
            damping: AtomicU32::new(0),
            monitor_enabled: AtomicBool::new(false),
        };
        s.store(p);
        s
    }

    fn store(&self, p: &VocalParams) {
        self.compression.store(p.compression.to_bits(), Ordering::Relaxed);
        self.gain_db.store(p.gain_db.to_bits(), Ordering::Relaxed);
        self.monitor_volume
            .store(p.monitor_volume.to_bits(), Ordering::Relaxed);
        self.bgm_volume
            .store(p.bgm_volume.to_bits(), Ordering::Relaxed);
        self.highpass_hz
            .store(p.highpass_hz.to_bits(), Ordering::Relaxed);
        self.denoise.store(p.denoise.to_bits(), Ordering::Relaxed);
        self.bypass.store(p.bypass, Ordering::Relaxed);
        self.de_ess.store(p.de_ess.to_bits(), Ordering::Relaxed);
        self.body_db.store(p.body_db.to_bits(), Ordering::Relaxed);
        self.quiet_reduction_db.store(p.quiet_reduction_db.to_bits(), Ordering::Relaxed);
        self.presence_db
            .store(p.presence_db.to_bits(), Ordering::Relaxed);
        self.wet.store(p.wet.to_bits(), Ordering::Relaxed);
        self.room.store(p.room.to_bits(), Ordering::Relaxed);
        self.damping.store(p.damping.to_bits(), Ordering::Relaxed);
        self.monitor_enabled
            .store(p.monitor_enabled, Ordering::Relaxed);
    }

    #[inline]
    fn load(&self) -> VocalParams {
        VocalParams {
            compression: f32::from_bits(self.compression.load(Ordering::Relaxed)),
            gain_db: f32::from_bits(self.gain_db.load(Ordering::Relaxed)),
            monitor_volume: f32::from_bits(self.monitor_volume.load(Ordering::Relaxed)),
            bgm_volume: f32::from_bits(self.bgm_volume.load(Ordering::Relaxed)),
            highpass_hz: f32::from_bits(self.highpass_hz.load(Ordering::Relaxed)),
            denoise: f32::from_bits(self.denoise.load(Ordering::Relaxed)),
            bypass: self.bypass.load(Ordering::Relaxed),
            de_ess: f32::from_bits(self.de_ess.load(Ordering::Relaxed)),
            body_db: f32::from_bits(self.body_db.load(Ordering::Relaxed)),
            quiet_reduction_db: f32::from_bits(self.quiet_reduction_db.load(Ordering::Relaxed)),
            presence_db: f32::from_bits(self.presence_db.load(Ordering::Relaxed)),
            wet: f32::from_bits(self.wet.load(Ordering::Relaxed)),
            room: f32::from_bits(self.room.load(Ordering::Relaxed)),
            damping: f32::from_bits(self.damping.load(Ordering::Relaxed)),
            monitor_enabled: self.monitor_enabled.load(Ordering::Relaxed),
        }
    }
}

/// Timestamp marks when Lyra received the packet, on the same monotonic
/// clock as the render thread. Zero means priming / missing audio.
#[derive(Clone, Copy, Default)]
struct MicFrame {
    sample: f32,
    received_us: u64,
}

const RN_FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;

/// Keep samples and timestamps together through RNNoise's one-frame delay
/// and the extra buffering required for arbitrary callback sizes.
struct DenoiseBuffer {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    previous: [MicFrame; RN_FRAME],
    input: std::collections::VecDeque<MicFrame>,
    output: std::collections::VecDeque<MicFrame>,
    active: bool,
}

impl DenoiseBuffer {
    fn new(capacity: usize) -> Self {
        let mut state = nnnoiseless::DenoiseState::new();
        state.process_frame(&mut [0.0; RN_FRAME], &[0.0; RN_FRAME]);
        Self {
            state,
            previous: [MicFrame::default(); RN_FRAME],
            input: std::collections::VecDeque::with_capacity(capacity + RN_FRAME),
            output: std::collections::VecDeque::with_capacity(capacity + RN_FRAME),
            active: false,
        }
    }

    fn reset(&mut self) {
        if self.active {
            self.input.clear();
            self.output.clear();
            self.previous.fill(MicFrame::default());
            self.active = false;
        }
    }

    fn process(&mut self, frames: &[MicFrame], clean: &mut Vec<MicFrame>, strength: f32) -> u32 {
        clean.clear();
        if strength <= 0.0 {
            self.reset();
            clean.extend_from_slice(frames);
            return 0;
        }
        let mut pcm = [0.0; RN_FRAME];
        let mut filtered = [0.0; RN_FRAME];
        if !self.active {
            self.state.process_frame(&mut filtered, &pcm);
            self.active = true;
        }
        self.input.extend(frames.iter().copied());
        while self.input.len() >= RN_FRAME {
            for (slot, frame) in pcm.iter_mut().zip(self.input.iter()) {
                *slot = (frame.sample * 32768.0).clamp(-32768.0, 32767.0);
            }
            self.state.process_frame(&mut filtered, &pcm);
            for (dry, value) in self.previous.iter_mut().zip(filtered) {
                self.output.push_back(MicFrame {
                    sample: dry.sample * (1.0 - strength) + (value / 32768.0) * strength,
                    received_us: dry.received_us,
                });
                *dry = self.input.pop_front().unwrap_or_default();
            }
        }
        for _ in frames {
            clean.push(self.output.pop_front().unwrap_or_default());
        }
        ((RN_FRAME + self.input.len() + self.output.len()) * 1000 / 48) as u32
    }
}

// Unity at 50% preserves the original headphone mix.
fn master_target(percent: u32) -> f32 {
    percent.min(100) as f32 / 50.0
}

fn bridge_enabled(active: bool, exclusive_output: bool, exclusive_bridge: bool) -> bool {
    active && (exclusive_output || exclusive_bridge)
}

#[inline]
fn next_master_gain(current: f32, target: f32, smoothing: f32) -> f32 {
    if target <= 0.0 {
        0.0
    } else {
        current + (target - current) * smoothing
    }
}

struct AtomicMeters {
    feedback_limited: AtomicBool,
    bgm_format: AtomicU32,
    speaker_percent: AtomicU32,
    epoch: Instant,
    latency_us: AtomicU64,
    vocal_peak_db: AtomicU32,
    in_rms_db: AtomicU32,
    in_treble_db: AtomicU32,
    in_peak_db: AtomicU32,
    vocal_rms_db: AtomicU32,
    out_rms_db: AtomicU32,
    out_peak_db: AtomicU32,
    xruns: AtomicU32,
    dropped_frames: AtomicU32,
    mic_queue_us: AtomicU32,
    denoise_delay_us: AtomicU32,
    clip_until_ms: AtomicU64,
    test_tone_samples: AtomicU32,
}

impl AtomicMeters {
    fn new() -> Self {
        Self {
            feedback_limited: AtomicBool::new(false),
            bgm_format: AtomicU32::new(0),
            speaker_percent: AtomicU32::new(crate::models::default_master_volume()),
            epoch: Instant::now(),
            latency_us: AtomicU64::new(0),
            vocal_peak_db: AtomicU32::new((-100.0f32).to_bits()),
            in_rms_db: AtomicU32::new((-100.0f32).to_bits()),
            in_treble_db: AtomicU32::new((-100.0f32).to_bits()),
            in_peak_db: AtomicU32::new((-100.0f32).to_bits()),
            vocal_rms_db: AtomicU32::new((-100.0f32).to_bits()),
            out_rms_db: AtomicU32::new((-100.0f32).to_bits()),
            out_peak_db: AtomicU32::new((-100.0f32).to_bits()),
            xruns: AtomicU32::new(0),
            dropped_frames: AtomicU32::new(0),
            mic_queue_us: AtomicU32::new(0),
            denoise_delay_us: AtomicU32::new(0),
            clip_until_ms: AtomicU64::new(0),
            test_tone_samples: AtomicU32::new(0),
        }
    }

    #[inline]
    fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64 + 1
    }

    fn submitted(&self, frames: &[MicFrame], submitted_us: u64) {
        // The first real sample in the submitted block is the oldest.
        let elapsed = frames.iter().find(|f| f.received_us != 0)
            .map(|f| submitted_us.saturating_sub(f.received_us).max(1))
            .unwrap_or(0);
        self.latency_us.store(elapsed, Ordering::Relaxed);
    }

    fn live_latency(&self) -> Option<f32> {
        let us = self.latency_us.load(Ordering::Relaxed);
        (us > 0).then_some(us as f32 / 1000.0)
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    #[inline]
    fn mark_clip(&self) {
        self.clip_until_ms
            .store(self.now_ms().saturating_add(450), Ordering::Relaxed);
    }

    #[inline]
    fn is_clipping(&self) -> bool {
        self.now_ms() < self.clip_until_ms.load(Ordering::Relaxed)
    }

    fn reset(&self) {
        self.bgm_format.store(0, Ordering::Relaxed);
        self.feedback_limited.store(false, Ordering::Relaxed);
        self.in_rms_db
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.in_peak_db
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.vocal_rms_db
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.out_rms_db
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.out_peak_db
            .store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.latency_us.store(0, Ordering::Relaxed);
        self.vocal_peak_db.store((-100.0f32).to_bits(), Ordering::Relaxed);
        self.xruns.store(0, Ordering::Relaxed);
        self.dropped_frames.store(0, Ordering::Relaxed);
        self.mic_queue_us.store(0, Ordering::Relaxed);
        self.denoise_delay_us.store(0, Ordering::Relaxed);
        self.clip_until_ms.store(0, Ordering::Relaxed);
        self.test_tone_samples.store(0, Ordering::Relaxed);
    }
}

#[derive(Default, Clone)]
struct EngineStatus {
    recorder: Option<crate::recording::Control>,
    speaker_mode: bool,
    running: bool,
    recovering: bool,
    raw_mode: bool,
    exclusive_active: bool,
    bgm_active: bool,
    output_format: &'static str,
    output_rate: u32,
    output_period: u32,
    active_input: String,
    active_output: String,
    active_bgm: String,
    last_error: String,
}

#[derive(Clone)]
struct StartConfig {
    speaker_mode: bool,
    input: Option<String>,
    output: Option<String>,
    bgm: Option<String>,
    exclusive_mode: bool,
}

enum AudioCommand {
    Start {
        cfg: StartConfig,
        reply: Option<mpsc::Sender<Result<(), String>>>,
    },
    Stop {
        reply: Option<mpsc::Sender<()>>,
    },
    WorkerFailed {
        generation: u64,
        source: &'static str,
        reason: String,
    },
}

struct RunningSession {
    recorder: crate::recording::Worker,
    stop_flag: Arc<AtomicBool>,
    capture_thread: Option<JoinHandle<()>>,
    bgm_thread: Option<JoinHandle<()>>,
    render_thread: Option<JoinHandle<()>>,
}

impl Drop for RunningSession {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.capture_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.bgm_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.render_thread.take() {
            let _ = h.join();
        }
    }
}

/// Thread-safe, lock-free handle to the background WASAPI audio supervisor.
/// All UI/Tauri calls never block the main thread on audio driver start/stop.
#[derive(Clone)]
pub struct VocalAudioEngine {
    params: Arc<AtomicVocalParams>,
    meters: Arc<AtomicMeters>,
    status: Arc<Mutex<EngineStatus>>,
    cmd_tx: mpsc::Sender<AudioCommand>,
}

impl VocalAudioEngine {
    pub fn new(initial: &VocalParams) -> Self {
        let params = Arc::new(AtomicVocalParams::new(initial));
        let meters = Arc::new(AtomicMeters::new());
        let status = Arc::new(Mutex::new(EngineStatus::default()));
        let (cmd_tx, cmd_rx) = mpsc::channel::<AudioCommand>();

        let t_params = Arc::clone(&params);
        let t_meters = Arc::clone(&meters);
        let t_status = Arc::clone(&status);
        let self_tx = cmd_tx.clone();

        std::thread::Builder::new()
            .name("lyra-audio-supervisor".into())
            .spawn(move || {
                let mut session: Option<RunningSession> = None;
                let mut generation: u64 = 0;
                let mut last_cfg: Option<StartConfig> = None;
                let mut last_output_name: Option<String> = None;
                let mut retry_deadline: Option<Instant> = None;
                let mut retry_attempts: u32 = 0;

                let start_now = |cfg: &StartConfig,
                                 gen: u64,
                                 session: &mut Option<RunningSession>,
                                 last_out: &mut Option<String>,
                                 is_recovery: bool|
                 -> Result<(), String> {
                    drop(session.take());
                    t_meters.reset();

                    if cfg.speaker_mode {
                        t_params.monitor_enabled.store(false, Ordering::Release);
                    }
                    match win_wasapi::start_duplex(
                        cfg.input.as_deref(),
                        cfg.output.as_deref(),
                        cfg.bgm.as_deref(),
                        cfg.exclusive_mode,
                        cfg.speaker_mode,
                        gen,
                        self_tx.clone(),
                        Arc::clone(&t_params),
                        Arc::clone(&t_meters),
                    ) {
                        Ok(started) => {
                            // Safety: on recovery, if output device changed unexpectedly, mute ear-return
                            if is_recovery {
                                if let Some(prev) = last_out.as_deref() {
                                    if prev != started.output_name {
                                        t_params.monitor_enabled.store(false, Ordering::Relaxed);
                                    }
                                }
                            }
                            *last_out = Some(started.output_name.clone());
                            let recorder = started.session.recorder.control.clone();
                            *session = Some(started.session);
                            if let Ok(mut st) = t_status.lock() {
                                st.recorder = Some(recorder);
                                st.speaker_mode = cfg.speaker_mode;
                                st.running = true;
                                st.recovering = false;
                                st.raw_mode = started.raw_mode;
                                st.exclusive_active = started.exclusive_active;
                                st.bgm_active = started.bgm_active;
                                st.output_format = started.output_format;
                                st.output_rate = started.output_rate;
                                st.output_period = started.output_period;
                                st.active_input = started.input_name;
                                st.active_output = started.output_name;
                                st.active_bgm = started.bgm_name;
                                st.last_error.clear();
                            }
                            Ok(())
                        }
                        Err(err) => {
                            if let Ok(mut st) = t_status.lock() {
                                *st = EngineStatus {
                                    speaker_mode: cfg.speaker_mode,
                                    last_error: err.clone(),
                                    ..Default::default()
                                };
                            }
                            Err(err)
                        }
                    }
                };

                loop {
                    let next_cmd = if let Some(deadline) = retry_deadline {
                        let wait = deadline.saturating_duration_since(Instant::now());
                        match cmd_rx.recv_timeout(wait) {
                            Ok(c) => Some(c),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match cmd_rx.recv() {
                            Ok(c) => Some(c),
                            Err(_) => break,
                        }
                    };

                    if let Some(mut cmd) = next_cmd {
                        // Coalesce bursty Start/Stop commands so rapid device switches never pile up
                        while let Ok(newer) = cmd_rx.try_recv() {
                            match (&cmd, &newer) {
                                (AudioCommand::Start { reply, .. }, AudioCommand::Start { .. })
                                | (AudioCommand::Start { reply, .. }, AudioCommand::Stop { .. }) => {
                                    if let Some(tx) = reply {
                                        let _ = tx.send(Ok(()));
                                    }
                                    cmd = newer;
                                }
                                (AudioCommand::Stop { reply }, AudioCommand::Stop { .. })
                                | (AudioCommand::Stop { reply }, AudioCommand::Start { .. }) => {
                                    if let Some(tx) = reply {
                                        let _ = tx.send(());
                                    }
                                    cmd = newer;
                                }
                                (_, AudioCommand::WorkerFailed { .. }) => {
                                    // Drop stale worker failure when a newer explicit command is already queued
                                }
                                (AudioCommand::WorkerFailed { .. }, _) => {
                                    cmd = newer;
                                }
                            }
                        }

                        match cmd {
                            AudioCommand::Stop { reply } => {
                                generation = generation.wrapping_add(1);
                                retry_deadline = None;
                                retry_attempts = 0;
                                last_cfg = None;
                                drop(session.take());
                                t_meters.reset();
                                if let Ok(mut st) = t_status.lock() {
                                    st.running = false;
                                    st.recorder = None;
                                    st.speaker_mode = false;
                                    st.recovering = false;
                                    st.raw_mode = false;
                                    st.exclusive_active = false;
                                    st.bgm_active = false;
                                    st.active_bgm.clear();
                                    st.last_error.clear();
                                }
                                if let Some(tx) = reply {
                                    let _ = tx.send(());
                                }
                            }
                            AudioCommand::Start { cfg, reply } => {
                                generation = generation.wrapping_add(1);
                                retry_deadline = None;
                                retry_attempts = 0;
                                last_cfg = Some(cfg.clone());
                                let res = start_now(
                                    &cfg,
                                    generation,
                                    &mut session,
                                    &mut last_output_name,
                                    false,
                                );
                                if let Some(tx) = reply {
                                    let _ = tx.send(res);
                                }
                            }
                            AudioCommand::WorkerFailed {
                                generation: fail_gen,
                                source,
                                reason,
                            } => {
                                if fail_gen != generation || last_cfg.is_none() {
                                    continue;
                                }
                                generation = generation.wrapping_add(1);
                                drop(session.take());
                                t_meters.reset();
                                retry_attempts = 0;
                                if last_cfg.as_ref().is_some_and(|cfg| cfg.speaker_mode) {
                                    // Do not send live audio to a fallback output after an HDMI disconnect.
                                    last_cfg = None;
                                    retry_deadline = None;
                                    t_params.monitor_enabled.store(false, Ordering::Release);
                                    if let Ok(mut st) = t_status.lock() {
                                        *st = EngineStatus {
                                            speaker_mode: true,
                                            last_error: format!("{source}异常（{reason}），外放已停止，请重新选择设备"),
                                            ..Default::default()
                                        };
                                    }
                                    continue;
                                }
                                retry_deadline = Some(Instant::now() + Duration::from_millis(300));
                                if let Ok(mut st) = t_status.lock() {
                                    st.running = false;
                                    st.recovering = true;
                                    st.exclusive_active = false;
                                    st.bgm_active = false;
                                    st.last_error = format!("{source}异常（{reason}），正在自动重连…");
                                }
                            }
                        }
                    } else {
                        // Backoff recovery timer fired
                        retry_deadline = None;
                        if let Some(cfg) = last_cfg.clone() {
                            retry_attempts += 1;
                            generation = generation.wrapping_add(1);
                            if start_now(
                                &cfg,
                                generation,
                                &mut session,
                                &mut last_output_name,
                                true,
                            )
                            .is_err()
                            {
                                if retry_attempts < 6 {
                                    let backoff_ms = match retry_attempts {
                                        1 => 500,
                                        2 => 1000,
                                        3 => 1500,
                                        _ => 2000,
                                    };
                                    retry_deadline =
                                        Some(Instant::now() + Duration::from_millis(backoff_ms));
                                    if let Ok(mut st) = t_status.lock() {
                                        st.recovering = true;
                                    }
                                } else if let Ok(mut st) = t_status.lock() {
                                    st.recovering = false;
                                    st.last_error =
                                        "音频设备连接中断，请检查耳机/耳麦后点「刷新」重连"
                                            .to_string();
                                }
                            } else {
                                retry_attempts = 0;
                            }
                        }
                    }
                }
            })
            .expect("failed to spawn audio supervisor thread");

        Self {
            params,
            meters,
            status,
            cmd_tx,
        }
    }

    pub fn list_devices() -> Vec<AudioDeviceInfo> {
        win_wasapi::list_devices()
    }

    pub fn update_params(&self, params: &VocalParams) {
        self.params.store(params);
    }

    pub fn trigger_test_tone(&self) {
        self.meters
            .test_tone_samples
            .store(16_800, Ordering::Relaxed);
    }

    /// Non-blocking start (never freezes UI/tray thread); waits up to `timeout` when called from async commands.
    pub fn start_with_timeout(
        &self,
        preferred_input: Option<&str>,
        preferred_output: Option<&str>,
        preferred_bgm: Option<&str>,
        exclusive_mode: bool,
        timeout: Duration,
    ) -> Result<(), String> {
        self.start_route(preferred_input, preferred_output, preferred_bgm, exclusive_mode, false, timeout)
    }

    pub fn set_speaker_percent(&self, level: u32) {
        self.meters.speaker_percent.store(level.min(100), Ordering::Relaxed);
    }

    pub fn start_route(
        &self,
        preferred_input: Option<&str>,
        preferred_output: Option<&str>,
        preferred_bgm: Option<&str>,
        exclusive_mode: bool,
        speaker_mode: bool,
        timeout: Duration,
    ) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let _ = self.cmd_tx.send(AudioCommand::Start {
            cfg: StartConfig {
                speaker_mode,
                input: preferred_input.map(|s| s.to_string()),
                output: preferred_output.map(|s| s.to_string()),
                bgm: preferred_bgm.map(|s| s.to_string()),
                exclusive_mode,
            },
            reply: Some(tx),
        });
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => Err("音频设备初始化超时，正在后台重试".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("音频控制线程已停止".into()),
        }
    }

    pub fn start_fire_and_forget(
        &self,
        preferred_input: Option<&str>,
        preferred_output: Option<&str>,
        preferred_bgm: Option<&str>,
        exclusive_mode: bool,
    ) {
        let _ = self.cmd_tx.send(AudioCommand::Start {
            cfg: StartConfig {
                speaker_mode: false,
                input: preferred_input.map(|s| s.to_string()),
                output: preferred_output.map(|s| s.to_string()),
                bgm: preferred_bgm.map(|s| s.to_string()),
                exclusive_mode,
            },
            reply: None,
        });
    }

    pub fn stop_async(&self) {
        let _ = self.cmd_tx.send(AudioCommand::Stop { reply: None });
    }

    pub fn stop_sync(&self) {
        let (tx, rx) = mpsc::channel();
        let _ = self.cmd_tx.send(AudioCommand::Stop { reply: Some(tx) });
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }

    pub fn set_recording(&self, enabled: bool) -> Result<String,String> {
        let st = self.status.lock().unwrap().clone();
        if enabled {
            if !st.running || !st.bgm_active {
                return Err("请先开启伴奏桥接，再录制人声和伴奏".into());
            }
            if !self.params.monitor_enabled.load(Ordering::Relaxed) {
                return Err("请先开启耳返或外放人声".into());
            }
        }
        let recorder = st.recorder.ok_or("录音设备未就绪")?;
        recorder.set(enabled.then_some(st.output_rate))
    }

    pub fn telemetry(&self) -> AudioTelemetry {
        let st = self.status.lock().unwrap().clone();
        let (recording, recorded, recording_failed) = st.recorder.as_ref()
            .map(|r| r.status()).unwrap_or_default();
        AudioTelemetry {
            recording,
            recording_sec: recorded / u64::from(st.output_rate.max(1)),
            recording_failed,
            online: st.running,
            speaker_mode: st.speaker_mode,
            feedback_limited: self.meters.feedback_limited.load(Ordering::Relaxed),
            speaker_percent: self.meters.speaker_percent.load(Ordering::Relaxed),
            recovering: st.recovering,
            monitor_enabled: st.running && self.params.monitor_enabled.load(Ordering::Relaxed),
            latency_ms: if st.running && self.params.monitor_enabled.load(Ordering::Relaxed) {
                self.meters.live_latency()
            } else { None },
            vocal_peak_db: f32::from_bits(self.meters.vocal_peak_db.load(Ordering::Relaxed)),
            output_format: if st.running { st.output_format.into() } else { String::new() },
            bgm_format: if st.bgm_active {
                format_label(self.meters.bgm_format.load(Ordering::Relaxed)).into()
            } else { String::new() },
            output_rate: if st.running { st.output_rate } else { 0 },
            output_period: if st.running { st.output_period } else { 0 },
            denoise_delay_ms: self.meters.denoise_delay_us.load(Ordering::Relaxed) as f32 / 1000.0,
            mic_queue_ms: self.meters.mic_queue_us.load(Ordering::Relaxed) as f32 / 1000.0,
            dropped_frames: self.meters.dropped_frames.load(Ordering::Relaxed),
            raw_mode: st.raw_mode,
            exclusive_active: st.exclusive_active,
            bgm_active: st.bgm_active,
            xruns: self.meters.xruns.load(Ordering::Relaxed),
            input_rms_db: f32::from_bits(self.meters.in_rms_db.load(Ordering::Relaxed)),
            input_treble_db: f32::from_bits(self.meters.in_treble_db.load(Ordering::Relaxed)),
            input_peak_db: f32::from_bits(self.meters.in_peak_db.load(Ordering::Relaxed)),
            vocal_rms_db: f32::from_bits(self.meters.vocal_rms_db.load(Ordering::Relaxed)),
            output_rms_db: f32::from_bits(self.meters.out_rms_db.load(Ordering::Relaxed)),
            output_peak_db: f32::from_bits(self.meters.out_peak_db.load(Ordering::Relaxed)),
            clipping: self.meters.is_clipping(),
            error: st.last_error,
            active_input: st.active_input,
            active_output: st.active_output,
            active_bgm: st.active_bgm,
        }
    }
}

fn format_label(bits: u32) -> &'static str {
    match bits {
        16 => "16 bit",
        24 => "24 bit",
        32 => "32 bit",
        0 => "—",
        _ => "Float32",
    }
}

#[inline]
fn soft_mix_clip(x: f32) -> f32 {
    if x.abs() <= 0.88 {
        x
    } else {
        let sign = x.signum();
        let excess = (x.abs() - 0.88) / 0.12;
        sign * (0.88 + 0.10 * excess.tanh())
    }
}

#[cfg(windows)]
mod win_wasapi {
    use super::*;
    use windows::core::w;
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, eRender, AudioCategory_Media, AudioClientProperties,
        IAudioCaptureClient, IAudioClient3, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED,
        AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMOPTIONS_RAW, DEVICE_STATE_ACTIVE,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::System::Threading::{
        AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
        WaitForSingleObject,
    };

    const KSDATAFORMAT_SUBTYPE_PCM: windows::core::GUID =
        windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: windows::core::GUID =
        windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    /// RAII COM apartment guard — ensures CoUninitialize runs strictly AFTER all COM interfaces drop.
    struct ComGuard(bool);
    impl ComGuard {
        unsafe fn init() -> Self {
            Self(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok())
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// RAII Win32 Event handle guard — prevents handle leaks on every early return.
    struct EventGuard(HANDLE);
    impl EventGuard {
        unsafe fn create() -> Result<Self, String> {
            CreateEventW(None, false, false, None)
                .map(Self)
                .map_err(|e| format!("创建音频事件句柄失败: {e}"))
        }
        #[inline]
        fn raw(&self) -> HANDLE {
            self.0
        }
    }
    impl Drop for EventGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// RAII MMCSS "Pro Audio" thread boost guard.
    struct MmcssGuard(Option<HANDLE>);
    impl MmcssGuard {
        unsafe fn enter() -> Self {
            let mut idx = 0u32;
            Self(AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut idx).ok())
        }
    }
    impl Drop for MmcssGuard {
        fn drop(&mut self) {
            if let Some(h) = self.0 {
                unsafe {
                    let _ = AvRevertMmThreadCharacteristics(h);
                }
            }
        }
    }

    pub struct StartedDuplex {
        pub session: RunningSession,
        pub input_name: String,
        pub output_name: String,
        pub bgm_name: String,
        pub output_format: &'static str,
        pub output_rate: u32,
        pub output_period: u32,
        pub raw_mode: bool,
        pub exclusive_active: bool,
        pub bgm_active: bool,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SampleKind {
        F32,
        I16,
        Packed24,
        I32 { valid_bits: u16 },
    }

    impl SampleKind {
        #[inline]
        fn format_code(self) -> u32 {
            match self {
                Self::F32 => 0x10020,
                Self::I16 => 16,
                Self::Packed24 => 24,
                Self::I32 { valid_bits } => valid_bits as u32,
            }
        }

        fn bytes(self) -> usize {
            match self {
                SampleKind::F32 | SampleKind::I32 { .. } => 4,
                SampleKind::I16 => 2,
                SampleKind::Packed24 => 3,
            }
        }
    }

    #[derive(Clone, Copy)]
    enum Role {
        Microphone,
        Backing,
        Output,
    }

    impl Role {
        fn formats(self) -> [(u16, u16, bool); 5] {
            let s16 = (16, 16, false);
            let packed = (24, 24, false);
            let aligned = (32, 24, false);
            let s32 = (32, 32, false);
            let float = (32, 32, true);
            match self {
                Self::Microphone => [s16, aligned, packed, s32, float],
                Self::Backing => [packed, aligned, s16, s32, float],
                Self::Output => [aligned, packed, s16, s32, float],
            }
        }
    }

    fn stream_format(
        sr: u32, ch: u16, mask: u32, container_bits: u16, valid_bits: u16, is_float: bool,
    ) -> WAVEFORMATEXTENSIBLE {
        let block_align = ch * (container_bits / 8);
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: ch,
                nSamplesPerSec: sr,
                nAvgBytesPerSec: sr * block_align as u32,
                nBlockAlign: block_align,
                wBitsPerSample: container_bits,
                cbSize: 22,
            },
            Samples: windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: valid_bits,
            },
            dwChannelMask: mask,
            SubFormat: if is_float {
                KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            } else {
                KSDATAFORMAT_SUBTYPE_PCM
            },
        }
    }

    // Signed little-endian PCM. In a 32-bit container, valid bits are left-aligned.
    #[inline]
    fn unpack24(src: &[u8]) -> f32 {
        i32::from_le_bytes([0, src[0], src[1], src[2]]) as f32 / 2_147_483_648.0
    }

    #[inline]
    fn encode32(x: f32, valid_bits: u16) -> i32 {
        if valid_bits == 24 {
            ((x * 8_388_608.).round().clamp(-8_388_608., 8_388_607.) as i32) << 8
        } else {
            (x * 2_147_483_648.).round() as i32
        }
    }

    #[inline]
    fn pack24(dst: &mut [u8], x: f32) {
        dst[..3].copy_from_slice(&encode32(x, 24).to_le_bytes()[1..]);
    }

    #[test]
    fn packed_and_aligned_pcm24_preserve_both_channels_and_low_bits() {
        assert_eq!(Role::Microphone.formats()[0], (16, 16, false));
        assert_eq!(Role::Output.formats()[0], (32, 24, false));
        assert_eq!(Role::Backing.formats()[0], (24, 24, false));
        assert_eq!(SampleKind::Packed24.bytes(), 3);
        assert_eq!(SampleKind::I32 { valid_bits: 24 }.bytes(), 4);
        for x in [-8_388_608, -7_777_777, -1, 0, 1, 42, 7_777_777, 8_388_607] {
            let f = x as f32 / 8_388_608.;
            let mut pair = [0u8; 6];
            pack24(&mut pair, f);
            pack24(&mut pair[3..], -0.5);
            assert_eq!(unpack24(&pair), f);
            assert_eq!(unpack24(&pair[3..]), -0.5);
            assert_eq!(encode32(f,24), x << 8);
        }
        assert_eq!(encode32(1.0,24), 0x7fffff00);
        assert_eq!(encode32(-1.1,24), i32::MIN);
        assert_eq!(encode32(1.1,32), i32::MAX);
    }

    #[derive(Clone, Copy)]
    struct MixInfo {
        sample_rate: u32,
        channels: usize,
        kind: SampleKind,
    }

    unsafe fn get_device_name(dev: &IMMDevice) -> String {
        if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
            if let Ok(pv) = store.GetValue(&PKEY_Device_FriendlyName) {
                let s = pv.to_string();
                if !s.trim().is_empty() {
                    return s;
                }
            }
        }
        "未知音频设备".to_string()
    }

    unsafe fn get_device_id(dev: &IMMDevice) -> Option<String> {
        dev.GetId().ok().map(|p| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        })
    }

    /// Strictly validates WAVEFORMATEX / WAVEFORMATEXTENSIBLE to eliminate any unsafe slice overrun.
    unsafe fn parse_mix_format(fmt_ptr: *const WAVEFORMATEX) -> Result<MixInfo, String> {
        if fmt_ptr.is_null() {
            return Err("音频格式指针为空".to_string());
        }
        let base = *fmt_ptr;
        let channels = base.nChannels as usize;
        let sample_rate = base.nSamplesPerSec;
        if channels == 0 || channels > 32 || sample_rate < 8000 || sample_rate > 384_000 {
            return Err(format!("不支持的通道/采样率: {channels}ch @ {sample_rate}Hz"));
        }

        let format_tag = base.wFormatTag;
        let bits_per_sample = base.wBitsPerSample;
        let block_align = base.nBlockAlign;
        let cb_size = base.cbSize;

        let (is_float, is_pcm, valid_bits) = if format_tag == WAVE_FORMAT_IEEE_FLOAT as u16 {
            (true, false, bits_per_sample)
        } else if format_tag == WAVE_FORMAT_PCM as u16 {
            (false, true, bits_per_sample)
        } else if format_tag == WAVE_FORMAT_EXTENSIBLE as u16 && cb_size >= 22 {
            let ext = *(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
            let sub = std::ptr::addr_of!(ext.SubFormat).read_unaligned();
            let vb = std::ptr::addr_of!(ext.Samples.wValidBitsPerSample).read_unaligned();
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                (true, false, vb)
            } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
                (false, true, vb)
            } else {
                return Err("不支持的扩展音频编码格式".to_string());
            }
        } else {
            return Err(format!("不支持的音频格式标签: {format_tag}"));
        };

        let kind = if is_float && bits_per_sample == 32 {
            SampleKind::F32
        } else if is_pcm && bits_per_sample == 16 {
            SampleKind::I16
        } else if is_pcm && bits_per_sample == 24 && valid_bits == 24 {
            SampleKind::Packed24
        } else if is_pcm && bits_per_sample == 32 {
            SampleKind::I32 {
                valid_bits: if valid_bits == 24 { 24 } else { 32 },
            }
        } else {
            return Err(format!(
                "不支持的采样位深: {bits_per_sample} bit (float={is_float})"
            ));
        };

        let expected_align = channels * kind.bytes();
        if block_align as usize != expected_align {
            return Err(format!(
                "音频帧对齐不匹配: nBlockAlign={block_align} != {expected_align}"
            ));
        }

        Ok(MixInfo {
            sample_rate,
            channels,
            kind,
        })
    }

    pub fn list_devices() -> Vec<AudioDeviceInfo> {
        let mut out = Vec::new();
        unsafe {
            let _com = ComGuard::init();
            if let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            {
                for (flow, is_input) in [(eCapture, true), (eRender, false)] {
                    let def_id = enumerator
                        .GetDefaultAudioEndpoint(flow, eConsole)
                        .ok()
                        .and_then(|d| get_device_id(&d));
                    if let Ok(coll) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
                        let count = coll.GetCount().unwrap_or(0);
                        for i in 0..count {
                            if let Ok(dev) = coll.Item(i) {
                                let name = get_device_name(&dev);
                                let id = get_device_id(&dev);
                                let is_default = def_id.is_some() && id == def_id;
                                out.push(AudioDeviceInfo {
                                    name,
                                    is_default,
                                    is_input,
                                });
                            }
                        }
                    }
                }
            }
        }
        out
    }

    #[inline]
    fn is_virtual_cable_name(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower.contains("cable output")
            || lower.contains("vb-audio")
            || lower.contains("virtual cable")
    }

    fn validate_output(
        requested: Option<&str>,
        actual: &str,
        speaker: bool,
    ) -> Result<(), String> {
        // A saved headphone may have been unplugged while using an HDMI speaker.
        // Never push the normal, unattenuated mix to a substitute device.
        if requested.is_some_and(|name| name != actual)
            || (speaker && (requested.is_none() || is_virtual_cable_name(actual)))
        {
            return Err("所选输出设备不可用，请刷新设备后重新选择".into());
        }
        Ok(())
    }

    #[test]
    fn rejects_wrong_output_in_both_directions() {
        assert!(validate_output(Some("HISENSE"), "HISENSE", true).is_ok());
        assert!(validate_output(Some("HISENSE"), "Headphones", true).is_err());
        assert!(validate_output(Some("Headphones"), "HISENSE", false).is_err());
        assert!(validate_output(None, "Speakers", true).is_err());
        assert!(validate_output(Some("VB-Audio"), "VB-Audio", true).is_err());
        assert!(validate_output(None, "Headphones", false).is_ok());
    }

    #[test]
    #[ignore = "read-only WASAPI capability check on the current machine"]
    fn inspect_audio_routes() {
        unsafe {
            let _com = ComGuard::init();
            let e: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            for flow in [eCapture, eRender] {
                let default = e.GetDefaultAudioEndpoint(flow, eConsole).ok().and_then(|d| get_device_id(&d));
                let devices = e.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE).unwrap();
                for i in 0..devices.GetCount().unwrap() {
                    let dev = devices.Item(i).unwrap();
                    let name = get_device_name(&dev);
                    let client: IAudioClient3 = dev.Activate(CLSCTX_ALL, None).unwrap();
                    let fmt = client.GetMixFormat().unwrap();
                    let sr = (*fmt).nSamplesPerSec;
                    let ch = (*fmt).nChannels;
                    CoTaskMemFree(Some(fmt.cast()));
                    let mut period = 0;
                    client.GetDevicePeriod(None, Some(&mut period)).unwrap();
                    let role = if flow == eRender {
                        Role::Output
                    } else if is_virtual_cable_name(&name) {
                        Role::Backing
                    } else {
                        Role::Microphone
                    };
                    let supported: Vec<_> = role.formats().into_iter().filter(|&(bits, valid, float)| {
                        let fmt = stream_format(sr, 2, 3, bits, valid, float);
                        client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &fmt.Format, None).0 == 0
                    }).collect();
                    eprintln!("{name} default={} mix={sr}/{ch}ch min={}ms stereo_exclusive={supported:?}",
                        get_device_id(&dev) == default, period as f64 / 10000.0);
                }
            }
        }
    }

    unsafe fn find_endpoint(
        enumerator: &IMMDeviceEnumerator,
        flow: windows::Win32::Media::Audio::EDataFlow,
        preferred_name: Option<&str>,
    ) -> Result<(IMMDevice, String, String), String> {
        if let Some(wanted) = preferred_name {
            if let Ok(coll) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
                let count = coll.GetCount().unwrap_or(0);
                for i in 0..count {
                    if let Ok(dev) = coll.Item(i) {
                        let name = get_device_name(&dev);
                        if name == wanted {
                            let id = get_device_id(&dev).unwrap_or_default();
                            return Ok((dev, name, id));
                        }
                    }
                }
            }
        }
        let dev = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .map_err(|e| format!("未找到默认音频设备: {e}"))?;
        let name = get_device_name(&dev);
        let id = get_device_id(&dev).unwrap_or_default();
        Ok((dev, name, id))
    }

    /// Selects a physical vocal microphone — NEVER hijacks VB-Audio Virtual Cable (`CABLE Output`)
    /// when the 3.5mm headset is unplugged!
    unsafe fn find_physical_mic_endpoint(
        enumerator: &IMMDeviceEnumerator,
        preferred_name: Option<&str>,
    ) -> Result<(IMMDevice, String, String), String> {
        if let Some(wanted) = preferred_name.filter(|s| !s.trim().is_empty()) {
            if !is_virtual_cable_name(wanted) {
                if let Ok(coll) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) {
                    let count = coll.GetCount().unwrap_or(0);
                    for i in 0..count {
                        if let Ok(dev) = coll.Item(i) {
                            let name = get_device_name(&dev);
                            if name == wanted {
                                let id = get_device_id(&dev).unwrap_or_default();
                                return Ok((dev, name, id));
                            }
                        }
                    }
                }
            }
        }
        if let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) {
            let name = get_device_name(&dev);
            if !is_virtual_cable_name(&name) {
                let id = get_device_id(&dev).unwrap_or_default();
                return Ok((dev, name, id));
            }
        }
        if let Ok(coll) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) {
            let count = coll.GetCount().unwrap_or(0);
            for i in 0..count {
                if let Ok(dev) = coll.Item(i) {
                    let name = get_device_name(&dev);
                    if !is_virtual_cable_name(&name) {
                        let id = get_device_id(&dev).unwrap_or_default();
                        return Ok((dev, name, id));
                    }
                }
            }
        }
        Err("未检测到物理麦克风，请先插入 3.5mm 有线耳麦（已自动排除 VB-Cable 虚拟伴奏通道）".to_string())
    }

    unsafe fn find_bgm_endpoint(
        enumerator: &IMMDeviceEnumerator,
        preferred_bgm: Option<&str>,
        exclude_mic_id: &str,
    ) -> Option<(String, String)> {
        let coll = enumerator
            .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
            .ok()?;
        let count = coll.GetCount().unwrap_or(0);

        if let Some(wanted) = preferred_bgm.filter(|s| !s.trim().is_empty()) {
            for i in 0..count {
                if let Ok(dev) = coll.Item(i) {
                    let name = get_device_name(&dev);
                    let id = get_device_id(&dev).unwrap_or_default();
                    if name == wanted && id != exclude_mic_id {
                        return Some((name, id));
                    }
                }
            }
        }

        for i in 0..count {
            if let Ok(dev) = coll.Item(i) {
                let name = get_device_name(&dev);
                let id = get_device_id(&dev).unwrap_or_default();
                if id != exclude_mic_id && is_virtual_cable_name(&name) {
                    return Some((name, id));
                }
            }
        }
        None
    }

    // At a render wake, keep enough input to reach the next complete capture
    // packet plus the scheduling reserve. Never count a late packet twice.
    fn mic_prime_frames(need: usize, packet: usize, reserve: usize, rate: u32, age_us: u64) -> usize {
        let elapsed = (age_us * rate as u64 / 1_000_000) as usize;
        need + packet.saturating_sub(elapsed) + reserve
    }

    #[test]
    fn mic_priming_covers_every_phase_of_160_in_144_out() {
        for phase in 0..160 {
            let age_us = (phase * 1_000_000u64).div_ceil(48_000);
            let mut fill = mic_prime_frames(144, 160, 64, 48_000, age_us);
            let mut age = phase as usize;
            for _ in 0..10 {
                fill -= 144;
                assert!((64..=224).contains(&fill));
                age += 144;
                if age >= 160 {
                    age -= 160;
                    fill += 160;
                }
            }
        }
        assert_eq!(mic_prime_frames(144, 160, 64, 48_000, 4000), 208);
    }

    /// Opens an `IAudioClient3` in ultra-low-latency WASAPI Exclusive mode (~3.33ms on ALC245).
    /// Prefer native 24-bit audio on output and backing. Keep the mic's 16-bit fast path.
    unsafe fn open_exclusive_client(
        dev: &IMMDevice,
        role: Role,
    ) -> Result<(IAudioClient3, MixInfo, u32, u32, bool, EventGuard), String> {
        let probe: IAudioClient3 = dev
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("激活独占音频客户端失败: {e}"))?;
        let fmt_ptr = probe
            .GetMixFormat()
            .map_err(|e| format!("获取设备音频格式失败: {e}"))?;
        let mix_info = parse_mix_format(fmt_ptr);
        let mut def_p = 0i64;
        let mut min_p = 0i64;
        let _ = probe.GetDevicePeriod(Some(&mut def_p), Some(&mut min_p));
        CoTaskMemFree(Some(fmt_ptr as *const _));
        drop(probe);
        let mix_info = mix_info?;

        let sr = mix_info.sample_rate;
        let ch_list: Vec<u16> = if mix_info.channels == 2 {
            vec![2]
        } else {
            vec![mix_info.channels as u16, 2, 1]
        };
        let bit_list = role.formats();
        let period_candidates = [min_p.max(20_000), def_p.max(100_000)];

        // Rank by period first. A driver alignment request may cost more
        // than a different format, or even more than the default period.
        use std::cmp::Reverse;
        let mut candidates = std::collections::BinaryHeap::new();
        for p in period_candidates {
            for rank in 0..bit_list.len() {
                for index in 0..ch_list.len() {
                    candidates.push(Reverse((p, rank, index, false)));
                }
            }
        }
        while let Some(Reverse((p100, rank, index, retry))) = candidates.pop() {
            let ch = ch_list[index];
            let (container_bits, valid_bits, is_float) = bit_list[rank];
            let mask: u32 = match ch {
                1 => 0x4,
                2 => 0x3,
                4 => 0x33,
                _ => u32::MAX >> (32 - ch as u32),
            };
            let wfex = stream_format(sr, ch, mask, container_bits, valid_bits, is_float);
            let client: IAudioClient3 = dev
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("激活独占音频客户端失败: {e}"))?;
            let res = client.Initialize(
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                p100,
                p100,
                &wfex.Format,
                None,
            );
            if let Err(e) = &res {
                if retry || e.code() != AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                    continue;
                }
            }
            let buf_frames = client.GetBufferSize().unwrap_or(0);
            if buf_frames == 0 {
                continue;
            }
            let actual = (10_000_000 * buf_frames as i64 + sr as i64 / 2) / sr as i64;
            let requested = (p100 * sr as i64 + 5_000_000) / 10_000_000;
            if res.is_err() || (!retry && buf_frames as i64 > requested) {
                candidates.push(Reverse((actual, rank, index, true)));
                continue;
            }
            let event = EventGuard::create()?;
            if client.SetEventHandle(event.raw()).is_err() {
                continue;
            }
            let kind = if is_float {
                SampleKind::F32
            } else if container_bits == 16 {
                SampleKind::I16
            } else if container_bits == 24 {
                SampleKind::Packed24
            } else {
                SampleKind::I32 { valid_bits }
            };
            let info = MixInfo { sample_rate: sr, channels: ch as usize, kind };
            return Ok((client, info, buf_frames, buf_frames, true, event));
        }
        Err("设备不支持独占模式或正被其他程序占用".to_string())
    }

    /// Initializes a fresh `IAudioClient3` in ultra-low-latency shared mode (never reuses a failed client).
    unsafe fn open_low_latency_client(
        dev: &IMMDevice,
        request_raw: bool,
    ) -> Result<(IAudioClient3, MixInfo, u32, u32, bool, EventGuard), String> {
        let try_open = |raw: bool, use_min_period: bool| -> Result<(IAudioClient3, MixInfo, u32, u32, bool, EventGuard), String> {
            let client: IAudioClient3 = dev
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("激活 WASAPI 客户端失败: {e}"))?;

            let mut raw_enabled = false;
            if raw {
                let props = AudioClientProperties {
                    cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
                    bIsOffload: false.into(),
                    eCategory: AudioCategory_Media,
                    Options: AUDCLNT_STREAMOPTIONS_RAW,
                };
                if client.SetClientProperties(&props).is_ok() {
                    raw_enabled = true;
                }
            }

            let fmt_ptr = client
                .GetMixFormat()
                .map_err(|e| format!("获取设备音频格式失败: {e}"))?;
            let info_res = parse_mix_format(fmt_ptr);

            let mut def_p = 0u32;
            let mut fund_p = 0u32;
            let mut min_p = 0u32;
            let mut max_p = 0u32;
            let got_period = client
                .GetSharedModeEnginePeriod(fmt_ptr, &mut def_p, &mut fund_p, &mut min_p, &mut max_p)
                .is_ok();

            let info = match info_res {
                Ok(i) => i,
                Err(e) => {
                    CoTaskMemFree(Some(fmt_ptr as *const _));
                    return Err(e);
                }
            };

            let negotiated_period = if use_min_period && got_period && min_p > 0 {
                client
                    .InitializeSharedAudioStream(
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        min_p,
                        fmt_ptr,
                        None,
                    )
                    .map_err(|e| {
                        CoTaskMemFree(Some(fmt_ptr as *const _));
                        format!("InitializeSharedAudioStream 失败: {e}")
                    })?;
                min_p
            } else {
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        0,
                        0,
                        fmt_ptr,
                        None,
                    )
                    .map_err(|e| {
                        CoTaskMemFree(Some(fmt_ptr as *const _));
                        format!("初始化 WASAPI 共享流失败: {e}")
                    })?;
                def_p.max(128)
            };
            CoTaskMemFree(Some(fmt_ptr as *const _));

            let buffer_frames = client
                .GetBufferSize()
                .map_err(|e| format!("读取缓冲区大小失败: {e}"))?;
            let event = EventGuard::create()?;
            client
                .SetEventHandle(event.raw())
                .map_err(|e| format!("绑定音频事件失败: {e}"))?;

            Ok((client, info, negotiated_period, buffer_frames, raw_enabled, event))
        };

        // Clean fresh-client fallback chain: RAW+min_period -> RAW+default -> non-RAW+default
        if request_raw {
            if let Ok(ok) = try_open(true, true) {
                return Ok(ok);
            }
            if let Ok(ok) = try_open(true, false) {
                return Ok(ok);
            }
        }
        try_open(false, true).or_else(|_| try_open(false, false))
    }

    #[inline]
    fn is_fatal_wasapi_err(e: &windows::core::Error) -> bool {
        e.code() == AUDCLNT_E_DEVICE_INVALIDATED
    }

    pub fn start_duplex(
        preferred_input: Option<&str>,
        preferred_output: Option<&str>,
        preferred_bgm: Option<&str>,
        exclusive_mode: bool,
        speaker_mode: bool,
        generation: u64,
        supervisor_tx: mpsc::Sender<AudioCommand>,
        params: Arc<AtomicVocalParams>,
        meters: Arc<AtomicMeters>,
    ) -> Result<StartedDuplex, String> {
        let (in_name, in_id, out_name, out_id, bgm_target) = unsafe {
            let _com = ComGuard::init();
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("创建音频设备枚举器失败: {e}"))?;
            let (_, in_n, in_i) = find_physical_mic_endpoint(&enumerator, preferred_input)?;
            let (_, out_n, out_i) = find_endpoint(&enumerator, eRender, preferred_output)?;
            validate_output(preferred_output, &out_n, speaker_mode)?;
            let bgm = if exclusive_mode {
                find_bgm_endpoint(&enumerator, preferred_bgm, &in_i)
            } else {
                None
            };
            if speaker_mode {
                if preferred_input.is_some_and(|name| name != in_n) {
                    return Err("指定的耳麦已断开，已取消外放".into());
                }
                if !bgm.as_ref().is_some_and(|(name, _)| is_virtual_cable_name(name)) {
                    return Err("外放需要 VB-Cable 伴奏通道，请检查伴奏设置".into());
                }
            }
            (in_n, in_i, out_n, out_i, bgm)
        };

        let (recorder, mut record_tap) = crate::recording::channel()
            .map_err(|e| format!("无法初始化录音线程，{e}"))?;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let bgm_stop_flag = Arc::new(AtomicBool::new(false));
        let mic_rb = HeapRb::<MicFrame>::new(8192);
        let (mic_prod, mut mic_cons) = mic_rb.split();
        // Publish whole capture packets so a render wake cannot see half a packet.
        let mut mic_prod = mic_prod.freeze();

        // Atomic stereo pair ringbuffer eliminates any possibility of L/R half-frame channel swap
        let bgm_rb = HeapRb::<[f32; 2]>::new(16_384);
        let (mut bgm_prod, mut bgm_cons) = bgm_rb.split();

        // 1. Vocal Capture Thread (prefers 3.33ms Exclusive; falls back to Shared RAW)
        let (cap_tx, cap_rx) = mpsc::channel::<Result<(u32, u32, bool, bool), String>>();
        let cap_stop = Arc::clone(&stop_flag);
        let cap_meters = Arc::clone(&meters);
        let cap_sup = supervisor_tx.clone();
        let cap_id = in_id.clone();

        let capture_thread = std::thread::Builder::new()
            .name("lyra-wasapi-capture".into())
            .spawn(move || unsafe {
                let _com = ComGuard::init();
                let init_res: Result<_, String> = (|| {
                    let enumerator: IMMDeviceEnumerator =
                        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                            .map_err(|e| format!("Capture COM 失败: {e}"))?;
                    let wide: Vec<u16> = cap_id.encode_utf16().chain(std::iter::once(0)).collect();
                    let dev = enumerator
                        .GetDevice(windows::core::PCWSTR(wide.as_ptr()))
                        .map_err(|e| format!("打开麦克风设备失败: {e}"))?;

                    let (client, info, period, _buf, raw_ok, event, is_excl) =
                        if let Ok(ex) = open_exclusive_client(&dev, Role::Microphone) {
                            (ex.0, ex.1, ex.2, ex.3, ex.4, ex.5, true)
                        } else {
                            let sh = open_low_latency_client(&dev, true)?;
                            (sh.0, sh.1, sh.2, sh.3, sh.4, sh.5, false)
                        };
                    let capture: IAudioCaptureClient = client
                        .GetService()
                        .map_err(|e| format!("获取采集服务失败: {e}"))?;
                    client
                        .Start()
                        .map_err(|e| format!("启动麦克风流失败: {e}"))?;
                    Ok((client, capture, info, period, raw_ok, is_excl, event))
                })();

                let (client, capture, info, _period, _raw_ok, is_excl, event) = match init_res {
                    Ok(v) => {
                        let _ = cap_tx.send(Ok((v.2.sample_rate, v.3, v.4, v.5)));
                        v
                    }
                    Err(e) => {
                        let _ = cap_tx.send(Err(e));
                        return;
                    }
                };

                let _mmcss = MmcssGuard::enter();
                let mut consecutive_timeouts = 0u32;

                // A first difference provides a low-cost brightness proxy for calibration.
                let mut previous = 0.0f32;
                let treble_scale = info.sample_rate as f32 / 48000.;
                while !cap_stop.load(Ordering::Relaxed) {
                    let wait = WaitForSingleObject(event.raw(), 40);
                    if cap_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if wait == WAIT_FAILED {
                        let _ = cap_sup.send(AudioCommand::WorkerFailed {
                            generation,
                            source: "麦克风",
                            reason: "音频事件失效".into(),
                        });
                        break;
                    }
                    if wait != WAIT_OBJECT_0 {
                        consecutive_timeouts += 1;
                        if consecutive_timeouts >= 40 {
                            let _ = cap_sup.send(AudioCommand::WorkerFailed {
                                generation,
                                source: "麦克风",
                                reason: "麦克风流无响应".into(),
                            });
                            break;
                        }
                        continue;
                    }
                    consecutive_timeouts = 0;

                    loop {
                        if !is_excl {
                            match capture.GetNextPacketSize() {
                                Ok(0) => break,
                                Ok(_) => {}
                                Err(e) => {
                                    if is_fatal_wasapi_err(&e) {
                                        let _ = cap_sup.send(AudioCommand::WorkerFailed {
                                            generation,
                                            source: "麦克风",
                                            reason: "设备已断开或格式改变".into(),
                                        });
                                        cap_stop.store(true, Ordering::Relaxed);
                                    }
                                    break;
                                }
                            }
                        }
                        let mut data_ptr: *mut u8 = std::ptr::null_mut();
                        let mut frames = 0u32;
                        let mut flags = 0u32;
                        if let Err(e) =
                            capture.GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, None)
                        {
                            if is_fatal_wasapi_err(&e) {
                                let _ = cap_sup.send(AudioCommand::WorkerFailed {
                                    generation,
                                    source: "麦克风",
                                    reason: "设备已断开或格式改变".into(),
                                });
                                cap_stop.store(true, Ordering::Relaxed);
                            }
                            break;
                        }

                        let received_us = cap_meters.now_us();
                        if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                            cap_meters.xruns.fetch_add(1, Ordering::Relaxed);
                        }
                        let n_frames = frames as usize;
                        if n_frames > 0 {
                            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                                || data_ptr.is_null();
                            let mut sum_sq = 0.0f32;
                            let mut peak = 0.0f32;

                            let mut treble_sq = 0.0f32;
                            mic_prod.fetch();
                            let mut push_mic = |sample: f32| {
                                let high = (sample - previous) * treble_scale;
                                previous = sample;
                                treble_sq += high * high;
                                if mic_prod.try_push(MicFrame { sample, received_us }).is_err() {
                                    cap_meters.dropped_frames.fetch_add(1, Ordering::Relaxed);
                                }
                            };
                            if is_silent {
                                for _ in 0..n_frames {
                                    push_mic(0.0);
                                }
                            } else {
                                let ch = info.channels;
                                match info.kind {
                                    SampleKind::F32 => {
                                        let slice = std::slice::from_raw_parts(
                                            data_ptr as *const f32,
                                            n_frames * ch,
                                        );
                                        for f in 0..n_frames {
                                            let s = slice[f * ch];
                                            sum_sq += s * s;
                                            peak = peak.max(s.abs());
                                            push_mic(s);
                                        }
                                    }
                                    SampleKind::I16 => {
                                        let slice = std::slice::from_raw_parts(
                                            data_ptr as *const i16,
                                            n_frames * ch,
                                        );
                                        for f in 0..n_frames {
                                            let s = slice[f * ch] as f32 / 32768.0;
                                            sum_sq += s * s;
                                            peak = peak.max(s.abs());
                                            push_mic(s);
                                        }
                                    }
                                    SampleKind::Packed24 => {
                                        let bytes = std::slice::from_raw_parts(data_ptr, n_frames * ch * 3);
                                        for frame in bytes.chunks_exact(ch * 3) {
                                            let sample = unpack24(frame);
                                            sum_sq += sample * sample;
                                            peak = peak.max(sample.abs());
                                            push_mic(sample);
                                        }
                                    }
                                    SampleKind::I32 { .. } => {
                                        let slice = std::slice::from_raw_parts(
                                            data_ptr as *const i32,
                                            n_frames * ch,
                                        );
                                        for f in 0..n_frames {
                                            let s = (slice[f * ch] as f64 / 2_147_483_648.0) as f32;
                                            sum_sq += s * s;
                                            peak = peak.max(s.abs());
                                            push_mic(s);
                                        }
                                    }
                                }
                            }

                            mic_prod.commit();
                            let rms = (sum_sq / n_frames as f32).sqrt();
                            cap_meters.in_treble_db.store(
                                linear_to_db((treble_sq / n_frames as f32).sqrt()).to_bits(), Ordering::Relaxed);
                            cap_meters
                                .in_rms_db
                                .store(linear_to_db(rms).to_bits(), Ordering::Relaxed);
                            cap_meters
                                .in_peak_db
                                .store(linear_to_db(peak).to_bits(), Ordering::Relaxed);
                        }

                        let _ = capture.ReleaseBuffer(frames);
                        // Exclusive EVENTCALLBACK: read strictly ONE packet per wakeup!
                        if is_excl {
                            break;
                        }
                    }
                }

                let _ = client.Stop();
                drop(capture);
                drop(client);
                // _mmcss, event, _com drop cleanly in reverse order!
            })
            .map_err(|e| format!("启动采集线程失败: {e}"))?;

        let (in_rate, in_period, raw_ok, in_exclusive) = match cap_rx.recv() {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = capture_thread.join();
                return Err(e);
            }
            Err(_) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = capture_thread.join();
                return Err("采集线程初始化中断".to_string());
            }
        };

        // 2. Self-Healing BGM Bridge Thread (captures stereo QQ Music from VB-Cable)
        let mut bgm_thread: Option<JoinHandle<()>> = None;
        let mut bgm_active = false;
        let mut bgm_rate = in_rate;
        let mut bgm_period = 480u32;
        let mut bgm_name = String::new();

        if let Some((b_name, b_id)) = bgm_target {
            let (bgm_tx, bgm_rx) = mpsc::channel::<Result<(u32, u32), String>>();
            let b_meters = Arc::clone(&meters);
            let b_stop = Arc::clone(&stop_flag);
            let bgm_sup = supervisor_tx.clone();
            let b_own_stop = Arc::clone(&bgm_stop_flag);
            let h = std::thread::Builder::new()
                .name("lyra-bgm-bridge".into())
                .spawn(move || unsafe {
                    let _com = ComGuard::init();
                    let _mmcss = MmcssGuard::enter();
                    let mut initial_tx = Some(bgm_tx);

                    while !b_stop.load(Ordering::Relaxed) && !b_own_stop.load(Ordering::Relaxed) {
                        let open_res: Result<_, String> = (|| {
                            let enumerator: IMMDeviceEnumerator =
                                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                                    .map_err(|e| format!("BGM COM 失败: {e}"))?;
                            let wide: Vec<u16> =
                                b_id.encode_utf16().chain(std::iter::once(0)).collect();
                            let dev = enumerator
                                .GetDevice(windows::core::PCWSTR(wide.as_ptr()))
                                .map_err(|e| format!("打开伴奏通道失败: {e}"))?;
                            // In external mode Windows Listen would still play into the
                            // default headphones. Own the cable capture for this session.
                            let (client, info, period, _buf, _raw, event) = if speaker_mode {
                                open_exclusive_client(&dev, Role::Backing)?
                            } else {
                                open_low_latency_client(&dev, true)?
                            };
                            let capture: IAudioCaptureClient = client
                                .GetService()
                                .map_err(|e| format!("获取伴奏采集服务失败: {e}"))?;
                            client
                                .Start()
                                .map_err(|e| format!("启动伴奏通道失败: {e}"))?;
                            Ok((client, capture, info, period, event))
                        })();

                        let (client, capture, info, period, event) = match open_res {
                            Ok(v) => {
                                b_meters.bgm_format.store(v.2.kind.format_code(), Ordering::Relaxed);
                                if let Some(tx) = initial_tx.take() {
                                    let _ = tx.send(Ok((v.2.sample_rate, v.3)));
                                }
                                v
                            }
                            Err(e) => {
                                if let Some(tx) = initial_tx.take() {
                                    let _ = tx.send(Err(e));
                                    return;
                                }
                                // Self-healing reconnect backoff if VB-Cable temporarily invalidated
                                std::thread::sleep(Duration::from_millis(350));
                                continue;
                            }
                        };
                        let _ = period;

                        let mut need_reopen = false;
                        while !b_stop.load(Ordering::Relaxed)
                            && !b_own_stop.load(Ordering::Relaxed)
                            && !need_reopen
                        {
                            let wait = WaitForSingleObject(event.raw(), 50);
                            if b_stop.load(Ordering::Relaxed)
                                || b_own_stop.load(Ordering::Relaxed)
                            {
                                break;
                            }
                            if wait == WAIT_FAILED {
                                need_reopen = true;
                                break;
                            }
                            if wait != WAIT_OBJECT_0 {
                                continue;
                            }
                            loop {
                                if !speaker_mode {
                                    match capture.GetNextPacketSize() {
                                        Ok(0) => break,
                                        Ok(_) => {}
                                        Err(e) => {
                                            if is_fatal_wasapi_err(&e) {
                                                need_reopen = true;
                                            }
                                            break;
                                        }
                                    }
                                }
                                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                                let mut frames = 0u32;
                                let mut flags = 0u32;
                                if let Err(e) = capture.GetBuffer(
                                    &mut data_ptr,
                                    &mut frames,
                                    &mut flags,
                                    None,
                                    None,
                                ) {
                                    if is_fatal_wasapi_err(&e) {
                                        need_reopen = true;
                                    }
                                    break;
                                }
                                let n = frames as usize;
                                if n > 0 {
                                    let is_silent = (flags
                                        & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32))
                                        != 0
                                        || data_ptr.is_null();
                                    if is_silent {
                                        for _ in 0..n {
                                            let _ = bgm_prod.try_push([0.0, 0.0]);
                                        }
                                    } else {
                                        let ch = info.channels;
                                        match info.kind {
                                            SampleKind::F32 => {
                                                let slice = std::slice::from_raw_parts(
                                                    data_ptr as *const f32,
                                                    n * ch,
                                                );
                                                for f in 0..n {
                                                    let l = slice[f * ch];
                                                    let r = if ch >= 2 { slice[f * ch + 1] } else { l };
                                                    let _ = bgm_prod.try_push([l, r]);
                                                }
                                            }
                                            SampleKind::I16 => {
                                                let slice = std::slice::from_raw_parts(
                                                    data_ptr as *const i16,
                                                    n * ch,
                                                );
                                                for f in 0..n {
                                                    let l = slice[f * ch] as f32 / 32768.0;
                                                    let r = if ch >= 2 {
                                                        slice[f * ch + 1] as f32 / 32768.0
                                                    } else {
                                                        l
                                                    };
                                                    let _ = bgm_prod.try_push([l, r]);
                                                }
                                            }
                                            SampleKind::Packed24 => {
                                                let bytes = std::slice::from_raw_parts(data_ptr, n * ch * 3);
                                                for frame in bytes.chunks_exact(ch * 3) {
                                                    let l = unpack24(frame);
                                                    let r = if ch >= 2 { unpack24(&frame[3..]) } else { l };
                                                    let _ = bgm_prod.try_push([l, r]);
                                                }
                                            }
                                            SampleKind::I32 { .. } => {
                                                let slice = std::slice::from_raw_parts(
                                                    data_ptr as *const i32,
                                                    n * ch,
                                                );
                                                for f in 0..n {
                                                    let l = (slice[f * ch] as f64
                                                        / 2_147_483_648.0)
                                                        as f32;
                                                    let r = if ch >= 2 {
                                                        (slice[f * ch + 1] as f64
                                                            / 2_147_483_648.0)
                                                            as f32
                                                    } else {
                                                        l
                                                    };
                                                    let _ = bgm_prod.try_push([l, r]);
                                                }
                                            }
                                        }
                                    }
                                }
                                let _ = capture.ReleaseBuffer(frames);
                                if speaker_mode { break; }
                            }
                        }

                        let _ = client.Stop();
                        drop(capture);
                        drop(client);
                        drop(event);
                        if need_reopen && speaker_mode {
                            let _ = bgm_sup.send(AudioCommand::WorkerFailed {
                                generation, source: "伴奏通道", reason: "VB-Cable 已断开".into(),
                            });
                            break;
                        }
                        if need_reopen && !b_stop.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(250));
                        }
                    }
                })
                .ok();

            if let Some(handle) = h {
                if let Ok(Ok((sr, bp))) = bgm_rx.recv() {
                    bgm_rate = sr;
                    bgm_period = bp.max(240);
                    bgm_active = true;
                    bgm_name = b_name;
                    bgm_thread = Some(handle);
                } else {
                    let _ = handle.join();
                }
            }
        }

        if speaker_mode && !bgm_active {
            stop_flag.store(true, Ordering::SeqCst);
            let _ = capture_thread.join();
            return Err("无法独占 VB-Cable 伴奏通道，外放已停止。请检查设备占用和独占权限".into());
        }

        // 3. Master Render Thread (3.33ms Exclusive in Pro Mode, or 10ms Shared RAW in Normal Mode)
        let (ren_tx, ren_rx) = mpsc::channel::<Result<(u32, u32, bool, u32), String>>();
        let ren_stop = Arc::clone(&stop_flag);
        let ren_params = Arc::clone(&params);
        let ren_meters = Arc::clone(&meters);
        let ren_sup = supervisor_tx;
        let ren_id = out_id.clone();

        let render_thread = std::thread::Builder::new()
            .name("lyra-wasapi-render".into())
            .spawn(move || unsafe {
                let _com = ComGuard::init();
                let init_res: Result<_, String> = (|| {
                    let enumerator: IMMDeviceEnumerator =
                        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                            .map_err(|e| format!("Render COM 失败: {e}"))?;
                    let wide: Vec<u16> = ren_id.encode_utf16().chain(std::iter::once(0)).collect();
                    let dev = enumerator
                        .GetDevice(windows::core::PCWSTR(wide.as_ptr()))
                        .map_err(|e| format!("打开输出设备失败: {e}"))?;

                    let (client, info, period, buf_frames, _raw, event, out_excl) =
                        if exclusive_mode {
                            if let Ok(ex) = open_exclusive_client(&dev, Role::Output) {
                                (ex.0, ex.1, ex.2, ex.3, ex.4, ex.5, true)
                            } else {
                                let sh = open_low_latency_client(&dev, true)?;
                                (sh.0, sh.1, sh.2, sh.3, sh.4, sh.5, false)
                            }
                        } else {
                            let sh = open_low_latency_client(&dev, true)?;
                            (sh.0, sh.1, sh.2, sh.3, sh.4, sh.5, false)
                        };

                    let render: IAudioRenderClient = client
                        .GetService()
                        .map_err(|e| format!("获取播放服务失败: {e}"))?;

                    // Pre-allocate DSP + RNNoise & warm up FFT BEFORE calling client.Start()
                    // so the real-time loop NEVER performs heap allocation!
                    let dsp = VocalDsp::new(info.sample_rate);
                    let denoiser = DenoiseBuffer::new(buf_frames as usize);
                    let bgm_src = crate::backing::BackingSrc::new(bgm_rate, info.sample_rate);

                    let prime_frames = period.min(buf_frames);
                    if let Ok(ptr) = render.GetBuffer(prime_frames) {
                        let bytes = prime_frames as usize * info.channels * info.kind.bytes();
                        std::ptr::write_bytes(ptr, 0, bytes);
                        let _ = render.ReleaseBuffer(prime_frames, 0);
                    }
                    client
                        .Start()
                        .map_err(|e| format!("启动音频输出流失败: {e}"))?;
                    Ok((
                        client, render, info, period, buf_frames, out_excl, event, dsp, denoiser, bgm_src,
                    ))
                })();

                let (
                    client,
                    render,
                    info,
                    out_period,
                    buf_frames,
                    out_exclusive,
                    event,
                    mut dsp,
                    mut denoiser,
                    mut bgm_src,
                ) = match init_res {
                    Ok(v) => {
                        let _ = ren_tx.send(Ok((v.2.sample_rate, v.3, v.5, v.2.kind.format_code())));
                        v
                    }
                    Err(e) => {
                        let _ = ren_tx.send(Err(e));
                        return;
                    }
                };

                let _mmcss = MmcssGuard::enter();

                let capacity = buf_frames as usize;
                let mut mono_block = Vec::<MicFrame>::with_capacity(capacity);
                let mut clean_block = Vec::<MicFrame>::with_capacity(capacity);
                let mut bgm_l_block = Vec::<f32>::with_capacity(capacity);
                let mut bgm_r_block = Vec::<f32>::with_capacity(capacity);
                let mut mix_l_block = Vec::<f32>::with_capacity(capacity);
                let mut mix_r_block = Vec::<f32>::with_capacity(capacity);

                let mic_ratio = in_rate as f64 / info.sample_rate as f64;
                let bgm_ratio = bgm_rate as f64 / info.sample_rate as f64;
                let out_rate_f = info.sample_rate as f32;

                // Monitor fade ramp (120ms fade-in / 4ms fade-out) + BGM volume smoother
                let ramp_up_step = 1.0 / (0.120 * out_rate_f).max(1.0);
                let ramp_down_step = 1.0 / (0.004 * out_rate_f).max(1.0);
                let bgm_vol_smooth = 1.0 - (-1.0 / (0.010 * out_rate_f)).exp();
                let mut monitor_ramp = 0.0f32;
                let mut master_gain = 0.0f32;
                let master_smoothing = 1.0 - (-1.0 / (0.035 * out_rate_f)).exp();
                let mut bgm_vol_cur = ren_params.load().bgm_volume.clamp(0.0, 1.2);

                let render_target_pad = out_period.min(buf_frames);
                let mut mic_clock = Drift::new(in_rate, info.sample_rate);
                let mut bgm_clock = Drift::new(bgm_rate, info.sample_rate);
                let mut mic_src = Resampler::<MicFrame>::default();
                let mut guard = FeedbackGuard::new(info.sample_rate);
                let mut startup = out_exclusive;
                let mut mic_primed = false;
                let mut bgm_primed = false;
                let mut tone_phase = 0.0f32;
                let mut consecutive_timeouts = 0u32;

                while !ren_stop.load(Ordering::Relaxed) {
                    let wait = WaitForSingleObject(event.raw(), 40);
                    if ren_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if wait == WAIT_FAILED {
                        let _ = ren_sup.send(AudioCommand::WorkerFailed {
                            generation,
                            source: if speaker_mode { "外放输出" } else { "耳机输出" },
                            reason: "音频事件失效".into(),
                        });
                        break;
                    }
                    if wait != WAIT_OBJECT_0 {
                        consecutive_timeouts += 1;
                        if consecutive_timeouts >= 40 {
                            let _ = ren_sup.send(AudioCommand::WorkerFailed {
                                generation,
                                source: if speaker_mode { "外放输出" } else { "耳机输出" },
                                reason: "输出流无响应".into(),
                            });
                            break;
                        }
                        continue;
                    }
                    consecutive_timeouts = 0;

                    let to_write = if out_exclusive {
                        buf_frames
                    } else {
                        match client.GetCurrentPadding() {
                            Ok(padding) => render_target_pad
                                .saturating_sub(padding)
                                .min(buf_frames.saturating_sub(padding)),
                            Err(e) => {
                                if is_fatal_wasapi_err(&e) {
                                    let _ = ren_sup.send(AudioCommand::WorkerFailed {
                                        generation,
                                        source: if speaker_mode { "外放输出" } else { "耳机输出" },
                                        reason: "设备已断开或格式改变".into(),
                                    });
                                    break;
                                }
                                continue;
                            }
                        }
                    };
                    if to_write == 0 {
                        continue;
                    }

                    let ptr = match render.GetBuffer(to_write) {
                        Ok(p) => p,
                        Err(e) => {
                            if is_fatal_wasapi_err(&e) {
                                let _ = ren_sup.send(AudioCommand::WorkerFailed {
                                    generation,
                                    source: if speaker_mode { "外放输出" } else { "耳机输出" },
                                    reason: "设备已断开或格式改变".into(),
                                });
                                break;
                            }
                            ren_meters.xruns.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    };

                    let frames = to_write as usize;
                    let ch = info.channels;
                    let p = ren_params.load();

                    // The first exclusive event can arrive half a period before the
                    // regular cadence. Finish priming the output before consuming input.
                    let starting = std::mem::take(&mut startup);

                    let need_mic = ((frames as f64) * mic_ratio).ceil() as usize;
                    let packet = in_period as usize;
                    // Keep 1.33 ms for scheduling jitter in addition to the mean
                    // half-packet wait (1 ms still underruns on Realtek).
                    let reserve = (in_rate as usize / 750).min(packet / 2);
                    let mic_target = need_mic + packet / 2 + reserve;
                    let mic_high = need_mic + packet * 2;
                    let (head, tail) = mic_cons.as_slices();
                    let avail_mic = head.len() + tail.len();
                    let mut have_mic = avail_mic;
                    let mut prime_at = need_mic;
                    if !starting && (!mic_primed || avail_mic > mic_high) {
                        // Between packets the queue falls by one capture period.
                        // Account for the current phase instead of keeping stale audio.
                        if let Some(last) = tail.last().or_else(|| head.last()) {
                            let age = ren_meters.now_us().saturating_sub(last.received_us);
                            prime_at = mic_prime_frames(need_mic, packet, reserve, in_rate, age);
                            if avail_mic > prime_at {
                                if p.monitor_enabled && mic_primed {
                                    ren_meters.dropped_frames.fetch_add((avail_mic - prime_at) as u32, Ordering::Relaxed);
                                }
                                have_mic -= mic_cons.skip(avail_mic - prime_at);
                            }
                        }
                    }

                    // Hysteresis ringbuffer control for atomic stereo BGM bridge
                    let need_bgm = (frames as f64 * bgm_ratio).ceil() as usize;
                    let bgm_target_frames = (bgm_period as usize * 2).max(need_bgm * 3);
                    let bgm_high_frames = bgm_target_frames + (bgm_period as usize * 2).max(960);
                    if bgm_active {
                        let avail_bgm_frames = bgm_cons.occupied_len();
                        if avail_bgm_frames > bgm_high_frames {
                            let drop_frames = avail_bgm_frames - bgm_target_frames;
                            for _ in 0..drop_frames {
                                let _ = bgm_cons.try_pop();
                            }
                        }
                    }

                    let mut tone_left = ren_meters.test_tone_samples.load(Ordering::Relaxed);
                    let vocal_active = p.monitor_enabled || monitor_ramp > 0.0001;

                    if !vocal_active {
                        if speaker_mode {
                            guard = FeedbackGuard::new(info.sample_rate);
                            ren_meters.feedback_limited.store(false, Ordering::Relaxed);
                        }
                        ren_meters.latency_us.store(0, Ordering::Relaxed);
                        ren_meters.vocal_peak_db.store((-100.0f32).to_bits(), Ordering::Relaxed);
                        ren_meters.mic_queue_us.store(0, Ordering::Relaxed);
                        ren_meters.denoise_delay_us.store(0, Ordering::Relaxed);
                    }
                    if !vocal_active && !bgm_active && tone_left == 0 {
                        if mic_primed || denoiser.active {
                            dsp.reset();
                            denoiser.reset();
                            mic_primed = false;
                        }
                        let bytes = frames * ch * info.kind.bytes();
                        std::ptr::write_bytes(ptr, 0, bytes);
                        let _ = render.ReleaseBuffer(to_write, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
                        ren_meters
                            .vocal_rms_db
                            .store((-100.0f32).to_bits(), Ordering::Relaxed);
                        ren_meters
                            .out_rms_db
                            .store((-100.0f32).to_bits(), Ordering::Relaxed);
                        ren_meters
                            .out_peak_db
                            .store((-100.0f32).to_bits(), Ordering::Relaxed);
                        continue;
                    }

                    // 1. Resample the microphone independently of the backing clock.
                    mono_block.clear();
                    if vocal_active {
                        let queued = have_mic.saturating_sub(need_mic) as u64;
                        ren_meters.mic_queue_us.store((queued * 1_000_000 / in_rate as u64) as u32, Ordering::Relaxed);
                        if !mic_primed && !starting && have_mic >= prime_at {
                            mic_primed = true;
                            mic_clock.reset();
                            mic_src = Resampler::default();
                        }
                        if mic_primed {
                            let step = mic_clock.ratio(frames, have_mic, mic_target);
                            if have_mic < mic_src.needed(frames, step) {
                                mic_primed = false;
                                ren_meters.xruns.fetch_add(1, Ordering::Relaxed);
                            } else {
                                for _ in 0..frames {
                                    let ([a,b,c,d], t) = mic_src.next(step, || mic_cons.try_pop());
                                    mono_block.push(MicFrame {
                                        sample: cubic(a.sample,b.sample,c.sample,d.sample,t),
                                        received_us: b.received_us,
                                    });
                                }
                            }
                        }
                        if !mic_primed {
                            mono_block.resize(frames, MicFrame::default());
                        }
                    } else {
                        mono_block.resize(frames, MicFrame::default());
                    }

                    // 2. Pop & resample stereo QQ Music BGM (FIXED: bgm_prev/bgm_curr hold RAW input only!)
                    // In speaker mode the cable itself is exclusive, even on shared HDMI output.
                    bgm_l_block.clear();
                    bgm_r_block.clear();
                    let bgm_vol_target = p.bgm_volume.clamp(0.0, 1.2);
                    let mix_bgm = bridge_enabled(bgm_active, out_exclusive, speaker_mode);
                    if mix_bgm {
                        let have_bgm = bgm_cons.occupied_len();
                        let bgm_prime = bgm_target_frames + bgm_period as usize / 2;
                        if !bgm_primed && !starting && have_bgm >= bgm_prime {
                            bgm_primed = true;
                            bgm_clock.reset();
                            bgm_src.reset();
                        }
                        if bgm_primed {
                            let step = bgm_clock.ratio(frames, have_bgm, bgm_target_frames);
                            if have_bgm < bgm_src.needed(frames, step) {
                                bgm_primed = false;
                                ren_meters.xruns.fetch_add(1, Ordering::Relaxed);
                            } else {
                                for _ in 0..frames {
                                    bgm_vol_cur += (bgm_vol_target - bgm_vol_cur) * bgm_vol_smooth;
                                    let [l, r] = bgm_src.next(step, || bgm_cons.try_pop());
                                    bgm_l_block.push(l * bgm_vol_cur);
                                    bgm_r_block.push(r * bgm_vol_cur);
                                }
                            }
                        }
                        if !bgm_primed {
                            bgm_l_block.resize(frames, 0.0);
                            bgm_r_block.resize(frames, 0.0);
                        }
                    } else {
                        bgm_l_block.resize(frames, 0.0);
                        bgm_r_block.resize(frames, 0.0);
                    }

                    // 3. Optional continuous RNNoise (bypass at zero; zero heap alloc!)
                    let dn = if vocal_active && !p.bypass && info.sample_rate == 48_000 {
                        p.denoise.clamp(0.0, 1.0)
                    } else { 0.0 };
                    let delay_us = denoiser.process(&mono_block, &mut clean_block, dn);
                    ren_meters.denoise_delay_us.store(delay_us, Ordering::Relaxed);

                    // 4. Unified DSP + Click-Free Ramp + Stereo Mix + Master Metering (no 3x code duplication!)
                    dsp.prepare_block(&p);
                    mix_l_block.clear();
                    mix_r_block.clear();

                    let recording = record_tap.begin();
                    let master_target_gain = master_target(ren_meters.speaker_percent.load(Ordering::Relaxed));
                    let mut vocal_sq = 0.0f32;
                    let mut vocal_peak = 0.0f32;
                    let mut master_sq = 0.0f32;
                    let mut master_peak = 0.0f32;
                    let mut any_clip = false;
                    let tone_inc = 2.0 * std::f32::consts::PI * 523.25 / out_rate_f.max(8000.0);

                    for f in 0..frames {
                        if p.monitor_enabled {
                            monitor_ramp = (monitor_ramp + ramp_up_step).min(1.0);
                        } else {
                            monitor_ramp = (monitor_ramp - ramp_down_step).max(0.0);
                        }

                        let (vl, vr) = if monitor_ramp > 0.0001 {
                            let (a, b, clipped) = dsp.process_sample(clean_block[f].sample);
                            if clipped {
                                any_clip = true;
                            }
                            let gain = if speaker_mode {
                                monitor_ramp * guard.process(mono_block[f].sample)
                            } else {
                                monitor_ramp
                            };
                            (a * gain, b * gain)
                        } else {
                            (0.0, 0.0)
                        };

                        let sum_l = vl + bgm_l_block[f];
                        let sum_r = vr + bgm_r_block[f];
                        if sum_l.abs() > 0.96 || sum_r.abs() > 0.96 {
                            any_clip = true;
                        }
                        // WAV and playback each get one soft limiter, at their own level.
                        if recording {
                            record_tap.push(soft_mix_clip(sum_l), soft_mix_clip(sum_r));
                        }
                        let (mut l, mut r) = (sum_l, sum_r);
                        if tone_left > 0 {
                            tone_left -= 1;
                            let env = (tone_left as f32 / 16_800.0).min(1.0);
                            let chime = tone_phase.sin() * 0.16 * env;
                            tone_phase = (tone_phase + tone_inc) % (2.0 * std::f32::consts::PI);
                            l += chime;
                            r += chime;
                        }

                        master_gain = next_master_gain(master_gain, master_target_gain, master_smoothing);
                        l = soft_mix_clip(l * master_gain);
                        r = soft_mix_clip(r * master_gain);
                        vocal_peak = vocal_peak.max(vl.abs()).max(vr.abs());
                        vocal_sq += 0.5 * (vl * vl + vr * vr);
                        master_sq += 0.5 * (l * l + r * r);
                        master_peak = master_peak.max(l.abs().max(r.abs()));
                        mix_l_block.push(l);
                        mix_r_block.push(r);
                    }

                    if recording {
                        record_tap.end();
                    }
                    ren_meters.feedback_limited.store(guard.limited, Ordering::Relaxed);
                    // Reset DSP state cleanly ONLY after fade-out has fully reached 0.0
                    if !p.monitor_enabled && monitor_ramp <= 0.0001 && mic_primed {
                        dsp.reset();
                        denoiser.reset();
                        mic_primed = false;
                    }

                    // 5. Write final mixed buffer in device native format (with 24-in-32 low-byte zeroing)
                    match info.kind {
                        SampleKind::F32 => {
                            let out_buf = std::slice::from_raw_parts_mut(ptr as *mut f32, frames * ch);
                            for f in 0..frames {
                                let l = mix_l_block[f];
                                let r = mix_r_block[f];
                                let base = f * ch;
                                if ch == 1 {
                                    out_buf[base] = 0.5 * (l + r);
                                } else {
                                    out_buf[base] = l;
                                    out_buf[base + 1] = r;
                                    for extra in 2..ch {
                                        out_buf[base + extra] = 0.0;
                                    }
                                }
                            }
                        }
                        SampleKind::I16 => {
                            let out_buf = std::slice::from_raw_parts_mut(ptr as *mut i16, frames * ch);
                            for f in 0..frames {
                                let l = mix_l_block[f];
                                let r = mix_r_block[f];
                                let base = f * ch;
                                if ch == 1 {
                                    out_buf[base] =
                                        ((0.5 * (l + r)).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                                } else {
                                    out_buf[base] =
                                        (l.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                                    out_buf[base + 1] =
                                        (r.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                                    for extra in 2..ch {
                                        out_buf[base + extra] = 0;
                                    }
                                }
                            }
                        }
                        SampleKind::Packed24 => {
                            let bytes = std::slice::from_raw_parts_mut(ptr, frames * ch * 3);
                            for (f, frame) in bytes.chunks_exact_mut(ch * 3).enumerate() {
                                let (l, r) = (mix_l_block[f], mix_r_block[f]);
                                if ch == 1 {
                                    pack24(frame, 0.5 * (l + r));
                                } else {
                                    pack24(frame, l);
                                    pack24(&mut frame[3..], r);
                                    frame[6..].fill(0);
                                }
                            }
                        }
                        SampleKind::I32 { valid_bits } => {
                            let out_buf = std::slice::from_raw_parts_mut(ptr.cast::<i32>(), frames * ch);
                            for (f, frame) in out_buf.chunks_exact_mut(ch).enumerate() {
                                let (l, r) = (mix_l_block[f], mix_r_block[f]);
                                if ch == 1 {
                                    frame[0] = encode32(0.5 * (l + r), valid_bits);
                                } else {
                                    frame[0] = encode32(l, valid_bits);
                                    frame[1] = encode32(r, valid_bits);
                                    frame[2..].fill(0);
                                }
                            }
                        }
                    }

                    if let Err(e) = render.ReleaseBuffer(to_write, 0) {
                        ren_meters.latency_us.store(0, Ordering::Relaxed);
                        ren_meters.xruns.fetch_add(1, Ordering::Relaxed);
                        if is_fatal_wasapi_err(&e) {
                            let _ = ren_sup.send(AudioCommand::WorkerFailed {
                                generation,
                                source: if speaker_mode { "外放输出" } else { "耳机输出" },
                                reason: "提交音频失败，设备已断开或格式改变".into(),
                            });
                            break;
                        }
                    } else if p.monitor_enabled && mic_primed {
                        ren_meters.submitted(&clean_block, ren_meters.now_us());
                    } else {
                        ren_meters.latency_us.store(0, Ordering::Relaxed);
                    }
                    ren_meters.vocal_peak_db.store(linear_to_db(vocal_peak).to_bits(), Ordering::Relaxed);
                    ren_meters
                        .test_tone_samples
                        .store(tone_left, Ordering::Relaxed);
                    let v_rms = (vocal_sq / frames.max(1) as f32).sqrt();
                    let m_rms = (master_sq / frames.max(1) as f32).sqrt();
                    ren_meters
                        .vocal_rms_db
                        .store(linear_to_db(v_rms).to_bits(), Ordering::Relaxed);
                    ren_meters
                        .out_rms_db
                        .store(linear_to_db(m_rms).to_bits(), Ordering::Relaxed);
                    ren_meters
                        .out_peak_db
                        .store(linear_to_db(master_peak).to_bits(), Ordering::Relaxed);
                    if any_clip {
                        ren_meters.mark_clip();
                    }
                }

                let _ = client.Stop();
                drop(render);
                drop(client);
            })
            .map_err(|e| format!("启动输出线程失败: {e}"))?;

        let (out_rate, out_period, out_exclusive, output_bits) = match ren_rx.recv() {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = capture_thread.join();
                if let Some(h) = bgm_thread {
                    let _ = h.join();
                }
                let _ = render_thread.join();
                return Err(e);
            }
            Err(_) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = capture_thread.join();
                if let Some(h) = bgm_thread {
                    let _ = h.join();
                }
                let _ = render_thread.join();
                return Err("输出线程初始化中断".to_string());
            }
        };

        // If headphone Exclusive failed and fell back to Shared, shut down the unused BGM capture thread
        // immediately so Windows native Listen-to-this-device handles BGM cleanly with zero double audio.
        let effective_bgm_active = bridge_enabled(bgm_active, out_exclusive, speaker_mode);
        if !effective_bgm_active {
            bgm_stop_flag.store(true, Ordering::SeqCst);
            if let Some(h) = bgm_thread.take() {
                let _ = h.join();
            }
            bgm_name.clear();
        }

        let exclusive_active = in_exclusive && out_exclusive;
        Ok(StartedDuplex {
            session: RunningSession {
                recorder,
                stop_flag,
                capture_thread: Some(capture_thread),
                bgm_thread,
                render_thread: Some(render_thread),
            },
            input_name: in_name,
            output_name: out_name,
            bgm_name,
            output_format: format_label(output_bits),
            output_rate: out_rate,
            output_period: out_period,
            raw_mode: raw_ok,
            exclusive_active,
            bgm_active: effective_bgm_active,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_fades_in_at_unity_and_mutes_immediately() {
        let meters = AtomicMeters::new();
        let target = master_target(meters.speaker_percent.load(Ordering::Relaxed));
        assert_eq!(target, 1.0);
        assert_eq!(master_target(0), 0.0);
        assert_eq!(master_target(100), 2.0);
        assert!(soft_mix_clip(1.5 * master_target(100)) <= 1.0);
        let smoothing = 1.0 - (-1.0f32 / (0.035 * 48000.0)).exp();
        let mut gain = 0.0;
        for _ in 0..24_000 {
            let next = next_master_gain(gain, target, smoothing);
            assert!(next >= gain && next <= target);
            gain = next;
        }
        assert!(gain > 0.999);
        assert_eq!(next_master_gain(gain, 0.0, smoothing), 0.0);
        assert_eq!(next_master_gain(1.0, 0.0, smoothing), 0.0);
    }

    #[test]
    fn bridge_only_when_one_side_is_exclusive() {
        assert!(!bridge_enabled(false, true, true));
        assert!(!bridge_enabled(true, false, false));
        assert!(bridge_enabled(true, true, false));
        assert!(bridge_enabled(true, false, true));
        assert!(bridge_enabled(true, true, true));
    }

    #[test]
    fn software_latency_tracks_the_submitted_sample_not_the_current_capture() {
        let meters = AtomicMeters::new();
        let mut dn = DenoiseBuffer::new(480);
        let mut out = Vec::with_capacity(480);
        let mut input = [MicFrame { sample: 0.01, received_us: 1000 }; 160];
        assert_eq!(dn.process(&input, &mut out, 0.0), 0);
        meters.submitted(&out, 4700);
        assert_eq!(meters.live_latency(), Some(3.7));
        for i in 0..6 {
            input.fill(MicFrame { sample: 0.01, received_us: 1000 + i * 3333 });
            let delay = dn.process(&input, &mut out, 0.5);
            meters.submitted(&out, 4700 + i * 3333);
            if i < 5 {
                assert_eq!(meters.live_latency(), None);
            } else {
                assert_eq!(delay, 16666);
                assert_eq!(out[0].received_us, 1000);
                assert_eq!(meters.live_latency(), Some(20.365));
            }
        }
        dn.process(&input, &mut out, 0.0);
        assert_eq!(out[0].received_us, input[0].received_us);
        meters.reset();
        assert_eq!(meters.live_latency(), None);
    }

    #[test]
    fn variable_blocks_preserve_order_and_use_preallocated_space() {
        let mut dn = DenoiseBuffer::new(480);
        let mut out = Vec::with_capacity(480);
        let mut count = 0;
        let mut next = 1;
        let capacities = (dn.input.capacity(), dn.output.capacity());
        for size in [160, 320, 480, 120, 160, 200, 480, 96, 384, 480] {
            let mut block = vec![MicFrame::default(); size];
            for frame in &mut block {
                count += 1;
                frame.received_us = count;
            }
            dn.process(&block, &mut out, 1.0);
            for frame in out.iter().filter(|f| f.received_us != 0) {
                assert_eq!(frame.received_us, next);
                next += 1;
            }
        }
        assert!(next > 1000);
        assert_eq!((dn.input.capacity(), dn.output.capacity()), capacities);
    }

    #[test]
    fn rnnoise_impulse_delay_and_finite() {
        let mut st = nnnoiseless::DenoiseState::new();
        const N: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
        assert_eq!(N, 480);
        let mut inp = vec![0.0f32; N * 4];
        for i in N..(N * 3) {
            let t = (i - N) as f32 / 48000.0;
            inp[i] = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12000.0;
        }
        let mut out = vec![0.0f32; N * 4];
        for f in 0..4 {
            let _ = st.process_frame(&mut out[f * N..(f + 1) * N], &inp[f * N..(f + 1) * N]);
        }
        assert!(out.iter().all(|v| v.is_finite()));
        let mut best_lag = 0usize;
        let mut best_corr = f64::NEG_INFINITY;
        for lag in 0..960 {
            let mut c = 0.0f64;
            for i in N..(N * 3 - lag) {
                c += inp[i] as f64 * out[i + lag] as f64;
            }
            if c > best_corr {
                best_corr = c;
                best_lag = lag;
            }
        }
        assert!(
            (470..=490).contains(&best_lag),
            "unexpected RNNoise lag: {best_lag}"
        );
    }
}
