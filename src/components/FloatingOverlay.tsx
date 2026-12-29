import React, { useEffect, useRef, useState } from 'react'
import { Contrast, Lock, Maximize2, Pause, Play, SkipBack, SkipForward, X } from 'lucide-react'
import { api, clamp01, findActiveLineIndex } from '../api'
import { PlaybackClock } from '../clock'
import { useLyricFont } from '../fonts'
import type { AppSettings, FontOption, LyricLine, LyricsPayload, PlaybackState } from '../types'

type SurfaceTone = 'dark' | 'light'

interface FloatPalette {
  c1: string
  c2: string
  unsung: string
  mainFilter: string
  subColor: string
  transColor: string
  subShadow: string
}

const EMPTY_LINES: LyricLine[] = []
const MAX_LINE_WIDTH_PX = 740
const SURFACE_STORAGE_KEY = 'lyra.overlay.surface'

const DARK_PALETTE: FloatPalette = {
  c1: '#F59E0B',
  c2: '#FDE68A',
  unsung: 'rgba(255, 255, 255, 0.92)',
  mainFilter: 'drop-shadow(0 1px 2px rgba(0, 0, 0, 0.92)) drop-shadow(0 4px 16px rgba(0, 0, 0, 0.72))',
  subColor: 'rgba(255, 255, 255, 0.76)',
  transColor: 'rgba(254, 243, 199, 0.86)',
  subShadow: '0 1px 3px rgba(0, 0, 0, 0.90), 0 3px 12px rgba(0, 0, 0, 0.65)',
}

const LIGHT_PALETTE: FloatPalette = {
  c1: '#B45309',
  c2: '#D97706',
  unsung: 'rgba(24, 30, 44, 0.90)',
  mainFilter:
    'drop-shadow(0 0 6px rgba(255, 255, 255, 0.98)) drop-shadow(0 0 14px rgba(255, 255, 255, 0.92)) drop-shadow(0 1px 2px rgba(255, 255, 255, 0.96))',
  subColor: 'rgba(30, 41, 59, 0.78)',
  transColor: 'rgba(146, 64, 14, 0.88)',
  subShadow: '0 0 6px rgba(255, 255, 255, 0.98), 0 0 12px rgba(255, 255, 255, 0.92)',
}

function readStoredSurface(): SurfaceTone {
  try {
    return window.localStorage.getItem(SURFACE_STORAGE_KEY) === 'light' ? 'light' : 'dark'
  } catch {
    return 'dark'
  }
}

function fitFontSize(text: string, baseSize: number, minSize = 18): number {
  let units = 0
  for (const ch of text) {
    units += ch.charCodeAt(0) > 127 ? 1 : 0.54
  }
  const estPx = units * baseSize * 1.04
  if (estPx <= MAX_LINE_WIDTH_PX) return baseSize
  return Math.max(minSize, Math.floor(baseSize * (MAX_LINE_WIDTH_PX / estPx)))
}

/**
 * Isolated 60/120fps word-sweep leaf component.
 * Subscribes directly to PlaybackClock so toolbar/shell NEVER re-render on animation frames.
 */
