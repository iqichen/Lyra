import React, { useEffect, useRef, useState } from 'react'
import { Pause, Play, SkipBack, SkipForward } from 'lucide-react'
import { api, clamp01, findActiveLineIndex } from '../api'
import { PlaybackClock } from '../clock'
import { useLyricFont } from '../fonts'
import type { AppSettings, FontOption, LyricLine, LyricsPayload, PlaybackState } from '../types'

interface AmberTheme {
  c1: string
  c2: string
  unsung: string
  subColor: string
  haloStroke: string
  haloWidth: string
  subHaloWidth: string
}

const EMPTY_LINES: LyricLine[] = []

const LIGHT_AMBER: AmberTheme = {
  c1: '#C2410C',
  c2: '#EA580C',
  unsung: '#3F3B37',
  subColor: '#524E4A',
  haloStroke: 'rgba(255, 255, 255, 0.94)',
  haloWidth: '4.5px',
  subHaloWidth: '3.2px',
}

const DARK_AMBER: AmberTheme = {
  c1: '#F59E0B',
  c2: '#FDE68A',
  unsung: 'rgba(255, 255, 255, 0.72)',
  subColor: 'rgba(254, 243, 199, 0.82)',
  haloStroke: 'rgba(10, 12, 18, 0.86)',
  haloWidth: '3.5px',
  subHaloWidth: '2.6px',
}

