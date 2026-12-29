import type { MediaSnapshot, PlaybackState } from './types'

// A tick may overtake a slower bootstrap. It supersedes the position, not the lyrics.
export function canMergeLyrics(snapshot: MediaSnapshot, current: PlaybackState | null, lyricRevision: number) {
  const next = snapshot.playback
  if (next.revision < lyricRevision) return false
  return !current || next.revision > current.revision ||
    (current.trackGeneration === next.trackGeneration && current.trackKey === next.trackKey)
}

export type MediaAction = 'play_pause' | 'prev' | 'next'
export async function controlPlayback(
  send: (action: MediaAction) => Promise<boolean>, action: MediaAction, notify: (text: string) => void,
) {
  try {
    if (!(await send(action))) notify('播放控制失败，请检查 QQ 音乐和系统媒体传输控件')
  } catch (error) {
    notify(String(error))
  }
}
