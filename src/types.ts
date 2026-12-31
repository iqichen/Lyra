export interface CatalogSong {
  id: number
  title: string
  artist: string
  album: string
  durationMs: number
}

export interface SongPage {
  songs: CatalogSong[]
  more: boolean
}

export interface FontOption {
  id: string
  label: string
  family: string
  format: string
  revision: string
}

export interface VoiceTuning {
  gainDb: number
  compression: number
  reduction: number
  deEss: number
  presence: number
  body: number
}

export interface VocalParams {
  compression: number
  gainDb: number
  monitorVolume: number
  bgmVolume: number
  highpassHz: number
  denoise: number
  bypass: boolean
  deEss: number
  quietReductionDb: number
  bodyDb: number
  presenceDb: number
  wet: number
  room: number
  damping: number
  monitorEnabled: boolean
}

export interface VolumeMix {
  master: number
  monitor: number
  bgm: number
}

export interface AppSettings {
  masterVolume: number
  speakerMix: VolumeMix
  profile: { tuning: VoiceTuning, original: VocalParams, preset: string } | null
  overlayX: number | null
  overlayY: number | null
  fontSize: number
  offsetMs: number
  clickThrough: boolean
  overlayHidden: boolean
  bilingual: boolean
  lyricFont: string
  lyricColor: string
  inputDevice: string | null
  outputDevice: string | null
  exclusiveMode: boolean
  bgmDevice: string | null
  vocalPreset: string
  vocal: VocalParams
}

export interface AudioDeviceInfo {
  id: string
  kind: 'microphone' | 'headphones' | 'speaker' | 'cable' | 'other'
  name: string
  isDefault: boolean
  isInput: boolean
}

export interface AudioTelemetry {
  sessionId: number
  bridgeReconnecting: boolean
  outputFormat: string
  bgmFormat: string
  feedbackLimited: boolean
  recording: boolean
  recordingSec: number
  recordingFailed: boolean
  inputTrebleDb: number
  speakerMode: boolean
  speakerPercent: number
  online: boolean
  recovering: boolean
  monitorEnabled: boolean
  latencyMs: number | null
  outputRate: number
  outputPeriod: number
  denoiseDelayMs: number
  micQueueMs: number
  droppedFrames: number
  rawMode: boolean
  exclusiveActive: boolean
  bgmActive: boolean
  bgmPitchSemitones: number
  bgmPitchDelayMs: number
  xruns: number
  inputRmsDb: number
  inputPeakDb: number
  vocalRmsDb: number
  vocalPeakDb: number
  outputRmsDb: number
  outputPeakDb: number
  clipping: boolean
  error: string
  activeInput: string
  activeOutput: string
  activeBgm: string
}

export interface PlaybackState {
  connected: boolean
  isPlaying: boolean
  fromSmtc: boolean
  canSeek: boolean
  playbackRate: number
  details: {
    subtitle: string
    albumArtist: string
    genres: string[]
    trackNumber: number
    albumTrackCount: number
  }
  title: string
  artist: string
  album: string
  trackKey: string
  trackGeneration: number
  revision: number
  positionMs: number
  durationMs: number
  coverId: string | null
  timestampMs: number
}

interface LyricWord {
  text: string
  startMs: number
  durationMs: number
}

export interface LyricLine {
  startMs: number
  durationMs: number
  text: string
  translation: string | null
  words: LyricWord[]
}

export interface LyricsPayload {
  trackKey: string
  trackGeneration: number
  title: string
  artist: string
  album: string
  source: string
  hasTranslation: boolean
  durationMs: number
  lines: LyricLine[]
}

export interface MediaSnapshot {
  playback: PlaybackState
  lyrics: LyricsPayload | null
}

export interface VocalPreset {
  id: string
  label: string
  group: string
  desc: string
}

export interface BootstrapPayload {
  presets: VocalPreset[]
  settings: AppSettings
  playback: PlaybackState
  lyrics: LyricsPayload | null
  fonts: FontOption[]
  devices: AudioDeviceInfo[]
  telemetry: AudioTelemetry
  ktvActive: boolean
}