const SweptLine = React.memo(function SweptLine({
  line,
  clock,
  offsetMs,
  baseFontSize,
  fontFamily,
  palette,
}: {
  line: LyricLine
  clock: PlaybackClock
  offsetMs: number
  baseFontSize: number
  fontFamily: string
  palette: FloatPalette
}) {
  const [posMs, setPosMs] = useState(() => clock.now() + offsetMs)

  useEffect(() => {
    return clock.subscribe((raw) => setPosMs(raw + offsetMs))
  }, [clock, offsetMs])

  const fontSize = fitFontSize(line.text, baseFontSize, 18)

  return (
    <div
      className="overlay-line-enter font-medium leading-[1.24] tracking-wide whitespace-pre"
      style={{ fontSize, fontFamily, filter: palette.mainFilter }}
    >
      {line.words.length > 0 ? (
        line.words.map((w, idx) => {
          const p = clamp01((posMs - w.startMs) / Math.max(1, w.durationMs))
          const pct = (p * 100).toFixed(1)
          const edge = Math.min(100, p * 100 + 4.5).toFixed(1)
          const lifted = p > 0 && p < 1
          return (
            <span
              key={idx}
              className="inline-block whitespace-pre px-[0.05em] -mx-[0.05em] transition-transform duration-150 ease-out"
              style={{
                transform: lifted ? 'translateY(-1.5px)' : 'translateY(0)',
                backgroundImage: `linear-gradient(90deg, ${palette.c1} 0%, ${palette.c2} ${pct}%, ${palette.unsung} ${edge}%)`,
                WebkitBackgroundClip: 'text',
                backgroundClip: 'text',
                color: 'transparent',
              }}
            >
              {w.text}
            </span>
          )
        })
      ) : (
        <span
          className="inline-block whitespace-pre px-[0.05em] -mx-[0.05em]"
          style={{
            backgroundImage: `linear-gradient(90deg, ${palette.c1} 0%, ${palette.c2} ${(
              clamp01((posMs - line.startMs) / Math.max(1, line.durationMs)) * 100
            ).toFixed(1)}%, ${palette.unsung} 100%)`,
            WebkitBackgroundClip: 'text',
            backgroundClip: 'text',
            color: 'transparent',
          }}
        >
          {line.text}
        </span>
      )}
    </div>
  )
})

const SubLine = React.memo(function SubLine({
  text,
  fontSize,
  fontFamily,
  isTranslation,
  palette,
}: {
  text: string
  fontSize: number
  fontFamily: string
  isTranslation: boolean
  palette: FloatPalette
}) {
  const fitted = fitFontSize(text, fontSize, 12)
  return (
    <div
      className="mt-1.5 leading-snug tracking-wide whitespace-nowrap"
      style={{
        fontSize: fitted,
        fontFamily,
        color: isTranslation ? palette.transColor : palette.subColor,
        textShadow: palette.subShadow,
      }}
    >
      {text}
    </div>
  )
})

