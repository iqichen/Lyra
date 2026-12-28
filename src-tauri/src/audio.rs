use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::dsp::{linear_to_db, VocalDsp};
use crate::models::{AudioDeviceInfo, AudioTelemetry, VocalParams};

/// Lock-free atomic vocal parameter block so real-time WASAPI callbacks NEVER lock.
struct AtomicVocalParams {
    gain_db: AtomicU32,
    monitor_volume: AtomicU32,
    bgm_volume: AtomicU32,
    highpass_hz: AtomicU32,
    denoise: AtomicU32,
    presence_db: AtomicU32,
    wet: AtomicU32,
    room: AtomicU32,
    damping: AtomicU32,
    monitor_enabled: AtomicBool,
}

impl AtomicVocalParams {
    fn new(p: &VocalParams) -> Self {
        let s = Self {
            gain_db: AtomicU32::new(0),
            monitor_volume: AtomicU32::new(0),
            bgm_volume: AtomicU32::new(0),
            highpass_hz: AtomicU32::new(0),
            denoise: AtomicU32::new(0),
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
        self.gain_db.store(p.gain_db.to_bits(), Ordering::Relaxed);
        self.monitor_volume
            .store(p.monitor_volume.to_bits(), Ordering::Relaxed);
        self.bgm_volume
            .store(p.bgm_volume.to_bits(), Ordering::Relaxed);
        self.highpass_hz
            .store(p.highpass_hz.to_bits(), Ordering::Relaxed);
        self.denoise.store(p.denoise.to_bits(), Ordering::Relaxed);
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
            gain_db: f32::from_bits(self.gain_db.load(Ordering::Relaxed)),
            monitor_volume: f32::from_bits(self.monitor_volume.load(Ordering::Relaxed)),
            bgm_volume: f32::from_bits(self.bgm_volume.load(Ordering::Relaxed)),
            highpass_hz: f32::from_bits(self.highpass_hz.load(Ordering::Relaxed)),
            denoise: f32::from_bits(self.denoise.load(Ordering::Relaxed)),
            presence_db: f32::from_bits(self.presence_db.load(Ordering::Relaxed)),
            wet: f32::from_bits(self.wet.load(Ordering::Relaxed)),
            room: f32::from_bits(self.room.load(Ordering::Relaxed)),
            damping: f32::from_bits(self.damping.load(Ordering::Relaxed)),
            monitor_enabled: self.monitor_enabled.load(Ordering::Relaxed),
        }
    }
}

struct AtomicMeters {
    epoch: Instant,
    in_rms_db: AtomicU32,
    in_peak_db: AtomicU32,
    vocal_rms_db: AtomicU32,
    out_rms_db: AtomicU32,
    out_peak_db: AtomicU32,
    xruns: AtomicU32,
    clip_until_ms: AtomicU64,
    test_tone_samples: AtomicU32,
}

impl AtomicMeters {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            in_rms_db: AtomicU32::new((-100.0f32).to_bits()),
            in_peak_db: AtomicU32::new((-100.0f32).to_bits()),
            vocal_rms_db: AtomicU32::new((-100.0f32).to_bits()),
            out_rms_db: AtomicU32::new((-100.0f32).to_bits()),
            out_peak_db: AtomicU32::new((-100.0f32).to_bits()),
            xruns: AtomicU32::new(0),
            clip_until_ms: AtomicU64::new(0),
            test_tone_samples: AtomicU32::new(0),
        }
    }

    #[inline]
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
        self.xruns.store(0, Ordering::Relaxed);
        self.clip_until_ms.store(0, Ordering::Relaxed);
        self.test_tone_samples.store(0, Ordering::Relaxed);
    }
}

#[derive(Default, Clone)]
struct EngineStatus {
    running: bool,
    recovering: bool,
    raw_mode: bool,
    exclusive_active: bool,
    bgm_active: bool,
    latency_ms: f32,
    active_input: String,
    active_output: String,
    active_bgm: String,
    last_error: String,
}

