use super::*;
use windows::core::w;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, AudioCategory_Media, AudioClientProperties, IAudioCaptureClient,
    IAudioClient3, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_EXCLUSIVE,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMOPTIONS_RAW,
    DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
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
    sr: u32,
    ch: u16,
    mask: u32,
    container_bits: u16,
    valid_bits: u16,
    is_float: bool,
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
        assert_eq!(encode32(f, 24), x << 8);
    }
    assert_eq!(encode32(1.0, 24), 0x7fffff00);
    assert_eq!(encode32(-1.1, 24), i32::MIN);
    assert_eq!(encode32(1.1, 32), i32::MAX);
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
    if channels == 0 || channels > 32 || !(8000..=384_000).contains(&sample_rate) {
        return Err(format!(
            "不支持的通道/采样率: {channels}ch @ {sample_rate}Hz"
        ));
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
                            let Some(id) = get_device_id(&dev).filter(|id| !id.is_empty()) else {
                                continue;
                            };
                            let name = get_device_name(&dev);
                            let form = dev.OpenPropertyStore(STGM_READ).ok()
                                .and_then(|store| store.GetValue(&windows::Win32::Media::Audio::PKEY_AudioEndpoint_FormFactor).ok())
                                .and_then(|value| u32::try_from(&value).ok());
                            let is_default = def_id.as_ref() == Some(&id);
                            out.push(AudioDeviceInfo {
                                kind: routes::classify(&name, is_input, form),
                                name,
                                id,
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

#[test]
#[ignore = "read-only WASAPI capability check on the current machine"]
fn inspect_audio_routes() {
    unsafe {
        let _com = ComGuard::init();
        let e: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
        for flow in [eCapture, eRender] {
            let default = e
                .GetDefaultAudioEndpoint(flow, eConsole)
                .ok()
                .and_then(|d| get_device_id(&d));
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
                } else if routes::classify(&name, true, None) == crate::models::DeviceKind::Cable {
                    Role::Backing
                } else {
                    Role::Microphone
                };
                let supported: Vec<_> = role
                    .formats()
                    .into_iter()
                    .filter(|&(bits, valid, float)| {
                        let fmt = stream_format(sr, 2, 3, bits, valid, float);
                        client
                            .IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &fmt.Format, None)
                            .0
                            == 0
                    })
                    .collect();
                eprintln!(
                    "{name} default={} mix={sr}/{ch}ch min={}ms stereo_exclusive={supported:?}",
                    get_device_id(&dev) == default,
                    period as f64 / 10000.0
                );
            }
        }
    }
}

fn mic_targets(need: usize, packet: usize, rate: u32, speaker: bool) -> (usize, usize, usize) {
    let reserve = if speaker {
        (rate as usize / 200).max(packet / 2)
    } else {
        (rate as usize / 750).min(packet / 2)
    };
    let high = need + packet * 2 + if speaker { reserve * 2 } else { 0 };
    (reserve, need + packet / 2 + reserve, high)
}

#[derive(Default)]
struct MicFade {
    last: f32,
    from: f32,
    remaining: usize,
    length: usize,
}

impl MicFade {
    fn start(&mut self, rate: u32) {
        self.from = self.last;
        self.length = (rate as usize / 400).max(1);
        self.remaining = self.length;
    }

    // Bridge the last emitted sample to silence or a new resampler timeline.
    fn next(&mut self, x: f32) -> f32 {
        self.last = if self.remaining == 0 {
            x
        } else {
            self.remaining -= 1;
            let t = self.remaining as f32 / self.length as f32;
            x + (self.from - x) * (t * t * (3.0 - 2.0 * t))
        };
        self.last
    }
}

// At a render wake, keep enough input to reach the next complete capture
// packet plus the scheduling reserve. Never count a late packet twice.
fn mic_prime_frames(need: usize, packet: usize, reserve: usize, rate: u32, age_us: u64) -> usize {
    let elapsed = (age_us * rate as u64 / 1_000_000) as usize;
    need + packet.saturating_sub(elapsed) + reserve
}

