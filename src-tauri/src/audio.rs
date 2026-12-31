mod routes;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, Ordering};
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
    // Session only. VocalParams updates must leave this untouched.
    bgm_pitch_semitones: AtomicI8,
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
            bgm_pitch_semitones: AtomicI8::new(0),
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
        // Monitoring is a session gate. A delayed slider/preset update must never open it.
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
    bridge_connected: AtomicBool,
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
    bgm_pitch_delay_us: AtomicU32,
    denoise_delay_us: AtomicU32,
    clip_until_ms: AtomicU64,
    test_tone_samples: AtomicU32,
}

impl AtomicMeters {
    fn new() -> Self {
        Self {
            feedback_limited: AtomicBool::new(false),
            bridge_connected: AtomicBool::new(false),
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
            bgm_pitch_delay_us: AtomicU32::new(0),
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
        self.bridge_connected.store(false, Ordering::Release);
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
        self.bgm_pitch_delay_us.store(0, Ordering::Relaxed);
        self.denoise_delay_us.store(0, Ordering::Relaxed);
        self.clip_until_ms.store(0, Ordering::Relaxed);
        self.test_tone_samples.store(0, Ordering::Relaxed);
    }
}

#[derive(Default, Clone)]
struct EngineStatus {
    session_id: u64,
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
                let mut retry_deadline: Option<Instant> = None;
                let mut retry_attempts: u32 = 0;