#[derive(Clone)]
struct StartConfig {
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

                    match win_wasapi::start_duplex(
                        cfg.input.as_deref(),
                        cfg.output.as_deref(),
                        cfg.bgm.as_deref(),
                        cfg.exclusive_mode,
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
                            *session = Some(started.session);
                            if let Ok(mut st) = t_status.lock() {
                                st.running = true;
                                st.recovering = false;
                                st.raw_mode = started.raw_mode;
                                st.exclusive_active = started.exclusive_active;
                                st.bgm_active = started.bgm_active;
                                st.latency_ms = started.latency_ms;
                                st.active_input = started.input_name;
                                st.active_output = started.output_name;
                                st.active_bgm = started.bgm_name;
                                st.last_error.clear();
                            }
                            Ok(())
                        }
                        Err(err) => {
                            if let Ok(mut st) = t_status.lock() {
                                st.running = false;
                                st.raw_mode = false;
                                st.exclusive_active = false;
                                st.bgm_active = false;
                                st.active_bgm.clear();
                                st.latency_ms = 0.0;
                                st.last_error = err.clone();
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
                                    st.recovering = false;
                                    st.raw_mode = false;
                                    st.exclusive_active = false;
                                    st.bgm_active = false;
                                    st.active_bgm.clear();
                                    st.latency_ms = 0.0;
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
                                retry_deadline = Some(Instant::now() + Duration::from_millis(300));
                                if let Ok(mut st) = t_status.lock() {
                                    st.running = false;
                                    st.recovering = true;
                                    st.exclusive_active = false;
                                    st.bgm_active = false;
                                    st.latency_ms = 0.0;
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
        let (tx, rx) = mpsc::channel();
        let _ = self.cmd_tx.send(AudioCommand::Start {
            cfg: StartConfig {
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

    pub fn telemetry(&self) -> AudioTelemetry {
        let st = self.status.lock().unwrap().clone();
        AudioTelemetry {
            online: st.running,
            recovering: st.recovering,
            monitor_enabled: self.params.monitor_enabled.load(Ordering::Relaxed),
            latency_ms: st.latency_ms,
            raw_mode: st.raw_mode,
            exclusive_active: st.exclusive_active,
            bgm_active: st.bgm_active,
            xruns: self.meters.xruns.load(Ordering::Relaxed),
            input_rms_db: f32::from_bits(self.meters.in_rms_db.load(Ordering::Relaxed)),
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
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED,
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
        pub latency_ms: f32,
        pub raw_mode: bool,
        pub exclusive_active: bool,
        pub bgm_active: bool,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SampleKind {
        F32,
        I16,
        I32 { valid_bits: u16 },
    }

    impl SampleKind {
        #[inline]
        fn bytes(self) -> usize {
            match self {
                SampleKind::F32 | SampleKind::I32 { .. } => 4,
                SampleKind::I16 => 2,
            }
        }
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

    /// Opens an `IAudioClient3` in ultra-low-latency WASAPI Exclusive mode (~3.33ms on ALC245).
    /// Preserves the verified 160-frame 16-bit PCM fast path while supporting 24-in-32/32-bit/F32.
    unsafe fn open_exclusive_client(
        dev: &IMMDevice,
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
        let bit_list: [(u16, u16, bool); 4] = [
            (16, 16, false),
            (32, 24, false),
            (32, 32, false),
            (32, 32, true),
        ];
        let period_candidates = [min_p.max(20_000), def_p.max(100_000)];

        for &ch in &ch_list {
            let mask: u32 = match ch {
                1 => 0x4,
                2 => 0x3,
                4 => 0x33,
                _ => (1u32 << ch) - 1,
            };
            for &(container_bits, valid_bits, is_float) in &bit_list {
                let block_align = ch * (container_bits / 8);
                let wfex = WAVEFORMATEXTENSIBLE {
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
                };
                for &p100 in &period_candidates {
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
                    let final_client = match res {
                        Ok(()) => Some(client),
                        Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                            let aligned_frames = client.GetBufferSize().unwrap_or(0);
                            drop(client);
                            if aligned_frames > 0 {
                                let aligned_100ns =
                                    ((10_000_000.0 * aligned_frames as f64) / sr as f64 + 0.5)
                                        as i64;
                                let c2: IAudioClient3 = dev
                                    .Activate(CLSCTX_ALL, None)
                                    .map_err(|e| format!("对齐独占缓冲区失败: {e}"))?;
                                if c2
                                    .Initialize(
                                        AUDCLNT_SHAREMODE_EXCLUSIVE,
                                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                                        aligned_100ns,
                                        aligned_100ns,
                                        &wfex.Format,
                                        None,
                                    )
                                    .is_ok()
                                {
                                    Some(c2)
                                } else {
                                    drop(c2);
                                    None
                                }
                            } else {
                                None
                            }
                        }
                        Err(_) => {
                            drop(client);
                            None
                        }
                    };

                    if let Some(c) = final_client {
                        let buf_frames = c
                            .GetBufferSize()
                            .map_err(|e| format!("读取独占缓冲区大小失败: {e}"))?;
                        if buf_frames == 0 {
                            drop(c);
                            continue;
                        }
                        let event = EventGuard::create()?;
                        if c.SetEventHandle(event.raw()).is_err() {
                            drop(c);
                            continue;
                        }
                        let kind = if is_float {
                            SampleKind::F32
                        } else if container_bits == 16 {
                            SampleKind::I16
                        } else {
                            SampleKind::I32 { valid_bits }
                        };
                        return Ok((
                            c,
                            MixInfo {
                                sample_rate: sr,
                                channels: ch as usize,
                                kind,
                            },
                            buf_frames,
                            buf_frames,
                            true,
                            event,
                        ));
                    }
                }
            }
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
            let bgm = if exclusive_mode {
                find_bgm_endpoint(&enumerator, preferred_bgm, &in_i)
            } else {
                None
            };
            (in_n, in_i, out_n, out_i, bgm)
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let bgm_stop_flag = Arc::new(AtomicBool::new(false));
        let mic_rb = HeapRb::<f32>::new(8192);
        let (mut mic_prod, mut mic_cons) = mic_rb.split();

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
                        if let Ok(ex) = open_exclusive_client(&dev) {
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

                        let n_frames = frames as usize;
                        if n_frames > 0 {
                            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                                || data_ptr.is_null();
                            let mut sum_sq = 0.0f32;
                            let mut peak = 0.0f32;

                            if is_silent {
                                for _ in 0..n_frames {
                                    let _ = mic_prod.try_push(0.0);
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
                                            let _ = mic_prod.try_push(s);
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
                                            let _ = mic_prod.try_push(s);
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
                                            let _ = mic_prod.try_push(s);
                                        }
                                    }
                                }
                            }

                            let rms = (sum_sq / n_frames as f32).sqrt();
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
            let b_stop = Arc::clone(&stop_flag);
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
                            let (client, info, period, _buf, _raw, event) =
                                open_low_latency_client(&dev, true)?;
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
                            }
                        }

                        let _ = client.Stop();
                        drop(capture);
                        drop(client);
                        drop(event);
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

        // 3. Master Render Thread (3.33ms Exclusive in Pro Mode, or 10ms Shared RAW in Normal Mode)
        let (ren_tx, ren_rx) = mpsc::channel::<Result<(u32, u32, bool), String>>();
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
                            if let Ok(ex) = open_exclusive_client(&dev) {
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
                    const RN_FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
                    let mut denoiser = nnnoiseless::DenoiseState::new();
                    let zero_in = [0.0f32; RN_FRAME];
                    let mut zero_out = [0.0f32; RN_FRAME];
                    let _ = denoiser.process_frame(&mut zero_out, &zero_in);

                    let prime_frames = period.min(buf_frames);
                    if let Ok(ptr) = render.GetBuffer(prime_frames) {
                        let bytes = prime_frames as usize * info.channels * info.kind.bytes();
                        std::ptr::write_bytes(ptr, 0, bytes);
                        let _ = render.ReleaseBuffer(prime_frames, 0);
                    }
                    client
                        .Start()
                        .map_err(|e| format!("启动耳机输出流失败: {e}"))?;
                    Ok((
                        client, render, info, period, buf_frames, out_excl, event, dsp, denoiser,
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
                ) = match init_res {
                    Ok(v) => {
                        let _ = ren_tx.send(Ok((v.2.sample_rate, v.3, v.5)));
                        v
                    }
                    Err(e) => {
                        let _ = ren_tx.send(Err(e));
                        return;
                    }
                };

                let _mmcss = MmcssGuard::enter();

                const RN_FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
                let mut dn_in_buf = [0.0f32; RN_FRAME];
                let mut dn_out_buf = [0.0f32; RN_FRAME];
                let mut prev_dry = [0.0f32; RN_FRAME];
                let mut rn_in_fifo = std::collections::VecDeque::<f32>::with_capacity(RN_FRAME * 2);
                let mut rn_out_fifo =
                    std::collections::VecDeque::<f32>::with_capacity(RN_FRAME * 2);
                let mut was_denoising = false;
                let mut mono_block = Vec::<f32>::with_capacity(1024);
                let mut clean_block = Vec::<f32>::with_capacity(1024);
                let mut bgm_l_block = Vec::<f32>::with_capacity(1024);
                let mut bgm_r_block = Vec::<f32>::with_capacity(1024);
                let mut mix_l_block = Vec::<f32>::with_capacity(1024);
                let mut mix_r_block = Vec::<f32>::with_capacity(1024);

                let mic_ratio = in_rate as f64 / info.sample_rate as f64;
                let bgm_ratio = bgm_rate as f64 / info.sample_rate as f64;
                let out_rate_f = info.sample_rate as f32;

                // Click-free monitor fade ramp (~6ms fade-in / ~4ms fade-out) + BGM volume smoother
                let ramp_up_step = 1.0 / (0.006 * out_rate_f).max(1.0);
                let ramp_down_step = 1.0 / (0.004 * out_rate_f).max(1.0);
                let bgm_vol_smooth = 1.0 - (-1.0 / (0.010 * out_rate_f)).exp();
                let mut monitor_ramp = 0.0f32;
                let mut bgm_vol_cur = ren_params.load().bgm_volume.clamp(0.0, 1.2);

                let render_target_pad = out_period.min(buf_frames);
                let mut mic_frac = 0.0f64;
                let mut mic_prev = 0.0f32;
                let mut mic_curr = 0.0f32;
                let mut mic_primed = false;
                let mut bgm_frac = 0.0f64;
                let mut bgm_prev = [0.0f32; 2];
                let mut bgm_curr = [0.0f32; 2];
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
                            source: "耳机输出",
                            reason: "音频事件失效".into(),
                        });
                        break;
                    }
                    if wait != WAIT_OBJECT_0 {
                        consecutive_timeouts += 1;
                        if consecutive_timeouts >= 40 {
                            let _ = ren_sup.send(AudioCommand::WorkerFailed {
                                generation,
                                source: "耳机输出",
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
                                        source: "耳机输出",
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
                                    source: "耳机输出",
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

                    // Hysteresis ringbuffer control for MIC (preserves 160+160 Dual-Exclusive zero-chop!)
                    let mic_target = frames + (in_period as usize);
                    let mic_high = frames + (in_period as usize) * 2;
                    let avail_mic = mic_cons.occupied_len();
                    if avail_mic > mic_high {
                        for _ in 0..(avail_mic - mic_target) {
                            let _ = mic_cons.try_pop();
                        }
                    }

                    // Hysteresis ringbuffer control for atomic stereo BGM bridge
                    let bgm_target_frames = (bgm_period as usize * 2).max(frames * 3);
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

                    if !vocal_active && !bgm_active && tone_left == 0 {
                        if mic_primed || was_denoising {
                            dsp.reset();
                            prev_dry.fill(0.0);
                            rn_in_fifo.clear();
                            rn_out_fifo.clear();
                            was_denoising = false;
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

                    // 1. Pop & resample vocal mono frames (FIXED: mic_prev/mic_curr hold RAW input only!)
                    mono_block.clear();
                    if vocal_active {
                        let need_mic = ((frames as f64) * mic_ratio).ceil() as usize;
                        let have_mic = mic_cons.occupied_len();
                        if !mic_primed {
                            if have_mic >= need_mic + (in_period as usize / 2) {
                                mic_primed = true;
                                mic_frac = 0.0;
                                mic_prev = 0.0;
                                mic_curr = 0.0;
                            }
                        } else if have_mic < need_mic {
                            mic_primed = false;
                            ren_meters.xruns.fetch_add(1, Ordering::Relaxed);
                        }

                        if mic_primed {
                            if (mic_ratio - 1.0).abs() < 1e-4 {
                                for _ in 0..frames {
                                    let s = mic_cons.try_pop().unwrap_or(mic_curr);
                                    mic_curr = s;
                                    mono_block.push(s);
                                }
                            } else {
                                for _ in 0..frames {
                                    mic_frac += mic_ratio;
                                    while mic_frac >= 1.0 {
                                        mic_frac -= 1.0;
                                        mic_prev = mic_curr;
                                        mic_curr = mic_cons.try_pop().unwrap_or(mic_prev * 0.98);
                                    }
                                    let t = mic_frac as f32;
                                    let interp = mic_prev + (mic_curr - mic_prev) * t;
                                    mono_block.push(interp);
                                }
                            }
                        } else {
                            mono_block.resize(frames, 0.0);
                        }
                    } else {
                        mono_block.resize(frames, 0.0);
                    }

                    // 2. Pop & resample stereo QQ Music BGM (FIXED: bgm_prev/bgm_curr hold RAW input only!)
                    // Safety guard: ONLY mix bridged BGM when output is ACTUALLY Exclusive (`out_exclusive`);
                    // if Exclusive fell back to Shared, let Windows native Listen-to-this-device play BGM
                    // so there is NEVER double BGM / echo!
                    bgm_l_block.clear();
                    bgm_r_block.clear();
                    let bgm_vol_target = p.bgm_volume.clamp(0.0, 1.2);
                    let mix_bgm = bgm_active && out_exclusive;
                    if mix_bgm {
                        let need_bgm = ((frames as f64) * bgm_ratio).ceil() as usize;
                        let have_bgm = bgm_cons.occupied_len();
                        if !bgm_primed {
                            if have_bgm >= bgm_target_frames {
                                bgm_primed = true;
                                bgm_frac = 0.0;
                                bgm_prev = [0.0, 0.0];
                                bgm_curr = [0.0, 0.0];
                            }
                        } else if have_bgm < need_bgm {
                            bgm_primed = false;
                        }

                        if bgm_primed {
                            if (bgm_ratio - 1.0).abs() < 1e-4 {
                                for _ in 0..frames {
                                    bgm_vol_cur += (bgm_vol_target - bgm_vol_cur) * bgm_vol_smooth;
                                    let pair = bgm_cons.try_pop().unwrap_or(bgm_curr);
                                    bgm_curr = pair;
                                    bgm_l_block.push(pair[0] * bgm_vol_cur);
                                    bgm_r_block.push(pair[1] * bgm_vol_cur);
                                }
                            } else {
                                for _ in 0..frames {
                                    bgm_vol_cur += (bgm_vol_target - bgm_vol_cur) * bgm_vol_smooth;
                                    bgm_frac += bgm_ratio;
                                    while bgm_frac >= 1.0 {
                                        bgm_frac -= 1.0;
                                        bgm_prev = bgm_curr;
                                        bgm_curr = bgm_cons
                                            .try_pop()
                                            .unwrap_or([bgm_prev[0] * 0.98, bgm_prev[1] * 0.98]);
                                    }
                                    let t = bgm_frac as f32;
                                    let bl = bgm_prev[0] + (bgm_curr[0] - bgm_prev[0]) * t;
                                    let br = bgm_prev[1] + (bgm_curr[1] - bgm_prev[1]) * t;
                                    bgm_l_block.push(bl * bgm_vol_cur);
                                    bgm_r_block.push(br * bgm_vol_cur);
                                }
                            }
                        } else {
                            bgm_l_block.resize(frames, 0.0);
                            bgm_r_block.resize(frames, 0.0);
                        }
                    } else {
                        bgm_l_block.resize(frames, 0.0);
                        bgm_r_block.resize(frames, 0.0);
                    }

                    // 3. Optional continuous RNNoise (0ms bypass at dn <= 0.01; zero heap alloc!)
                    let dn = p.denoise.clamp(0.0, 1.0);
                    clean_block.clear();
                    if vocal_active && dn > 0.01 && info.sample_rate == 48_000 {
                        if !was_denoising {
                            prev_dry.fill(0.0);
                            rn_in_fifo.clear();
                            rn_out_fifo.clear();
                            // Flush RNNoise internal state silently without heap allocation
                            dn_in_buf.fill(0.0);
                            let _ = denoiser.process_frame(&mut dn_out_buf, &dn_in_buf);
                            was_denoising = true;
                        }
                        if frames >= RN_FRAME && frames % RN_FRAME == 0 && rn_in_fifo.is_empty() {
                            for chunk in mono_block.chunks_exact(RN_FRAME) {
                                for i in 0..RN_FRAME {
                                    dn_in_buf[i] = (chunk[i] * 32768.0).clamp(-32768.0, 32767.0);
                                }
                                let _ = denoiser.process_frame(&mut dn_out_buf, &dn_in_buf);
                                for i in 0..RN_FRAME {
                                    let denoised = dn_out_buf[i] / 32768.0;
                                    clean_block.push(prev_dry[i] * (1.0 - dn) + denoised * dn);
                                }
                                prev_dry.copy_from_slice(chunk);
                            }
                        } else {
                            rn_in_fifo.extend(mono_block.iter().copied());
                            while rn_in_fifo.len() >= RN_FRAME {
                                for i in 0..RN_FRAME {
                                    let s = rn_in_fifo.pop_front().unwrap_or(0.0);
                                    dn_in_buf[i] = (s * 32768.0).clamp(-32768.0, 32767.0);
                                }
                                let _ = denoiser.process_frame(&mut dn_out_buf, &dn_in_buf);
                                for i in 0..RN_FRAME {
                                    let denoised = dn_out_buf[i] / 32768.0;
                                    rn_out_fifo.push_back(prev_dry[i] * (1.0 - dn) + denoised * dn);
                                    prev_dry[i] = dn_in_buf[i] / 32768.0;
                                }
                            }
                            for _ in 0..frames {
                                clean_block.push(rn_out_fifo.pop_front().unwrap_or(0.0));
                            }
                        }
                    } else {
                        was_denoising = false;
                        clean_block.extend_from_slice(&mono_block);
                    }

                    // 4. Unified DSP + Click-Free Ramp + Stereo Mix + Master Metering (no 3x code duplication!)
                    dsp.prepare_block(&p);
                    mix_l_block.clear();
                    mix_r_block.clear();

                    let mut vocal_sq = 0.0f32;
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
                            let (a, b, clipped) = dsp.process_sample(clean_block[f]);
                            if clipped {
                                any_clip = true;
                            }
                            (a * monitor_ramp, b * monitor_ramp)
                        } else {
                            (0.0, 0.0)
                        };

                        let sum_l = vl + bgm_l_block[f];
                        let sum_r = vr + bgm_r_block[f];
                        if sum_l.abs() > 0.96 || sum_r.abs() > 0.96 {
                            any_clip = true;
                        }
                        let mut l = soft_mix_clip(sum_l);
                        let mut r = soft_mix_clip(sum_r);

                        if tone_left > 0 {
                            tone_left -= 1;
                            let env = (tone_left as f32 / 16_800.0).min(1.0);
                            let chime = tone_phase.sin() * 0.16 * env;
                            tone_phase = (tone_phase + tone_inc) % (2.0 * std::f32::consts::PI);
                            l = (l + chime).clamp(-0.95, 0.95);
                            r = (r + chime).clamp(-0.95, 0.95);
                        }

                        vocal_sq += 0.5 * (vl * vl + vr * vr);
                        master_sq += 0.5 * (l * l + r * r);
                        master_peak = master_peak.max(l.abs().max(r.abs()));
                        mix_l_block.push(l);
                        mix_r_block.push(r);
                    }

                    // Reset DSP state cleanly ONLY after fade-out has fully reached 0.0
                    if !p.monitor_enabled && monitor_ramp <= 0.0001 && mic_primed {
                        dsp.reset();
                        prev_dry.fill(0.0);
                        rn_in_fifo.clear();
                        rn_out_fifo.clear();
                        was_denoising = false;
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
                        SampleKind::I32 { valid_bits } => {
                            let mask: i32 = if valid_bits == 24 { !0xFF } else { !0 };
                            let out_buf = std::slice::from_raw_parts_mut(ptr as *mut i32, frames * ch);
                            for f in 0..frames {
                                let l = mix_l_block[f];
                                let r = mix_r_block[f];
                                let base = f * ch;
                                if ch == 1 {
                                    let v = ((0.5 * (l + r)).clamp(-1.0, 1.0) as f64
                                        * 2_147_483_000.0)
                                        as i32;
                                    out_buf[base] = v & mask;
                                } else {
                                    let vl = (l.clamp(-1.0, 1.0) as f64 * 2_147_483_000.0) as i32;
                                    let vr = (r.clamp(-1.0, 1.0) as f64 * 2_147_483_000.0) as i32;
                                    out_buf[base] = vl & mask;
                                    out_buf[base + 1] = vr & mask;
                                    for extra in 2..ch {
                                        out_buf[base + extra] = 0;
                                    }
                                }
                            }
                        }
                    }

                    let _ = render.ReleaseBuffer(to_write, 0);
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

        let (out_rate, out_period, out_exclusive) = match ren_rx.recv() {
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
        let effective_bgm_active = bgm_active && out_exclusive;
        if !effective_bgm_active {
            bgm_stop_flag.store(true, Ordering::SeqCst);
            if let Some(h) = bgm_thread.take() {
                let _ = h.join();
            }
            bgm_name.clear();
        }

        let exclusive_active = in_exclusive && out_exclusive;
        let period_ms = (in_period as f32 / in_rate as f32 + out_period as f32 / out_rate as f32)
            * 1000.0;
        let latency_ms = if exclusive_active {
            (period_ms + 3.0).max(8.0)
        } else if in_exclusive {
            period_ms + 20.0
        } else {
            period_ms + 24.0
        };

        Ok(StartedDuplex {
            session: RunningSession {
                stop_flag,
                capture_thread: Some(capture_thread),
                bgm_thread,
                render_thread: Some(render_thread),
            },
            input_name: in_name,
            output_name: out_name,
            bgm_name,
            latency_ms,
            raw_mode: raw_ok,
            exclusive_active,
            bgm_active: effective_bgm_active,
        })
    }
}

#[cfg(test)]
mod tests {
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