function fitFontSize(text: string, baseSize: number): number {
  let units = 0
  for (const ch of text) {
    units += ch.charCodeAt(0) > 127 ? 1 : 0.54
  }
  const maxWidthPx = 696
  const estPx = units * baseSize * 1.03
  if (estPx <= maxWidthPx) return baseSize
  return Math.max(20, Math.floor(baseSize * (maxWidthPx / estPx)))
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
  theme,
}: {
  line: LyricLine
  clock: PlaybackClock
  offsetMs: number
  baseFontSize: number
  fontFamily: string
  theme: AmberTheme
}) {
  const [posMs, setPosMs] = useState(() => clock.now() + offsetMs)

  useEffect(() => {
    return clock.subscribe((raw) => setPosMs(raw + offsetMs))
  }, [clock, offsetMs])

  const fontSize = fitFontSize(line.text, baseFontSize)

  return (
    <div
      className="relative leading-[1.2] tracking-wide whitespace-pre"
      style={{ fontSize, fontFamily }}
    >
      {/* Pure-vector sharp halo behind text: mirrors the EXACT same per-word DOM layout as the fill layer
          so italic/proportional/spaced fonts NEVER drift or misalign even by 1px! */}
      <div
        aria-hidden
        className="absolute inset-0 pointer-events-none select-none"
        style={{
          color: theme.haloStroke,
          WebkitTextStroke: `${theme.haloWidth} ${theme.haloStroke}`,
          paintOrder: 'stroke fill',
        }}
      >
        {line.words.length > 0 ? (
          line.words.map((w, idx) => (
            <span key={idx} className="inline-block whitespace-pre px-[0.06em] -mx-[0.06em]">
              {w.text}
            </span>
          ))
        ) : (
          <span className="inline-block whitespace-pre px-[0.06em] -mx-[0.06em]">
            {line.text}
          </span>
        )}
      </div>

      {/* Crisp word-by-word Amber Gold gradient fill */}
      <div className="relative">
        {line.words.length > 0 ? (
          line.words.map((w, idx) => {
            const p = clamp01((posMs - w.startMs) / Math.max(1, w.durationMs))
            const pct = (p * 100).toFixed(1)
            const edge = Math.min(100, p * 100 + 3.5).toFixed(1)
            return (
              <span
                key={idx}
                className="inline-block whitespace-pre px-[0.06em] -mx-[0.06em]"
                style={{
                  backgroundImage: `linear-gradient(90deg, ${theme.c1} 0%, ${theme.c2} ${pct}%, ${theme.unsung} ${edge}%)`,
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
            className="inline-block whitespace-pre px-[0.06em] -mx-[0.06em]"
            style={{
              backgroundImage: `linear-gradient(90deg, ${theme.c1} 0%, ${theme.c2} ${(
                clamp01((posMs - line.startMs) / Math.max(1, line.durationMs)) * 100
              ).toFixed(1)}%, ${theme.unsung} 100%)`,
              WebkitBackgroundClip: 'text',
              backgroundClip: 'text',
              color: 'transparent',
            }}
          >
            {line.text}
          </span>
        )}
      </div>
    </div>
  )
})

const CrispSubLine = React.memo(function CrispSubLine({
  text,
  fontSize,
  fontFamily,
  theme,
}: {
  text: string
  fontSize: number
  fontFamily: string
  theme: AmberTheme
}) {
  const fitted = fitFontSize(text, fontSize)
  return (
    <div
      className="relative mt-1 leading-snug whitespace-nowrap"
      style={{ fontSize: fitted, fontFamily }}
    >
      <div
        aria-hidden
        className="absolute inset-0 pointer-events-none"
        style={{
          color: theme.haloStroke,
          WebkitTextStroke: `${theme.subHaloWidth} ${theme.haloStroke}`,
          paintOrder: 'stroke fill',
        }}
      >
        {text}
      </div>
      <div className="relative" style={{ color: theme.subColor }}>
        {text}
      </div>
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
    badgeTimer.current = window.setTimeout(() => setBadgeText(null), 1400)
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
              // A lyrics event can beat its playback event. Never re-anchor
              // the clock for lyrics alone on the already active track.
              if (!pb || pb.trackGeneration !== snap.playback.trackGeneration ||
                pb.trackKey !== snap.playback.trackKey) applyPlayback(snap.playback)
            }
            if (snap.playback.trackGeneration !== playbackRef.current?.trackGeneration ||
                snap.playback.trackKey !== playbackRef.current.trackKey) return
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
                  if (!mounted || snap.playback.revision < Math.max(latestRevRef.current, lyricRevRef.current)) return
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
      clock.destroy()
      unsubs.forEach((fn) => fn())
    }
  }, [clock])

  // Completely halt RAF & defer font loading when hidden or in KTV mode
  const overlayVisible = !ktvActive && !(settings?.overlayHidden ?? false)
  useEffect(() => {
    clock.setActive(overlayVisible)
  }, [clock, overlayVisible])

  const offsetMs = settings?.offsetMs ?? 0
  // Strict track ownership check: NEVER show previous track's lyrics!
  const matchedLyrics =
    lyrics &&
    playback &&
    lyrics.trackGeneration === playback.trackGeneration &&
    lyrics.trackKey === playback.trackKey
      ? lyrics
      : null
  const lines = matchedLyrics?.lines ?? EMPTY_LINES

  // Update activeIdx ONLY when crossing a lyric line boundary (not 60-120x/sec!)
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

  const { activeFont, fontFamily } = useLyricFont(fonts, settings?.lyricFont, overlayVisible)

  const currentLine = activeIdx >= 0 ? lines[activeIdx] : null
  const nextLine = activeIdx + 1 < lines.length ? lines[activeIdx + 1] : null
  const showTranslation = Boolean(settings?.bilingual && currentLine?.translation)
  const songLabel =
    playback?.connected && playback.title
      ? `${playback.title}${playback.artist ? ' · ' + playback.artist : ''}`
      : 'Lyra · 等待 QQ 音乐播放'

  const theme = settings?.overlaySurface === 'dark' ? DARK_AMBER : LIGHT_AMBER
  const baseFontSize = settings?.fontSize ?? 40
  const subFontSize = Math.max(18, Math.round(baseFontSize * 0.55))

  const adjustOffset = async (deltaMs: number) => {
    const updated = await api.adjustOffsetMs(deltaMs)
    const sec = (updated.offsetMs / 1000).toFixed(1)
    flashBadge(`歌词偏移 ${updated.offsetMs > 0 ? '+' : ''}${sec}s`)
  }

  const nudgeFontSize = async (deltaPx: number) => {
    const updated = await api.adjustFontSize(deltaPx)
    flashBadge(`字号 ${updated.fontSize}px`)
  }

  const cycleFont = async () => {
    if (fonts.length === 0) {
      await api.openFontsDir()
      flashBadge('请将字体文件放入 fonts 文件夹')
      return
    }
    const idx = activeFont ? fonts.findIndex((f) => f.id === activeFont.id) : -1
    const next = fonts[(idx + 1) % fonts.length]
    await api.setLyricFont(next.id)
    flashBadge(`字体 · ${next.label}`)
  }

  const toggleSurface = async () => {
    const next = settings?.overlaySurface === 'dark' ? 'light' : 'dark'
    await api.setOverlaySurface(next)
    flashBadge(next === 'dark' ? '深色桌面模式' : '浅色桌面模式')
  }

  const handleWheel = (e: React.WheelEvent) => {
    if (settings?.clickThrough) return
    const delta = e.deltaY < 0 ? 100 : -100
    adjustOffset(delta)
  }

  // Intro standby: show song title on main line (avoid duplicating lines[0] with the preview subline!)
  const standbyText = songLabel

  return (
    <div className="w-full h-full flex flex-col items-center justify-center overflow-hidden select-none">
      {/* Tight hit/hover wrapper hugging ONLY the icon bar + lyric content */}
      <div
        data-tauri-drag-region
        className="inline-flex flex-col items-center max-w-[720px] px-2 py-0.5 cursor-grab active:cursor-grabbing"
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        onWheel={handleWheel}
      >
        {/* Top floating toolbar */}
        <div
          className={`mb-1.5 text-xs whitespace-nowrap flex items-center gap-0.5 rounded-full border border-white/15 bg-[#16120E]/95 px-2 py-1 shadow-lg transition-all duration-150 ${
            hovered && !settings?.clickThrough
              ? 'opacity-100 translate-y-0 pointer-events-auto'
              : 'opacity-0 -translate-y-0.5 pointer-events-none'
          }`}
        >
          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/85 hover:bg-white/15 hover:text-white transition"
            title="上一首"
            onClick={() => api.mediaControl('prev')}
          >
            <SkipBack strokeWidth={1.5} size={12} />
          </button>
          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white hover:bg-white/15 transition"
            title={playback?.isPlaying ? '暂停' : '播放'}
            onClick={() => api.mediaControl('play_pause')}
          >
            {playback?.isPlaying ? <Pause strokeWidth={1.5} size={12} /> : <Play strokeWidth={1.5} size={12} />}
          </button>
          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/85 hover:bg-white/15 hover:text-white transition"
            title="下一首"
            onClick={() => api.mediaControl('next')}
          >
            <SkipForward strokeWidth={1.5} size={12} />
          </button>

          <div className="h-3 w-px bg-white/15 mx-0.5" />

          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/85 hover:bg-white/15 hover:text-white transition"
            title="歌词推后 0.1s"
            onClick={() => adjustOffset(-100)}
          >
            −
          </button>
          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/85 hover:bg-white/15 hover:text-white transition"
            title="歌词提前 0.1s"
            onClick={() => adjustOffset(100)}
          >
            +
          </button>

          <div className="h-3 w-px bg-white/15 mx-0.5" />

          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/80 hover:bg-white/15 transition"
            title={
              activeFont
                ? `切换字体（当前：${activeFont.label}，共 ${fonts.length} 款）`
                : '打开 fonts 文件夹添加字体'
            }
            onClick={cycleFont}
          >
            字体
          </button>
          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/85 hover:bg-white/15 hover:text-white transition"
            title={`减小字号 −2px（当前 ${baseFontSize}px）`}
            onClick={() => nudgeFontSize(-2)}
          >
            小
          </button>
          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/85 hover:bg-white/15 hover:text-white transition"
            title={`增大字号 +2px（当前 ${baseFontSize}px）`}
            onClick={() => nudgeFontSize(2)}
          >
            大
          </button>

          <div className="h-3 w-px bg-white/15 mx-0.5" />

          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/80 hover:bg-white/15 hover:text-white transition"
            title={settings?.overlaySurface === 'dark' ? '切换浅色桌面适配' : '切换深色桌面适配'}
            onClick={toggleSurface}
          >
            {settings?.overlaySurface === 'dark' ? '浅' : '深'}
          </button>

          <button
            className={`w-6 h-6 rounded-full flex items-center justify-center transition ${
              settings?.bilingual
                ? 'text-white bg-white/10 hover:bg-white/20'
                : 'text-white/55 hover:bg-white/15 hover:text-white'
            }`}
            title="双语翻译"
            onClick={() => api.setBilingual(!(settings?.bilingual ?? true))}
          >
            双语
          </button>

          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/85 hover:bg-white/15 hover:text-white transition"
            title="锁定穿透（歌词区按鼠标中键最高优先锁定/解锁）"
            onClick={() => api.setClickThrough(true)}
          >
            穿透
          </button>

          <button
            className="px-2 text-white/80 hover:text-white"
            title="进入 K 歌主舞台"
            onClick={() => api.enterKtvMode()}
          >
            进入 K 歌主舞台
          </button>

          <button
            className="w-6 h-6 rounded-full flex items-center justify-center text-white/60 hover:bg-white/15 hover:text-white transition"
            title="隐藏（托盘可恢复）"
            onClick={() => api.setOverlayHidden(true)}
          >
            隐藏
          </button>
        </div>

        {/* Main current lyric line */}
        <div className="flex flex-col items-center text-center pointer-events-none">
          {currentLine ? (
            <SweptLine
              line={currentLine}
              clock={clock}
              offsetMs={offsetMs}
              baseFontSize={baseFontSize}
              fontFamily={fontFamily}
              theme={theme}
            />
          ) : (
            <div
              className="relative tracking-wide leading-[1.2] whitespace-nowrap"
              style={{
                fontSize: fitFontSize(standbyText, Math.min(baseFontSize, 34)),
                fontFamily,
              }}
            >
              <div
                aria-hidden
                className="absolute inset-0 pointer-events-none"
                style={{
                  color: theme.haloStroke,
                  WebkitTextStroke: `${theme.haloWidth} ${theme.haloStroke}`,
                  paintOrder: 'stroke fill',
                }}
              >
                {standbyText}
              </div>
              <div
                className="relative"
                style={{
                  backgroundImage: `linear-gradient(90deg, ${theme.c1}, ${theme.c2})`,
                  WebkitBackgroundClip: 'text',
                  backgroundClip: 'text',
                  color: 'transparent',
                }}
              >
                {standbyText}
              </div>
            </div>
          )}

          {showTranslation && currentLine?.translation ? (
            <CrispSubLine
              text={currentLine.translation}
              fontSize={subFontSize}
              fontFamily={fontFamily}
              theme={theme}
            />
          ) : nextLine ? (
            <CrispSubLine
              text={nextLine.text}
              fontSize={subFontSize}
              fontFamily={fontFamily}
              theme={theme}
            />
          ) : null}
        </div>

        {/* Bottom symmetric status pill */}
        <div
          className={`pointer-events-none mt-1.5 flex items-center justify-center rounded-full border border-white/15 bg-[#16120E]/95 px-3.5 py-1 shadow-lg text-xs font-medium text-amber-200 tracking-wide transition-all duration-150 ${
            badgeText ? 'opacity-100 translate-y-0' : 'opacity-0 translate-y-0.5'
          }`}
        >
          {badgeText ?? '\u00A0'}
        </div>
      </div>
    </div>
  )
}