                let close_gate = || {
                    let mut st = t_status.lock().unwrap();
                    st.running = false;
                    st.bgm_active = false;
                    t_params.monitor_enabled.store(false, Ordering::Release);
                };
                let start_now = |cfg: &StartConfig, gen: u64, session: &mut Option<RunningSession>|
                    -> Result<(), String> {
                    close_gate();
                    drop(session.take());
                    t_meters.reset();
                    match win_wasapi::start_duplex(
                        cfg,
                        gen,
                        self_tx.clone(),
                        Arc::clone(&t_params),
                        Arc::clone(&t_meters),
                    ) {
                        Ok(started) => {
                            let recorder = started.session.recorder.control.clone();
                            *session = Some(started.session);
                            if let Ok(mut st) = t_status.lock() {
                                st.session_id = gen;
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
                                        let _ = tx.send(Err("已由新的设备操作取代".into()));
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
                                close_gate();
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
                                let res = start_now(&cfg, generation, &mut session);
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
                                close_gate();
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
                            if start_now(&cfg, generation, &mut session).is_err() {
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

    pub fn set_monitor(&self, enabled: bool, session_id: u64) -> Result<(), String> {
        let st = self.status.lock().unwrap();
        if enabled && (!st.running || session_id != st.session_id) {
            return Err("音频设备已变化，请确认输出后重新开麦".into());
        }
        self.params.monitor_enabled.store(enabled, Ordering::Release);
        Ok(())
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
            if !st.running || !st.bgm_active || !self.meters.bridge_connected.load(Ordering::Acquire) {
                return Err("请先开启伴奏桥接，再录制人声和伴奏".into());
            }
            if !self.params.monitor_enabled.load(Ordering::Relaxed) {
                return Err("请先开启耳返或外放人声".into());
            }
        }
        let recorder = st.recorder.ok_or("录音设备未就绪")?;
        recorder.set(enabled.then_some(st.output_rate))
    }

    pub fn set_bgm_pitch(&self, semitones: i8) {
        self.params.bgm_pitch_semitones.store(semitones.clamp(-6, 6), Ordering::Relaxed);
    }

    pub fn telemetry(&self) -> AudioTelemetry {
        let st = self.status.lock().unwrap().clone();
        let (recording, recorded, recording_failed) = st.recorder.as_ref()
            .map(|r| r.status()).unwrap_or_default();
        let connected = self.meters.bridge_connected.load(Ordering::Acquire);
        AudioTelemetry {
            session_id: st.session_id,
            bgm_pitch_semitones: self.params.bgm_pitch_semitones.load(Ordering::Relaxed),
            bgm_pitch_delay_ms: if st.running && st.bgm_active && connected {
                self.meters.bgm_pitch_delay_us.load(Ordering::Relaxed) as f32 / 1000.0
            } else { 0.0 },
            bridge_reconnecting: st.bgm_active && !connected,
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
            bgm_format: if st.bgm_active && connected {
                format_label(self.meters.bgm_format.load(Ordering::Relaxed)).into()
            } else { String::new() },
            output_rate: if st.running { st.output_rate } else { 0 },
            output_period: if st.running { st.output_period } else { 0 },
            denoise_delay_ms: self.meters.denoise_delay_us.load(Ordering::Relaxed) as f32 / 1000.0,
            mic_queue_ms: self.meters.mic_queue_us.load(Ordering::Relaxed) as f32 / 1000.0,
            dropped_frames: self.meters.dropped_frames.load(Ordering::Relaxed),
            raw_mode: st.raw_mode,
            exclusive_active: st.exclusive_active,
            bgm_active: st.bgm_active && connected,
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
mod win_wasapi;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_updates_cannot_reopen_the_monitor_or_override_a_live_gate() {
        let mut mix = VocalParams { monitor_enabled: true, ..Default::default() };
        let params = AtomicVocalParams::new(&mix);
        assert!(!params.load().monitor_enabled);
        params.monitor_enabled.store(true, Ordering::Release);
        mix.monitor_enabled = false;
        params.store(&mix);
        assert!(params.load().monitor_enabled);
        params.monitor_enabled.store(false, Ordering::Release);
        mix.monitor_enabled = true;
        mix.bgm_volume = 0.3;
        params.store(&mix);
        assert!(!params.load().monitor_enabled);
        assert_eq!(params.load().bgm_volume, 0.3);
    }

    #[test]
    #[ignore = "opens the selected physical mic and headphones with muted output; no recording"]
    fn muted_headset_smoke() {
        let s = crate::settings::load_settings();
        let devices = VocalAudioEngine::list_devices();
        for d in &devices {
            eprintln!("{:?} {} default={}", d.kind, d.name, d.is_default);
        }
        let cfg = StartConfig {
            input: s.input_device.clone(), output: s.output_device.clone(), bgm: s.bgm_device.clone(),
            speaker_mode: false, exclusive_mode: true,
        };
        let route = routes::resolve(&devices, &cfg).unwrap();
        assert_eq!(route.output.kind, crate::models::DeviceKind::Headphones);
        let engine = VocalAudioEngine::new(&s.vocal);
        engine.set_speaker_percent(0);
        let start = || engine.start_with_timeout(Some(&route.mic.id), Some(&route.output.id),
            cfg.bgm.as_deref(), true, Duration::from_secs(8)).unwrap();
        start();
        let t = engine.telemetry();
        assert!(t.online && !t.monitor_enabled && !t.speaker_mode && !t.recording);
        assert_eq!(t.active_output, route.output.name);
        engine.set_monitor(true, t.session_id).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let before = engine.telemetry();
        let mut samples = Vec::new();
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(50));
            let now = engine.telemetry();
            assert!(now.monitor_enabled && !now.recording && now.speaker_percent == 0);
            if let Some(latency) = now.latency_ms { samples.push(latency); }
        }
        engine.set_monitor(false, t.session_id).unwrap();
        let after = engine.telemetry();
        samples.sort_by(f32::total_cmp);
        assert!(!samples.is_empty());
        eprintln!("{} -> {}, exclusive={}, output={}@{}, bridge={} {}, p50={:.2}ms, samples={}, xruns={}, drops={}",
            after.active_input, after.active_output, after.exclusive_active, after.output_format, after.output_rate,
            after.bgm_active, after.bgm_format, samples[samples.len()/2], samples.len(),
            after.xruns.saturating_sub(before.xruns), after.dropped_frames.saturating_sub(before.dropped_frames));
        start();
        assert!(engine.set_monitor(true, t.session_id).is_err());
        engine.update_params(&VocalParams { monitor_enabled: true, ..s.vocal });
        assert!(!engine.telemetry().monitor_enabled);
        engine.stop_sync();
        assert!(!engine.telemetry().online);
    }

    #[test]
    fn speaker_fades_in_at_unity_and_mutes_immediately() {
        let meters = AtomicMeters::new();
        let target = master_target(meters.speaker_percent.load(Ordering::Relaxed));
        assert_eq!(target, 0.8);
        assert_eq!(master_target(50), 1.0);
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
        assert!(gain > target - 0.001);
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
        for (i, sample) in inp[N..N * 3].iter_mut().enumerate() {
            let t = i as f32 / 48000.0;
            *sample = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12000.0;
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
