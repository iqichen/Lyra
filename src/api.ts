import { convertFileSrc, invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import type {
  AppSettings,
  AudioDeviceInfo,
  AudioTelemetry,
  BootstrapPayload,
  CatalogSong,
  FontOption,
  MediaSnapshot,
  PlaybackState,
  SongPage,
  VocalParams,
  VoiceTuning,
} from './types'

export function fontAssetUrl(font: FontOption): string {
  return convertFileSrc(`${font.id}__${font.revision}`, 'lyrafont')
}

export function coverAssetUrl(coverId: string | null | undefined): string | null {
  return coverId ? convertFileSrc(coverId, 'lyracover') : null
}

// FloatingOverlay treats an active stage as a reason to suspend its lyric clock.
function windowMode(active: boolean) {
  return active && getCurrentWindow().label !== 'overlay'
}

export const api = {
  toggleStageFullscreen: () => invoke<boolean>('toggle_stage_fullscreen'),
  isStageFullscreen: () => invoke<boolean>('is_stage_fullscreen'),
  getBootstrap: async () => {
    const data = await invoke<BootstrapPayload>('get_bootstrap')
    data.ktvActive = windowMode(data.ktvActive)
    return data
  },
  getMediaSnapshot: () => invoke<MediaSnapshot>('get_media_snapshot'),
  getTopSongs: () => invoke<CatalogSong[]>('get_top_songs'),
  searchSongs: (keyword: string, page: number) => invoke<SongPage>('search_songs', { keyword, page }),
  requestSong: (id: number) => invoke<void>('request_song', { id }),
  enterKtvMode: () => invoke<AudioTelemetry>('enter_ktv_mode'),
  setClickThrough: (locked: boolean) => invoke<void>('set_click_through', { locked }),
  setOverlayHidden: (hidden: boolean) => invoke<void>('set_overlay_hidden', { hidden }),
  adjustOffsetMs: (delta: number) => invoke<AppSettings>('adjust_offset_ms', { delta }),
  resetOffsetMs: () => invoke<AppSettings>('reset_offset_ms'),
  adjustFontSize: (delta: number) => invoke<AppSettings>('adjust_font_size', { delta }),
  setLyricFont: (font: string) => invoke<AppSettings>('set_lyric_font', { font }),
  setLyricColor: (color: string) => invoke<AppSettings>('set_lyric_color', { color }),
  refreshFonts: () => invoke<FontOption[]>('refresh_fonts'),
  openFontsDir: () => invoke<void>('open_fonts_dir'),
  mediaControl: (action: 'play_pause' | 'next' | 'prev') =>
    invoke<boolean>('media_control', { action }),
  mediaSeek: (positionMs: number, trackGeneration?: number) =>
    invoke<boolean>('media_seek', { positionMs, trackGeneration: trackGeneration ?? null }),
  listAudioDevices: () => invoke<AudioDeviceInfo[]>('list_audio_devices'),
  setSpeakerRoute: (output: string | null) => invoke<AudioTelemetry>('set_speaker_route', { output }),
  setSpeakerVolume: (percent: number) => invoke<void>('set_speaker_volume', { percent }),
  setAudioDevices: (inputDevice: string | null, outputDevice: string | null) =>
    invoke<AudioTelemetry>('set_audio_devices', { inputDevice, outputDevice }),
  setBgmDevice: (bgmDevice: string | null) =>
    invoke<AudioTelemetry>('set_bgm_device', { bgmDevice }),
  setBgmPitch: (semitones: number) =>
    invoke<AudioTelemetry>('set_bgm_pitch', { semitones }),
  setVocalParams: (params: VocalParams, preset?: string | null) =>
    invoke<AppSettings>('set_vocal_params', { params, preset: preset ?? null }),
  applyVocalPreset: (preset: string) => invoke<AppSettings>('apply_vocal_preset', { preset }),
  setMonitorEnabled: (enabled: boolean, sessionId: number) => invoke<AudioTelemetry>('set_monitor_enabled', { enabled, sessionId }),
  playTestTone: () => invoke<void>('play_test_tone'),
  applyVoiceCheck: (tuning: VoiceTuning | null) => invoke<AppSettings>('apply_voice_check', { tuning }),
  setRecording: (enabled: boolean) => invoke<string>('set_recording', { enabled }),
  openRecordingsDir: () => invoke<void>('open_recordings_dir'),

  onPlayback: (cb: (p: PlaybackState) => void): Promise<UnlistenFn> =>
    listen<PlaybackState>('lyra://playback', (e) => cb(e.payload)),
  onLyrics: (cb: (s: MediaSnapshot) => void): Promise<UnlistenFn> =>
    listen<MediaSnapshot>('lyra://lyrics', (e) => cb(e.payload)),
  onSettings: (cb: (s: AppSettings) => void): Promise<UnlistenFn> =>
    listen<AppSettings>('lyra://settings', (e) => cb(e.payload)),
  onFonts: (cb: (f: FontOption[]) => void): Promise<UnlistenFn> =>
    listen<FontOption[]>('lyra://fonts', (e) => cb(e.payload)),
  onAudioTelemetry: (cb: (t: AudioTelemetry) => void): Promise<UnlistenFn> =>
    listen<AudioTelemetry>('lyra://audio-telemetry', (e) => cb(e.payload)),
  onMode: (cb: (ktvActive: boolean) => void): Promise<UnlistenFn> =>
    listen<boolean>('lyra://mode', (e) => cb(windowMode(e.payload))),
  onRecordingFinished: (cb: (name: string) => void): Promise<UnlistenFn> =>
    listen<string>('lyra://recording-finished', (e) => cb(e.payload)),

  currentWindow: () => getCurrentWindow(),
}

/** Find active line index (last line with startMs <= posMs), or -1 before first line. */
export function findActiveLineIndex(lines: { startMs: number }[], posMs: number): number {
  let lo = 0
  let hi = lines.length
  while (lo < hi) {
    const mid = (lo + hi) >>> 1
    if (lines[mid].startMs <= posMs) lo = mid + 1
    else hi = mid
  }
  return lo - 1
}

export function clamp01(v: number): number {
  return v < 0 ? 0 : v > 1 ? 1 : v
}

export function formatSigned(value: number, digits?: number): string {
  const magnitude = digits == null ? String(Math.abs(value)) : Math.abs(value).toFixed(digits)
  return Number(magnitude) === 0 ? magnitude : (value < 0 ? '−' : '+') + magnitude
}

export function formatTime(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '00:00'
  const totalSec = Math.floor(ms / 1000)
  const m = Math.floor(totalSec / 60)
  const s = totalSec % 60
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}
