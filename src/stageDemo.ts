import type { AppSettings, AudioDeviceInfo, AudioTelemetry, PlaybackState, LyricLine } from './types'
type Api = typeof import('./api').api

function sunsetWindow() {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 900 900" width="900" height="900">
    <defs>
      <linearGradient id="sky" x2="0" y2="1">
        <stop stop-color="#414464"/><stop offset=".36" stop-color="#ca7d80"/>
        <stop offset=".58" stop-color="#ffbc75"/><stop offset=".7" stop-color="#b66662"/><stop offset="1" stop-color="#191929"/>
      </linearGradient>
      <radialGradient id="haze"><stop stop-color="#ffdf94"/><stop offset="1" stop-color="#ff963d" stop-opacity="0"/></radialGradient>
      <linearGradient id="glass"><stop stop-color="#fff4c5" stop-opacity=".13"/><stop offset=".4" stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="#181526" stop-opacity=".55"/></linearGradient>
      <filter id="grain"><feTurbulence baseFrequency=".6" numOctaves="3" stitchTiles="stitch"/></filter>
    </defs>
    <path fill="url(#sky)" d="M0 0H900V900H0Z"/>
    <circle cx="603" cy="396" r="310" fill="url(#haze)"/>
    <circle cx="603" cy="396" r="57" fill="#fff3bd"/>
    <path fill="#ffd2b4" opacity=".36" d="M308 310l330-38 178 8-235 7zM0 219l412 6-255 12zM450 416l450-17v17z"/>
    <path fill="#935e71" d="M0 425Q95 472 178 450T375 491Q450 531 605 482T900 444V545H0Z"/>
    <path fill="#523f58" d="M0 460Q150 454 314 506L490 553H0ZM900 405Q790 438 636 511L549 545H900Z"/>
    <path stroke="#ffe1a1" opacity=".62" stroke-width="4" d="M561 553h70m-80 14h108m-92 9h44m-75 17h108m-56 16h78m-157 25h117m-36 18h65m-123 20h81"/>
    <path fill="#272338" d="M0 526Q233 589 354 711L503 794Q715 617 900 588V900H0Z"/>
    <path fill="url(#glass)" d="M0 0H900V900H0Z"/>
    <path stroke="#181520" stroke-width="26" fill="none" d="M182 0V820M734 0V820M0 167H900M0 802H900"/>
    <path fill="#161420" d="M0 812H900V900H0Z"/>
    <path stroke="#f9be7b" opacity=".45" stroke-width="3" d="M197 181V786M719 180V786M0 786H900"/>
    <path fill="#15141f" d="M0 0H165Q159 337 69 661L148 900H0ZM900 0H800Q824 328 869 603L773 900H900Z"/>
    <path filter="url(#grain)" opacity=".12" d="M0 0H900V900H0Z"/>
  </svg>`
  return 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg)
}

function lyricLines(): LyricLine[] {
  return [
    ['夕阳落在窗台的边缘', 'Sunlight settles on the windowsill'],
    ['风把云的影子吹得很远', 'The wind carries cloud shadows far away'],
    ['我把今天折成一只纸船', 'I fold today into a paper boat'],
    ['让它漂进星光里的夜晚', 'And let it drift into the starlit night'],
  ].map(([text, translation], i) => {
    const startMs = i * 6000
    const durationMs = Math.floor(5800 / text.length)
    return {
      text,
      translation,
      startMs,
      durationMs: 6000,
      words: Array.from(text, (text, j) => ({ text, startMs: startMs + j * durationMs, durationMs })),
    }
  })
}

export function createStageDemo(native: Api) {
  // Snapshot of the four preset groups and DSP values in models.rs.
  const rows: [string, string, string, string, number[]][] = [
    ['close', '近唱', '耳畔暖声', '贴耳柔和 · 轻混响', [75.0, 0.0, -0.5, 50.0, 9.0, 7.0, 33.0, 60.0]],
    ['detail', '近唱', '细节特写', '清晰咬字 · 无混响', [82.0, -1.0, 0.5, 42.0, 5.0, 0.0, 20.0, 55.0]],
    ['breath', '近唱', '气声轻唱', '保留气息 · 短尾音', [68.0, 0.5, 1.0, 32.0, 2.0, 9.0, 25.0, 43.0]],
    ['night', '近唱', '深夜低语', '收敛高频 · 静底噪', [90.0, 1.0, -2.0, 67.0, 13.0, 4.0, 24.0, 78.0]],
    ['ballad', '流行', '抒情慢歌', '柔和延展 · 中尾音', [78.0, 0.0, 0.0, 48.0, 6.0, 17.0, 55.0, 58.0]],
    ['bright', '流行', '晴空日系', '明亮轻盈 · 透气感', [98.0, -1.5, 2.0, 52.0, 7.0, 12.0, 42.0, 35.0]],
    ['groove', '流行', '律动节拍', '突出节奏 · 紧尾音', [95.0, -2.0, 1.5, 45.0, 10.0, 4.0, 18.0, 65.0]],
    ['power', '流行', '高音主唱', '柔化尖峰 · 厚中频', [85.0, 1.0, -1.0, 72.0, 7.0, 13.0, 47.0, 67.0]],
    ['velvet', '音色', '丝绒低音', '低频饱满 · 暖暗色', [60.0, 1.5, -1.5, 52.0, 6.0, 8.0, 36.0, 72.0]],
    ['silver', '音色', '清透银声', '削弱闷感 · 亮泛音', [88.0, -3.0, 2.5, 44.0, 6.0, 8.0, 30.0, 30.0]],
    ['soft', '音色', '柔雾去齿', '强去齿音 · 柔高频', [80.0, 0.0, -2.5, 82.0, 8.0, 11.0, 40.0, 80.0]],
    ['radio', '音色', '电台独白', '突出中频 · 干净近声', [105.0, 2.0, -0.5, 58.0, 12.0, 0.0, 20.0, 60.0]],
    ['wood', '空间', '木屋弹唱', '小空间 · 温润短响', [72.0, 0.5, -0.5, 40.0, 6.0, 14.0, 29.0, 70.0]],
    ['club', '空间', '小型现场', '人声靠前 · 活泼反射', [90.0, -1.5, 1.0, 48.0, 8.0, 20.0, 49.0, 39.0]],
    ['theatre', '空间', '剧院舞台', '宽阔声场 · 温暖尾韵', [83.0, -0.5, 0.0, 57.0, 6.0, 26.0, 70.0, 64.0]],
    ['aurora', '空间', '极光回廊', '空灵长响 · 明亮泛音', [100.0, -2.0, 1.5, 60.0, 4.0, 34.0, 83.0, 36.0]],
  ]
  const presets = rows.map(([id, group, label, desc]) => ({ id, group, label, desc }))
  function tone(id: string) {
    const [highpassHz, bodyDb, presenceDb, deEss, quietReductionDb, wet, room, damping] = (rows.find(
      (row) => row[0] === id,
    ) ?? rows[0])[4]
    return {
      highpassHz,
      bodyDb,
      presenceDb,
      deEss: deEss / 100,
      quietReductionDb,
      wet: wet / 100,
      room: room / 100,
      damping: damping / 100,
      bypass: false,
    }
  }
  const devices: AudioDeviceInfo[] = [
    { id: 'microphone', kind: 'microphone', name: '麦克风 (USB Audio)', isDefault: true, isInput: true },
    { id: 'cable', kind: 'cable', name: 'CABLE Output (VB-Audio Virtual Cable)', isDefault: false, isInput: true },
    { id: 'headphones', kind: 'headphones', name: '耳机 (USB Audio)', isDefault: true, isInput: false },
    { id: 'speaker', kind: 'speaker', name: '音箱 (Realtek Audio)', isDefault: false, isInput: false },
  ]
  let settings: AppSettings = {
    masterVolume: 50,
    speakerMix: { master: 50, monitor: 0.5, bgm: 0.5 },
    inputDevice: devices[0].name,
    outputDevice: devices[2].name,
    bgmDevice: devices[1].name,
    exclusiveMode: true,
    profile: null,
    overlayX: null,
    overlayY: null,
    overlayHidden: true,
    clickThrough: false,
    fontSize: 32,
    offsetMs: 0,
    bilingual: true,
    lyricFont: '',
    lyricColor: 'amber',
    vocalPreset: 'close',
    vocal: {
      ...tone('close'),
      compression: 0.2,
      gainDb: 8,
      monitorVolume: 0.65,
      bgmVolume: 0.48,
      monitorEnabled: true,
      denoise: 0,
    },
  }
  let telemetry: AudioTelemetry = {
    sessionId: 1,
    bridgeReconnecting: false,
    online: true,
    recovering: false,
    monitorEnabled: true,
    exclusiveActive: true,
    bgmActive: true,
    bgmPitchSemitones: 0,
    bgmPitchDelayMs: 0,
    latencyMs: 3.7,
    outputRate: 48000,
    outputFormat: '24 bit',
    outputPeriod: 128,
    bgmFormat: '48 kHz · 24 bit',
    activeInput: devices[0].name,
    activeOutput: devices[2].name,
    activeBgm: devices[1].name,
    speakerMode: false,
    speakerPercent: settings.masterVolume,
    feedbackLimited: false,
    recording: false,
    recordingSec: 0,
    recordingFailed: false,
    inputRmsDb: -22,
    inputPeakDb: -12,
    inputTrebleDb: -35,
    vocalRmsDb: -19,
    vocalPeakDb: -6,
    outputRmsDb: -18,
    outputPeakDb: -4,
    denoiseDelayMs: 0,
    micQueueMs: 1.2,
    droppedFrames: 0,
    rawMode: true,
    xruns: 0,
    clipping: false,
    error: '',
  }
  const track = {
    title: '窗边的晚霞',
    artist: '林屿',
    album: '沿岸来信',
    trackKey: 'sunset-window',
    trackGeneration: 1,
    durationMs: 24000,
  }
  const lyrics = { ...track, source: 'local', hasTranslation: true, lines: lyricLines() }
  let playback: PlaybackState = {
    ...track,
    connected: true,
    isPlaying: true,
    fromSmtc: false,
    canSeek: true,
    playbackRate: 1,
    details: {
      subtitle: '黄昏现场',
      albumArtist: track.artist,
      genres: ['民谣'],
      trackNumber: 3,
      albumTrackCount: 8,
    },
    coverId: null,
    positionMs: 7800,
    timestampMs: Date.now(),
    revision: 1,
  }

  const onSettings = new Set<(s: AppSettings) => void>()
  const onPlayback = new Set<(s: PlaybackState) => void>()
  function update(patch: Partial<AppSettings>) {
    settings = { ...settings, ...patch }
    onSettings.forEach((fn) => fn(settings))
    return settings
  }
  function audio(patch: Partial<AudioTelemetry>) {
    telemetry = { ...telemetry, ...patch }
    return telemetry
  }
  function position() {
    return playback.positionMs + (playback.isPlaying ? Date.now() - playback.timestampMs : 0)
  }
  function seek(positionMs: number, isPlaying = playback.isPlaying) {
    playback = {
      ...playback,
      positionMs,
      isPlaying,
      timestampMs: Date.now(),
      revision: playback.revision + 1,
    }
    onPlayback.forEach((fn) => fn(playback))
    return true
  }
  let recordStart = 0
  let checkStart = 0
  const desktopOnly = async () => {
    throw Error('此功能仅在桌面端可用')
  }
  const noop = async () => () => {}
  const api: Api = {
    ...native,
    getBootstrap: async () => ({
      settings,
      telemetry,
      playback,
      lyrics,
      devices,
      presets,
      fonts: [],
      ktvActive: true,
    }),
    onMode: noop,
    onFonts: noop,
    onLyrics: noop,
    onRecordingFinished: noop,
    onSettings: async (fn) => {
      onSettings.add(fn)
      return () => {
        onSettings.delete(fn)
      }
    },
    onPlayback: async (fn) => {
      onPlayback.add(fn)
      return () => {
        onPlayback.delete(fn)
      }
    },
    onAudioTelemetry: async (fn) => {
      const timer = window.setInterval(() => {
        if (playback.isPlaying && position() >= track.durationMs) seek(0)
        const now = Date.now()
        const wave = Math.sin(now / 550) * 5
        const rms = ([-62, -23, -32, -16][Math.floor((now - checkStart) / 5000)] ?? -23) + wave * 0.4
        fn(
          audio({
            vocalRmsDb: -24 + wave,
            inputRmsDb: rms,
            inputPeakDb: rms + 8,
            inputTrebleDb: rms - 12,
            recordingSec: telemetry.recording ? Math.floor((now - recordStart) / 1000) : 0,
          }),
        )
      }, 100)
      return () => window.clearInterval(timer)
    },
    mediaSeek: async (ms) => seek(ms),
    mediaControl: async () => seek(position(), !playback.isPlaying),
    setMonitorEnabled: async (monitorEnabled) => {
      update({ vocal: { ...settings.vocal, monitorEnabled } })
      return audio({ monitorEnabled })
    },
    setVocalParams: async (vocal, preset) => update({ vocal, vocalPreset: preset ?? settings.vocalPreset }),
    applyVocalPreset: async (vocalPreset) =>
      update({ vocalPreset, vocal: { ...settings.vocal, ...tone(vocalPreset) } }),
    listAudioDevices: async () => devices,
    setAudioDevices: async (inputDevice, outputDevice) => {
      update({ inputDevice, outputDevice })
      return audio({
        activeInput: inputDevice ?? devices[0].name,
        activeOutput: outputDevice ?? devices[2].name,
      })
    },
    setBgmDevice: async (bgmDevice) => {
      update({ bgmDevice })
      return audio({
        exclusiveActive: true,
        bgmActive: true,
        activeBgm: bgmDevice ?? devices[1].name,
      })
    },
    setBgmPitch: async (semitones) => {
      const clamped = Math.max(-6, Math.min(6, Math.round(semitones)))
      return audio({
        bgmPitchSemitones: clamped,
        bgmPitchDelayMs: clamped === 0 ? 0 : 42.7,
      })
    },
    setSpeakerRoute: async (output) => {
      await api.setMonitorEnabled(false, telemetry.sessionId)
      return audio({
        speakerMode: !!output,
        activeOutput: devices.find(d => d.id === output)?.name ?? settings.outputDevice ?? devices[2].name,
        bgmActive: !!output || settings.exclusiveMode,
      })
    },
    setSpeakerVolume: async (speakerPercent) => {
      update({ masterVolume: speakerPercent })
      audio({ speakerPercent })
    },
    setOverlayHidden: async (overlayHidden) => {
      update({ overlayHidden })
    },
    adjustOffsetMs: async (delta) => update({ offsetMs: settings.offsetMs + delta }),
    resetOffsetMs: async () => update({ offsetMs: 0 }),
    setLyricColor: async (lyricColor) => update({ lyricColor }),
    setRecording: async (recording) => {
      recordStart = Date.now()
      audio({ recording })
      return '预览录音（未写入文件）'
    },
    applyVoiceCheck: async (tuning) => {
      const original = settings.profile?.original ?? settings.vocal
      return update({
        profile: tuning ? { tuning, original, preset: settings.vocalPreset } : null,
        vocal: tuning ? { ...settings.vocal, gainDb: tuning.gainDb } : original,
      })
    },
    getTopSongs: async () => [
      { id: 97773, title: '晴天', artist: '周杰伦', album: '叶惠美', durationMs: 269000 },
      { id: 102065756, title: '告白气球', artist: '周杰伦', album: '周杰伦的床边故事', durationMs: 215000 },
      { id: 247347346, title: '嘉宾', artist: '张远', album: '嘉宾', durationMs: 333000 },
      { id: 4830342, title: '淘汰', artist: '陈奕迅', album: '认了吧', durationMs: 285000 },
      { id: 212877900, title: '等你下课', artist: '周杰伦 / 杨瑞代', album: '等你下课', durationMs: 270000 },
    ],
    openRecordingsDir: desktopOnly,
    openFontsDir: desktopOnly,
    playTestTone: desktopOnly,
    refreshFonts: async () => [],
  }
  return {
    api,
    coverUrl: sunsetWindow(),
    startCheck: () => {
      checkStart = Date.now()
    },
  }
}