export function FloatingOverlay() {
  const [settings, setSettings] = useState<AppSettings | null>(null)
  const [playback, setPlayback] = useState<PlaybackState | null>(null)
  const [lyrics, setLyrics] = useState<LyricsPayload | null>(null)
  const [fonts, setFonts] = useState<FontOption[]>([])
  const [ktvActive, setKtvActive] = useState(false)
  const [hovered, setHovered] = useState(false)
  const [activeIdx, setActiveIdx] = useState(-1)
  const [badgeText, setBadgeText] = useState<string | null>(null)
  const [surface, setSurface] = useState<SurfaceTone>(readStoredSurface)

  const clockRef = useRef<PlaybackClock | null>(null)
  if (!clockRef.current) {
    clockRef.current = new PlaybackClock()
  }
  const clock = clockRef.current

  const prevLockRef = useRef<boolean | null>(null)
  const latestRevRef = useRef(0)
  const lyricRevRef = useRef(0)
  const playbackRef = useRef<PlaybackState | null>(null)
  const badgeTimer = useRef<number | null>(null)

  const flashBadge = (msg: string) => {
    setBadgeText(msg)
    if (badgeTimer.current) window.clearTimeout(badgeTimer.current)
    badgeTimer.current = window.setTimeout(() => setBadgeText(null), 1500)
  }

  useEffect(() => {
    let mounted = true
    let unsubs: (() => void)[] = []

    const applyPlayback = (pb: PlaybackState) => {
      if (pb.revision < latestRevRef.current) return
      if (pb.revision > latestRevRef.current) latestRevRef.current = pb.revision
      playbackRef.current = pb
      clock.ingest(pb)
      setPlayback((prev) =>
        prev &&
        prev.connected === pb.connected &&
        prev.isPlaying === pb.isPlaying &&
        prev.trackGeneration === pb.trackGeneration &&
        prev.trackKey === pb.trackKey &&
        prev.title === pb.title &&
        prev.artist === pb.artist
          ? prev
          : pb,
      )
    }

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
          api.onMode((active) => {
            if (!mounted) return
            setKtvActive(active)
            if (!active) {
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
          api.onSettings((s) => {
            if (!mounted) return
            if (prevLockRef.current !== null && prevLockRef.current !== s.clickThrough) {
              flashBadge(s.clickThrough ? '已锁定穿透 · 中键解锁' : '已解锁 · 可拖动')
              if (s.clickThrough) setHovered(false)
            }
            prevLockRef.current = s.clickThrough
            setSettings(s)
          }),
        ])
        if (!mounted) {
          registered.forEach((fn) => fn())
          return
        }
        unsubs = registered

        const b = await api.getBootstrap()
        if (!mounted) return
        prevLockRef.current = b.settings.clickThrough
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
      if (badgeTimer.current) window.clearTimeout(badgeTimer.current)
      clock.destroy()
      unsubs.forEach((fn) => fn())
    }
  }, [clock])

  const overlayVisible = !ktvActive && !(settings?.overlayHidden ?? false)
  useEffect(() => {
    clock.setActive(overlayVisible)
  }, [clock, overlayVisible])

  const offsetMs = settings?.offsetMs ?? 0
  const matchedLyrics =
    lyrics &&
    playback &&
    lyrics.trackGeneration === playback.trackGeneration &&
    lyrics.trackKey === playback.trackKey
      ? lyrics
      : null
  const lines = matchedLyrics?.lines ?? EMPTY_LINES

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

  const { fontFamily } = useLyricFont(fonts, settings?.lyricFont, overlayVisible)

  const currentLine = activeIdx >= 0 ? lines[activeIdx] : null
  const nextLine = activeIdx + 1 < lines.length ? lines[activeIdx + 1] : null
  const songLabel =
    playback?.connected && playback.title
      ? `${playback.title}${playback.artist ? ' · ' + playback.artist : ''}`
      : 'Lyra · 等待 QQ 音乐播放'

  const baseFontSize = Math.min(44, Math.max(22, settings?.fontSize ?? 32))
  const subFontSize = Math.max(13, Math.round(baseFontSize * 0.46))
  const palette = surface === 'light' ? LIGHT_PALETTE : DARK_PALETTE

  const nudgeFontSize = async (deltaPx: number) => {
    const updated = await api.adjustFontSize(deltaPx)
    flashBadge(`字号 ${updated.fontSize}px`)
  }

  const toggleSurface = () => {
    const next: SurfaceTone = surface === 'dark' ? 'light' : 'dark'
    setSurface(next)
    try {
      window.localStorage.setItem(SURFACE_STORAGE_KEY, next)
    } catch {
      // Ignore storage failures
    }
    flashBadge(next === 'dark' ? '深色桌面配色' : '浅色桌面配色')
  }

  const showToolbar = hovered && !settings?.clickThrough
  const subText =
    currentLine?.translation ||
    nextLine?.text ||
    (!playback?.connected ? '悬停可拖动或回到 K 歌主舞台' : null)
  const subIsTranslation = Boolean(currentLine?.translation)

  return (
    <div className="w-full h-full flex flex-col items-center justify-center overflow-hidden select-none px-5 py-3">
      <div
        className="relative inline-flex flex-col items-center max-w-[800px]"
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
      >
        {/* Top hover-only slim pure-icon toolbar */}
        <div
          className={`mb-2 overlay-toolbar rounded-full px-2 py-1 flex items-center gap-0.5 transition-all duration-150 ${
            showToolbar
              ? 'opacity-100 translate-y-0 pointer-events-auto'
              : 'opacity-0 translate-y-1 pointer-events-none'
          }`}
        >
          <button
            type="button"
            className="overlay-btn"
            title="上一首"
            onClick={() => api.mediaControl('prev')}
          >
            <SkipBack strokeWidth={1.65} size={13} />
          </button>
          <button
            type="button"
            className="overlay-btn"
            title={playback?.isPlaying ? '暂停' : '播放'}
            onClick={() => api.mediaControl('play_pause')}
          >
            {playback?.isPlaying ? (
              <Pause strokeWidth={1.75} size={13} />
            ) : (
              <Play strokeWidth={1.75} size={13} />
            )}
          </button>
          <button
            type="button"
            className="overlay-btn"
            title="下一首"
            onClick={() => api.mediaControl('next')}
          >
            <SkipForward strokeWidth={1.65} size={13} />
          </button>

          <span className="h-3.5 w-px bg-white/[0.14] mx-1" />

          <button
            type="button"
            className="overlay-btn text-[11px] font-medium tracking-tight"
            title={`减小字号（当前 ${baseFontSize}px）`}
            onClick={() => nudgeFontSize(-2)}
          >
            A−
          </button>
          <button
            type="button"
            className="overlay-btn text-[11px] font-medium tracking-tight"
            title={`增大字号（当前 ${baseFontSize}px）`}
            onClick={() => nudgeFontSize(2)}
          >
            A+
          </button>

          <span className="h-3.5 w-px bg-white/[0.14] mx-1" />

          <button
            type="button"
            className="overlay-btn"
            title={surface === 'dark' ? '切换浅色桌面配色' : '切换深色桌面配色'}
            onClick={toggleSurface}
          >
            <Contrast strokeWidth={1.65} size={13} />
          </button>
          <button
            type="button"
            className="overlay-btn"
            title="锁定穿透（歌词区按鼠标中键解锁）"
            onClick={() => api.setClickThrough(true)}
          >
            <Lock strokeWidth={1.65} size={13} />
          </button>
          <button
            type="button"
            className="overlay-btn !text-amber-200/90 hover:!bg-amber-300/15 hover:!text-amber-100"
            title="回到 K 歌主舞台"
            onClick={() => api.enterKtvMode()}
          >
            <Maximize2 strokeWidth={1.65} size={13} />
          </button>
          <button
            type="button"
            className="overlay-btn !text-white/55 hover:!text-white"
            title="隐藏悬浮歌词（托盘可恢复）"
            onClick={() => api.setOverlayHidden(true)}
          >
            <X strokeWidth={1.65} size={13} />
          </button>
        </div>

        {/* Pure Ambient Float (Scheme 1): borderless at rest, delicate drag halo on hover */}
        <div
          data-tauri-drag-region
          className={`relative rounded-2xl px-7 py-2.5 text-center cursor-grab active:cursor-grabbing border transition-[background-color,border-color,box-shadow] duration-200 ${
            showToolbar
              ? surface === 'light'
                ? 'overlay-float-hover-light'
                : 'overlay-float-hover-dark'
              : 'border-transparent bg-transparent'
          }`}
        >
          <div className="relative flex flex-col items-center pointer-events-none">
            {currentLine ? (
              <SweptLine
                key={currentLine.startMs}
                line={currentLine}
                clock={clock}
                offsetMs={offsetMs}
                baseFontSize={baseFontSize}
                fontFamily={fontFamily}
                palette={palette}
              />
            ) : (
              <div
                className="font-medium tracking-wide leading-[1.24] whitespace-nowrap"
                style={{
                  fontSize: fitFontSize(songLabel, Math.min(baseFontSize, 30), 16),
                  fontFamily,
                  filter: palette.mainFilter,
                  backgroundImage: `linear-gradient(90deg, ${palette.c1} 0%, ${palette.c2} 100%)`,
                  WebkitBackgroundClip: 'text',
                  backgroundClip: 'text',
                  color: 'transparent',
                }}
              >
                {songLabel}
              </div>
            )}

            {subText && (
              <SubLine
                text={subText}
                fontSize={subFontSize}
                fontFamily={fontFamily}
                isTranslation={subIsTranslation}
                palette={palette}
              />
            )}
          </div>

          {/* Transient feedback chip pinned to bottom rim — zero static layout shift */}
          <div
            className={`pointer-events-none absolute -bottom-3.5 left-1/2 -translate-x-1/2 whitespace-nowrap rounded-full border border-white/[0.14] bg-[#131622]/95 px-3 py-0.5 shadow-lg text-[11px] font-medium text-amber-200 tracking-wide transition-all duration-150 ${
              badgeText ? 'opacity-100 translate-y-0' : 'opacity-0 translate-y-1'
            }`}
          >
            {badgeText ?? '\u00A0'}
          </div>
        </div>
      </div>
    </div>
  )
}
