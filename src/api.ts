import { convertFileSrc, invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import type {
  AppSettings,
  AudioDeviceInfo,
  AudioTelemetry,
  BootstrapPayload,
  FontOption,
  LyricsPayload,
  MediaSnapshot,
  PlaybackState,
  VocalParams,
} from './types'

export function fontAssetUrl(font: FontOption): string {
  return convertFileSrc(`${font.id}__${font.revision}`, 'lyrafont')
}

export function coverAssetUrl(coverId: string | null | undefined): string | null {
  return coverId ? convertFileSrc(coverId, 'lyracover') : null
}

export const api = {
  getBootstrap: () => invoke<BootstrapPayload>('get_bootstrap'),
  getMediaSnapshot: () => invoke<MediaSnapshot>('get_media_snapshot'),
  enterKtvMode: () => invoke<AudioTelemetry>('enter_ktv_mode'),
  exitKtvMode: () => invoke<void>('exit_ktv_mode'),
  setClickThrough: (locked: boolean) => invoke<void>('set_click_through', { locked }),
  setOverlayHidden: (hidden: boolean) => invoke<void>('set_overlay_hidden', { hidden }),
  saveOverlayPosition: (x: number, y: number) => invoke<void>('save_overlay_position', { x, y }),
  adjustOffsetMs: (delta: number) => invoke<AppSettings>('adjust_offset_ms', { delta }),
  resetOffsetMs: () => invoke<AppSettings>('reset_offset_ms'),
  setBilingual: (enabled: boolean) => invoke<AppSettings>('set_bilingual', { enabled }),
  setFontSize: (size: number) => invoke<AppSettings>('set_font_size', { size }),
  adjustFontSize: (delta: number) => invoke<AppSettings>('adjust_font_size', { delta }),
  setLyricFont: (font: string) => invoke<AppSettings>('set_lyric_font', { font }),
  refreshFonts: () => invoke<FontOption[]>('refresh_fonts'),
  openFontsDir: () => invoke<void>('open_fonts_dir'),
  setOverlaySurface: (surface: 'light' | 'dark') =>
    invoke<AppSettings>('set_overlay_surface', { surface }),
  mediaControl: (action: 'play_pause' | 'next' | 'prev') =>
    invoke<boolean>('media_control', { action }),
  mediaSeek: (positionMs: number, trackGeneration?: number) =>
    invoke<boolean>('media_seek', { positionMs, trackGeneration: trackGeneration ?? null }),
  listAudioDevices: () => invoke<AudioDeviceInfo[]>('list_audio_devices'),
  setAudioDevices: (inputDevice: string | null, outputDevice: string | null) =>
    invoke<AudioTelemetry>('set_audio_devices', { inputDevice, outputDevice }),
  setExclusiveConfig: (exclusiveMode: boolean, bgmDevice: string | null) =>
    invoke<AudioTelemetry>('set_exclusive_config', { exclusiveMode, bgmDevice }),
  setVocalParams: (params: VocalParams, preset?: string | null) =>
    invoke<AppSettings>('set_vocal_params', { params, preset: preset ?? null }),
  applyVocalPreset: (preset: string) => invoke<AppSettings>('apply_vocal_preset', { preset }),
  setMonitorEnabled: (enabled: boolean) => invoke<AudioTelemetry>('set_monitor_enabled', { enabled }),
  playTestTone: () => invoke<void>('play_test_tone'),

  onPlayback: (cb: (p: PlaybackState) => void): Promise<UnlistenFn> =>
    listen<PlaybackState>('lyra://playback', (e) => cb(e.payload)),
  onLyrics: (cb: (l: LyricsPayload | null) => void): Promise<UnlistenFn> =>
    listen<LyricsPayload | null>('lyra://lyrics', (e) => cb(e.payload)),
  onSettings: (cb: (s: AppSettings) => void): Promise<UnlistenFn> =>
    listen<AppSettings>('lyra://settings', (e) => cb(e.payload)),
  onFonts: (cb: (f: FontOption[]) => void): Promise<UnlistenFn> =>
    listen<FontOption[]>('lyra://fonts', (e) => cb(e.payload)),
  onAudioTelemetry: (cb: (t: AudioTelemetry) => void): Promise<UnlistenFn> =>
    listen<AudioTelemetry>('lyra://audio-telemetry', (e) => cb(e.payload)),
  onMode: (cb: (ktvActive: boolean) => void): Promise<UnlistenFn> =>
    listen<boolean>('lyra://mode', (e) => cb(e.payload)),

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

export function formatTime(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '00:00'
  const totalSec = Math.floor(ms / 1000)
  const m = Math.floor(totalSec / 60)
  const s = totalSec % 60
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}
