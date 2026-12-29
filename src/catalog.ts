import type { CatalogSong, PlaybackState } from './types'

const key = (s: string) => s.normalize('NFKC').toLowerCase().replace(/\s+/g, '')
const artists = (s: string) => s.split(/\s*(?:\/|、|;|；|&|,|，)\s*/).map(key).filter(Boolean).sort().join('|')

// SMTC exposes metadata, not the selected catalog ID. Wait for the timeline to catch up.
export function matchesSong(song: CatalogSong, pb: PlaybackState | null) {
  if (!pb?.connected || !pb.isPlaying || !song.artist || !pb.artist) return false
  if (key(song.title) !== key(pb.title) || artists(song.artist) !== artists(pb.artist)) return false
  if (song.album && pb.album && key(song.album) !== key(pb.album)) return false
  if (song.durationMs) return pb.durationMs > 0 && Math.abs(song.durationMs - pb.durationMs) <= 2500
  return Boolean(song.album && pb.album)
}
