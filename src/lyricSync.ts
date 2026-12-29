import { useCallback, useEffect, useRef, useState } from 'react'
import { findActiveLineIndex } from './api'
import { PlaybackClock } from './clock'
import type {
  AppSettings,
  BootstrapPayload,
  FontOption,
  LyricLine,
  LyricsPayload,
  MediaSnapshot,
  PlaybackState,
} from './types'

const EMPTY_LINES: LyricLine[] = []

type SessionApi = {
  getBootstrap: () => Promise<BootstrapPayload>
  getMediaSnapshot: () => Promise<MediaSnapshot>
  onPlayback: (cb: (p: PlaybackState) => void) => Promise<() => void>
  onLyrics: (cb: (s: MediaSnapshot) => void) => Promise<() => void>
  onFonts: (cb: (f: FontOption[]) => void) => Promise<() => void>
  onSettings: (cb: (s: AppSettings) => void) => Promise<() => void>
  onMode: (cb: (ktvActive: boolean) => void) => Promise<() => void>
}

interface UseLyricSessionOptions {
  api: SessionApi
  enabled?: boolean
  resyncWhenKtvActive: boolean
  samePlayback: (prev: PlaybackState, next: PlaybackState) => boolean
  onBootstrap?: (b: BootstrapPayload) => void
  onSettingsUpdate?: (s: AppSettings) => void
  onModeChange?: (ktvActive: boolean) => void
}

/**
 * Shared atomic playback/lyrics/settings/font synchronization hook used by BOTH
 * KtvStage and FloatingOverlay so track ownership, revision guards, and clock
 * anchoring stay 100% consistent across windows.
 */
export function useLyricSession({
  api,
  enabled = true,
  resyncWhenKtvActive,
  samePlayback,
  onBootstrap,
  onSettingsUpdate,
  onModeChange,
}: UseLyricSessionOptions) {
  const [settings, setSettings] = useState<AppSettings | null>(null)
  const [playback, setPlayback] = useState<PlaybackState | null>(null)
  const [lyrics, setLyrics] = useState<LyricsPayload | null>(null)
  const [fonts, setFonts] = useState<FontOption[]>([])
  const [ktvActive, setKtvActive] = useState(false)

  const clockRef = useRef<PlaybackClock | null>(null)
  if (!clockRef.current) {
    clockRef.current = new PlaybackClock()
  }
  const clock = clockRef.current

  const latestRevRef = useRef(0)
  const lyricRevRef = useRef(0)
  const playbackRef = useRef<PlaybackState | null>(null)
  const callbacksRef = useRef({ samePlayback, onBootstrap, onSettingsUpdate, onModeChange })
  callbacksRef.current = { samePlayback, onBootstrap, onSettingsUpdate, onModeChange }

  const applyPlayback = useCallback(
    (pb: PlaybackState) => {
      if (pb.revision < latestRevRef.current) return
      if (pb.revision > latestRevRef.current) latestRevRef.current = pb.revision
      playbackRef.current = pb
      clock.ingest(pb)
      setPlayback((prev) => (prev && callbacksRef.current.samePlayback(prev, pb) ? prev : pb))
    },
    [clock],
  )

  useEffect(() => {
    let mounted = true
    let unsubs: (() => void)[] = []

    if (!enabled) return () => clock.destroy()
    ;(async () => {
      try {
        const registered = await Promise.all([
          api.onPlayback((pb) => {
            if (mounted) applyPlayback(pb)
          }),
          api.onLyrics((snap) => {
            if (!mounted || snap.playback.revision < lyricRevRef.current) return
            const pb = playbackRef.current
            if (!pb || snap.playback.revision > pb.revision) {
              if (
                !pb ||
                pb.trackGeneration !== snap.playback.trackGeneration ||
                pb.trackKey !== snap.playback.trackKey
              ) {
                applyPlayback(snap.playback)
              }
            }
            if (
              snap.playback.trackGeneration !== playbackRef.current?.trackGeneration ||
              snap.playback.trackKey !== playbackRef.current.trackKey
            ) {
              return
            }
            lyricRevRef.current = snap.playback.revision
            setLyrics(snap.lyrics)
          }),
          api.onFonts((f) => mounted && setFonts(f)),
          api.onSettings((s) => {
            if (!mounted) return
            callbacksRef.current.onSettingsUpdate?.(s)
            setSettings(s)
          }),
          api.onMode((active) => {
            if (!mounted) return
            setKtvActive(active)
            callbacksRef.current.onModeChange?.(active)
            if (active === resyncWhenKtvActive) {
              api
                .getMediaSnapshot()
                .then((snap) => {
                  if (
                    !mounted ||
                    snap.playback.revision < Math.max(latestRevRef.current, lyricRevRef.current)
                  ) {
                    return
                  }
                  lyricRevRef.current = snap.playback.revision
                  applyPlayback(snap.playback)
                  setLyrics(snap.lyrics)
                })
                .catch(() => {})
            }
          }),
        ])
        if (!mounted) {
          registered.forEach((fn) => fn())
          return
        }
        unsubs = registered

        const b = await api.getBootstrap()
        if (!mounted) return
        callbacksRef.current.onBootstrap?.(b)
        setSettings(b.settings)
        setFonts(b.fonts)
        setKtvActive(b.ktvActive)
        if (b.playback.revision >= Math.max(latestRevRef.current, lyricRevRef.current)) {
          lyricRevRef.current = b.playback.revision
          applyPlayback(b.playback)
          setLyrics(b.lyrics)
        }
      } catch {
        // Ignore teardown race
      }
    })()

    return () => {
      mounted = false
      clock.destroy()
      unsubs.forEach((fn) => fn())
    }
  }, [api, enabled, resyncWhenKtvActive, clock, applyPlayback])

  // Strict track ownership check: never render previous track's lyrics.
  const matchedLyrics =
    lyrics &&
    playback &&
    lyrics.trackGeneration === playback.trackGeneration &&
    lyrics.trackKey === playback.trackKey
      ? lyrics
      : null
  const lines = matchedLyrics?.lines ?? EMPTY_LINES

  return {
    settings,
    setSettings,
    playback,
    playbackRef,
    matchedLyrics,
    lines,
    fonts,
    setFonts,
    ktvActive,
    clock,
  }
}

/**
 * Tracks only active lyric line boundary crossings so parent components never
 * re-render at 60/120fps.
 */
export function useActiveLineIndex(clock: PlaybackClock, lines: LyricLine[], offsetMs: number): number {
  const [activeIdx, setActiveIdx] = useState(-1)

  useEffect(() => {
    if (lines.length === 0) {
      setActiveIdx(-1)
      return
    }
    return clock.subscribe((raw) => {
      const next = findActiveLineIndex(lines, raw + offsetMs)
      setActiveIdx((prev) => (prev === next ? prev : next))
    })
  }, [clock, lines, offsetMs])

  return activeIdx
}
