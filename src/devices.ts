import type { AudioDeviceInfo, AudioTelemetry } from './types'

export function resolveDevice(devices: AudioDeviceInfo[], key: string | null | undefined) {
  const matches = devices.filter(d => d.id === key || d.name === key)
  return matches.length === 1 ? matches[0] : undefined
}

export function speakerOptions(devices: AudioDeviceInfo[], headphones?: string | null) {
  return devices.filter(d => !d.isInput && d.id !== headphones && d.name !== headphones &&
    (d.kind === 'speaker' || d.kind === 'other'))
}

export function speakerSelection(speakers: AudioDeviceInfo[], saved: string | null) {
  if (saved) return resolveDevice(speakers, saved)
  return speakers.length === 1 ? speakers[0] : undefined
}

export function sameIndicators(a: AudioTelemetry | null, b: AudioTelemetry): boolean {
  return !!a && a.sessionId === b.sessionId && a.online === b.online &&
    a.recovering === b.recovering && a.error === b.error && a.speakerMode === b.speakerMode &&
    a.monitorEnabled === b.monitorEnabled && a.speakerPercent === b.speakerPercent &&
    a.recording === b.recording && a.recordingSec === b.recordingSec &&
    a.recordingFailed === b.recordingFailed && a.feedbackLimited === b.feedbackLimited &&
    a.bgmActive === b.bgmActive && a.bridgeReconnecting === b.bridgeReconnecting &&
    a.bgmPitchSemitones === b.bgmPitchSemitones && a.bgmPitchDelayMs === b.bgmPitchDelayMs &&
    a.clipping === b.clipping && a.denoiseDelayMs === b.denoiseDelayMs &&
    (!b.monitorEnabled || (a.inputPeakDb <= -95) === (b.inputPeakDb <= -95))
}