#[test]
fn speaker_buffer_and_discontinuity_fades() {
    assert_eq!(mic_targets(144, 160, 48000, false), (64, 288, 464));
    assert_eq!(mic_targets(144, 160, 48000, true), (240, 464, 944));
    let mut fade = MicFade::default();
    let mut last = fade.next(1.);
    let mut worst = 0.0_f32;
    for target in [0., -1., 1.] {
        fade.start(48000);
        for _ in 0..120 {
            let x = fade.next(target);
            worst = worst.max((x - last).abs());
            last = x;
        }
        assert_eq!(last, target);
    }
    eprintln!("120-frame fade, max step {worst:.6}");
    assert!(worst <= 0.026);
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
        let info = MixInfo {
            sample_rate: sr,
            channels: ch as usize,
            kind,
        };
        return Ok((client, info, buf_frames, buf_frames, true, event));
    }
    Err("设备不支持独占模式或正被其他程序占用".to_string())
}

/// Initializes a fresh `IAudioClient3` in ultra-low-latency shared mode (never reuses a failed client).
unsafe fn open_low_latency_client(
    dev: &IMMDevice,
    request_raw: bool,
) -> Result<(IAudioClient3, MixInfo, u32, u32, bool, EventGuard), String> {
    let try_open = |raw: bool,
                    use_min_period: bool|
     -> Result<(IAudioClient3, MixInfo, u32, u32, bool, EventGuard), String> {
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

        Ok((
            client,
            info,
            negotiated_period,
            buffer_frames,
            raw_enabled,
            event,
        ))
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

pub(super) fn start_duplex(
    cfg: &StartConfig,
    generation: u64,
    supervisor_tx: mpsc::Sender<AudioCommand>,
    params: Arc<AtomicVocalParams>,
    meters: Arc<AtomicMeters>,
) -> Result<StartedDuplex, String> {
    let speaker_mode = cfg.speaker_mode;
    let exclusive_mode = cfg.exclusive_mode;
    let devices = list_devices();
    let route = routes::resolve(&devices, cfg)?;
    let (in_name, in_id) = (route.mic.name.clone(), route.mic.id.clone());
    let (out_name, out_id) = (route.output.name.clone(), route.output.id.clone());
    let bgm_target = route.backing.map(|d| (d.name.clone(), d.id.clone()));

    let (recorder, mut record_tap) =
        crate::recording::channel().map_err(|e| format!("无法初始化录音线程，{e}"))?;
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
                            if mic_prod
                                .try_push(MicFrame {
                                    sample,
                                    received_us,
                                })
                                .is_err()
                            {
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
                                    let bytes =
                                        std::slice::from_raw_parts(data_ptr, n_frames * ch * 3);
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
                            linear_to_db((treble_sq / n_frames as f32).sqrt()).to_bits(),
                            Ordering::Relaxed,
                        );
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
                let mut initial_format = None;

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
                            let format = (v.2.sample_rate, v.3);
                            if initial_format.is_some_and(|old| old != format) {
                                let _ = v.0.Stop();
                                let _ = bgm_sup.send(AudioCommand::WorkerFailed {
                                    generation,
                                    source: "伴奏通道",
                                    reason: "采样率或周期已改变".into(),
                                });
                                return;
                            }
                            initial_format = Some(format);
                            b_meters
                                .bgm_format
                                .store(v.2.kind.format_code(), Ordering::Relaxed);
                            b_meters.bridge_connected.store(true, Ordering::Release);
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

                    let mut timeouts = 0;
                    let mut need_reopen = false;
                    while !b_stop.load(Ordering::Relaxed)
                        && !b_own_stop.load(Ordering::Relaxed)
                        && !need_reopen
                    {
                        let wait = WaitForSingleObject(event.raw(), 50);
                        if b_stop.load(Ordering::Relaxed) || b_own_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if wait == WAIT_FAILED {
                            need_reopen = true;
                            break;
                        }
                        if wait != WAIT_OBJECT_0 {
                            timeouts += 1;
                            need_reopen = timeouts >= 40;
                            continue;
                        }
                        timeouts = 0;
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
                                let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32))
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
                                            let bytes =
                                                std::slice::from_raw_parts(data_ptr, n * ch * 3);
                                            for frame in bytes.chunks_exact(ch * 3) {
                                                let l = unpack24(frame);
                                                let r =
                                                    if ch >= 2 { unpack24(&frame[3..]) } else { l };
                                                let _ = bgm_prod.try_push([l, r]);
                                            }
                                        }
                                        SampleKind::I32 { .. } => {
                                            let slice = std::slice::from_raw_parts(
                                                data_ptr as *const i32,
                                                n * ch,
                                            );
                                            for f in 0..n {
                                                let l =
                                                    (slice[f * ch] as f64 / 2_147_483_648.0) as f32;
                                                let r = if ch >= 2 {
                                                    (slice[f * ch + 1] as f64 / 2_147_483_648.0)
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
                            if speaker_mode {
                                break;
                            }
                        }
                    }

                    b_meters.bridge_connected.store(false, Ordering::Release);
                    let _ = client.Stop();
                    drop(capture);
                    drop(client);
                    drop(event);
                    if need_reopen && speaker_mode {
                        let _ = bgm_sup.send(AudioCommand::WorkerFailed {
                            generation,
                            source: "伴奏通道",
                            reason: "VB-Cable 已断开".into(),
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

                let (client, info, period, buf_frames, _raw, event, out_excl) = if exclusive_mode {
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
                let pitch = crate::pitch::Pitch::new(info.sample_rate);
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
                    client, render, info, period, buf_frames, out_excl, event, dsp, denoiser,
                    bgm_src,
                    pitch,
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
                mut pitch,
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
            let mut guard_active = false;
            let mut startup = out_exclusive;
            let mut fade = MicFade::default();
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
                        source: if speaker_mode {
                            "外放输出"
                        } else {
                            "耳机输出"
                        },
                        reason: "音频事件失效".into(),
                    });
                    break;
                }
                if wait != WAIT_OBJECT_0 {
                    consecutive_timeouts += 1;
                    if consecutive_timeouts >= 40 {
                        let _ = ren_sup.send(AudioCommand::WorkerFailed {
                            generation,
                            source: if speaker_mode {
                                "外放输出"
                            } else {
                                "耳机输出"
                            },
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
                                    source: if speaker_mode {
                                        "外放输出"
                                    } else {
                                        "耳机输出"
                                    },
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
                                source: if speaker_mode {
                                    "外放输出"
                                } else {
                                    "耳机输出"
                                },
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
                let (reserve, mic_target, mic_high) =
                    mic_targets(need_mic, packet, in_rate, speaker_mode);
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
                                ren_meters
                                    .dropped_frames
                                    .fetch_add((avail_mic - prime_at) as u32, Ordering::Relaxed);
                            }
                            if speaker_mode && mic_primed {
                                fade.start(info.sample_rate);
                                mic_src = Resampler::default();
                                mic_clock.reset();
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

                if guard_active && !vocal_active {
                    fade = MicFade::default();
                    guard = FeedbackGuard::new(info.sample_rate);
                    ren_meters.feedback_limited.store(false, Ordering::Relaxed);
                }
                guard_active = speaker_mode && vocal_active;
                if !vocal_active {
                    ren_meters.latency_us.store(0, Ordering::Relaxed);
                    ren_meters
                        .vocal_peak_db
                        .store((-100.0f32).to_bits(), Ordering::Relaxed);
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
                    ren_meters.mic_queue_us.store(
                        (queued * 1_000_000 / in_rate as u64) as u32,
                        Ordering::Relaxed,
                    );
                    if !mic_primed && !starting && have_mic >= prime_at {
                        if speaker_mode {
                            fade.start(info.sample_rate);
                        }
                        mic_primed = true;
                        mic_clock.reset();
                        mic_src = Resampler::default();
                    }
                    if mic_primed {
                        let step = mic_clock.ratio(frames, have_mic, mic_target);
                        if have_mic < mic_src.needed(frames, step) {
                            mic_primed = false;
                            if speaker_mode {
                                fade.start(info.sample_rate);
                            }
                            ren_meters.xruns.fetch_add(1, Ordering::Relaxed);
                        } else {
                            for _ in 0..frames {
                                let ([a, b, c, d], t) = mic_src.next(step, || mic_cons.try_pop());
                                mono_block.push(MicFrame {
                                    sample: cubic(a.sample, b.sample, c.sample, d.sample, t),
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

                if speaker_mode && vocal_active {
                    for frame in &mut mono_block {
                        frame.sample = fade.next(frame.sample);
                    }
                }

                // 2. Pop & resample stereo QQ Music BGM (FIXED: bgm_prev/bgm_curr hold RAW input only!)
                // In speaker mode the cable itself is exclusive, even on shared HDMI output.
                bgm_l_block.clear();
                bgm_r_block.clear();
                let bgm_vol_target = p.bgm_volume.clamp(0.0, 1.2);
                let mix_bgm = bridge_enabled(bgm_active, out_exclusive, speaker_mode)
                    && ren_meters.bridge_connected.load(Ordering::Acquire);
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
                    if bgm_primed || bgm_cons.occupied_len() > 0 {
                        bgm_primed = false;
                        bgm_cons.clear();
                    }
                    bgm_l_block.resize(frames, 0.0);
                    bgm_r_block.resize(frames, 0.0);
                }

                // Only the resampled backing feeds the vocoder, before the common WAV/output mix.
                let semitones = ren_params.bgm_pitch_semitones.load(Ordering::Relaxed);
                let old_delay = pitch.latency_ms();
                if semitones != 0 || old_delay != 0.0 {
                    if mix_bgm && bgm_primed {
                        pitch.process(&mut bgm_l_block, &mut bgm_r_block, semitones);
                    } else {
                        pitch.reset();
                    }
                    if pitch.latency_ms() != old_delay {
                        ren_meters.bgm_pitch_delay_us.store(
                            (pitch.latency_ms() * 1000.0).round() as u32,
                            Ordering::Relaxed,
                        );
                    }
                }

                // 3. Optional continuous RNNoise (bypass at zero; zero heap alloc!)
                let dn = if vocal_active && !p.bypass && info.sample_rate == 48_000 {
                    p.denoise.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let delay_us = denoiser.process(&mono_block, &mut clean_block, dn);
                ren_meters
                    .denoise_delay_us
                    .store(delay_us, Ordering::Relaxed);

                // 4. Unified DSP + Click-Free Ramp + Stereo Mix + Master Metering (no 3x code duplication!)
                dsp.prepare_block_for_mode(&p, speaker_mode);
                mix_l_block.clear();
                mix_r_block.clear();

                let recording = record_tap.begin();
                let master_target_gain =
                    master_target(ren_meters.speaker_percent.load(Ordering::Relaxed));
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
                        let (a, b) = if speaker_mode {
                            guard.process_stereo(a, b, mono_block[f].sample)
                        } else {
                            (a, b)
                        };
                        (a * monitor_ramp, b * monitor_ramp)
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

                    master_gain =
                        next_master_gain(master_gain, master_target_gain, master_smoothing);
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
                ren_meters
                    .feedback_limited
                    .store(guard.limited, Ordering::Relaxed);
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
                                out_buf[base] = (l.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                                out_buf[base + 1] = (r.clamp(-1.0, 1.0) * 32767.0).round() as i16;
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
                        let out_buf =
                            std::slice::from_raw_parts_mut(ptr.cast::<i32>(), frames * ch);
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
                            source: if speaker_mode {
                                "外放输出"
                            } else {
                                "耳机输出"
                            },
                            reason: "提交音频失败，设备已断开或格式改变".into(),
                        });
                        break;
                    }
                } else if p.monitor_enabled && mic_primed {
                    ren_meters.submitted(&clean_block, ren_meters.now_us());
                } else {
                    ren_meters.latency_us.store(0, Ordering::Relaxed);
                }
                ren_meters
                    .vocal_peak_db
                    .store(linear_to_db(vocal_peak).to_bits(), Ordering::Relaxed);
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
        .map_err(|e| {
            stop_flag.store(true, Ordering::SeqCst);
            format!("启动输出线程失败: {e}")
        })?;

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
