import React, { useEffect, useRef } from 'react'
import type { PlaybackClock } from '../clock'
import { useActiveLineIndex } from '../lyricSync'
import { getLyricColorPreset, type LyricColorPreset } from '../lyricTheme'
import type { LyricLine } from '../types'
import { LyricSweep } from './LyricSweep'

/** Memoized inactive lyric row — NEVER re-renders during 60/120fps word sweep! */
const InactiveStageRow = React.memo(function InactiveStageRow({
  line,
  distance,
  bilingual,
  fontFamily,
  canSeek,
  onSeek,
}: {
  line: LyricLine
  distance: number
  bilingual: boolean
  fontFamily: string
  canSeek: boolean
  onSeek: (startMs: number) => void
}) {
  const absDist = Math.abs(distance)
  const blurPx = absDist <= 1 ? 0 : Math.min(1.8, (absDist - 1) * 0.6)
  const opacity = absDist <= 1 ? 0.80 : Math.max(0.32, 0.66 - (absDist - 1) * 0.12)

  return (
    <button
      type="button"
      onClick={() => canSeek && onSeek(line.startMs)}
      className={`group w-full text-center rounded-2xl px-6 py-3.5 transition-all duration-500 ease-out focus:outline-none focus-visible:ring-1 focus-visible:ring-white/25 ${
        canSeek ? 'cursor-pointer hover:!opacity-95 hover:!blur-0 hover:bg-white/[0.05]' : 'cursor-default'
      }`}
      style={{
        opacity,
        filter: blurPx > 0 ? `blur(${blurPx}px)` : undefined,
        fontFamily,
      }}
    >
      <div className="text-[clamp(16px,min(2.2vw,3.8vh),28px)] tracking-wide leading-[1.35] text-white drop-shadow-[0_2px_12px_rgba(0,0,0,0.92)]">
        {line.text}
      </div>
      {bilingual && line.translation && (
        <div className="mt-1.5 text-[clamp(11px,min(1.25vw,2.2vh),15px)] text-white/65 drop-shadow-[0_2px_10px_rgba(0,0,0,0.72)]">
          {line.translation}
        </div>
      )}
    </button>
  )
})

/** Isolated 60/120fps active lyric row — shares LyricSweep & color presets with FloatingOverlay! */
const ActiveStageRow = React.memo(function ActiveStageRow({
  line,
  clock,
  offsetMs,
  bilingual,
  fontFamily,
  colorPreset,
  canSeek,
  onSeek,
}: {
  line: LyricLine
  clock: PlaybackClock
  offsetMs: number
  bilingual: boolean
  fontFamily: string
  colorPreset: LyricColorPreset
  canSeek: boolean
  onSeek: (startMs: number) => void
}) {
  return (
    <button
      type="button"
      onClick={() => canSeek && onSeek(line.startMs)}
      className={`group w-full text-center rounded-2xl px-6 py-4 transition-all duration-500 ease-out scale-[1.03] origin-center focus:outline-none focus-visible:ring-1 focus-visible:ring-white/25 ${
        canSeek ? 'cursor-pointer' : 'cursor-default'
      }`}
      style={{ fontFamily }}
    >
      <LyricSweep
        line={line}
        clock={clock}
        offsetMs={offsetMs}
        palette={colorPreset.dark}
        liftPx={3}
        wrap
        className="text-[clamp(24px,min(3.8vw,6.8vh),54px)] font-medium tracking-wide leading-[1.26] drop-shadow-[0_4px_22px_rgba(0,0,0,0.95)]"
      />

      {bilingual && line.translation && (
        <div
          className="mt-2 text-[clamp(13px,min(1.5vw,2.6vh),19px)] drop-shadow-[0_2px_12px_rgba(0,0,0,0.92)]"
          style={{ color: colorPreset.stageTranslation }}
        >
          {line.translation}
        </div>
      )}
    </button>
  )
})

export const LyricsCanvas = React.memo(function LyricsCanvas({
  lines,
  clock,
  offsetMs,
  bilingual,
  fontFamily,
  lyricColor,
  canSeek,
  ktvActive,
  handleLyricSeek,
  openPicker,
  hasSong,
}: {
  lines: LyricLine[]
  clock: PlaybackClock
  offsetMs: number
  bilingual: boolean
  fontFamily: string
  lyricColor?: string
  canSeek: boolean
  ktvActive: boolean
  handleLyricSeek: (ms: number) => void
  openPicker: () => void
  hasSong: boolean
}) {
  const activeIdx = useActiveLineIndex(clock, lines, offsetMs)
  const activeRowRef = useRef<HTMLDivElement | null>(null)
  const prevActiveIdxRef = useRef(-1)
  const colorPreset = getLyricColorPreset(lyricColor)

  useEffect(() => {
    if (!ktvActive) return
    const prev = prevActiveIdxRef.current
    prevActiveIdxRef.current = activeIdx
    const bigJump = Math.abs(activeIdx - prev) > 3 || prev < 0
    const row = activeRowRef.current
    if (!row) return
    row.scrollIntoView({ behavior: bigJump ? 'auto' : 'smooth', block: 'center' })
    const center = () => row.scrollIntoView({ behavior: 'instant', block: 'center' })
    window.addEventListener('resize', center)
    return () => window.removeEventListener('resize', center)
  }, [activeIdx, lines, bilingual, fontFamily, ktvActive])

  return (
    <main className="relative flex min-h-0 flex-1 mt-[clamp(74px,13vh,94px)]">
      {lines.length > 0 ? (
        <div className="lyra-scroll min-w-0 flex-1 overflow-y-auto [overflow-wrap:anywhere] px-8 lg:px-16 py-[calc(50vh-clamp(74px,13vh,94px))] [scrollbar-width:none] space-y-2.5 [mask-image:linear-gradient(to_bottom,transparent_0%,black_16%,black_84%,transparent_100%)]">
          <div className="max-w-[clamp(56rem,68vw,90rem)] mx-auto space-y-2.5">
            {lines.map((line, i) => {
              const isActive = i === activeIdx
              return (
                <div key={`${line.startMs}-${i}`} ref={isActive ? activeRowRef : null}>
                  {isActive ? (
                    <ActiveStageRow
                      line={line}
                      clock={clock}
                      offsetMs={offsetMs}
                      bilingual={bilingual}
                      fontFamily={fontFamily}
                      colorPreset={colorPreset}
                      canSeek={canSeek}
                      onSeek={handleLyricSeek}
                    />
                  ) : (
                    <InactiveStageRow
                      line={line}
                      distance={activeIdx < 0 ? i + 1 : i - activeIdx}
                      bilingual={bilingual}
                      fontFamily={fontFamily}
                      canSeek={canSeek}
                      onSeek={handleLyricSeek}
                    />
                  )}
                </div>
              )
            })}
          </div>
        </div>
      ) : (
        <div className="m-auto text-center space-y-5">
          <p className="tracking-[0.18em] text-white/55">{hasSong ? '等待歌词' : '在 QQ 音乐播放一首歌'}</p>
          <button onClick={openPicker}>点歌</button>
        </div>
      )}
    </main>
  )
})
