import React, { useEffect, useState } from 'react'
import { clamp01 } from '../api'
import type { PlaybackClock } from '../clock'
import type { LyricTonePalette } from '../lyricTheme'
import type { LyricLine } from '../types'

/**
 * Isolated 60/120fps word-by-word sweep renderer shared by KtvStage and FloatingOverlay.
 * Only this leaf subscribes to PlaybackClock so parent layouts stay zero-render during playback.
 */
export const LyricSweep = React.memo(function LyricSweep({
  line,
  clock,
  offsetMs,
  palette,
  liftPx = 2,
  wrap = false,
  className = '',
  style,
}: {
  line: LyricLine
  clock: PlaybackClock
  offsetMs: number
  palette: Pick<LyricTonePalette, 'c1' | 'c2' | 'unsung'>
  liftPx?: number
  wrap?: boolean
  className?: string
  style?: React.CSSProperties
}) {
  const [posMs, setPosMs] = useState(() => clock.now() + offsetMs)

  useEffect(() => {
    return clock.subscribe((raw) => setPosMs(raw + offsetMs))
  }, [clock, offsetMs])

  const wordClass = wrap
    ? 'inline-block max-w-full whitespace-pre-wrap px-[0.06em] -mx-[0.06em] transition-transform duration-150 ease-out'
    : 'inline-block whitespace-pre px-[0.05em] -mx-[0.05em] transition-transform duration-150 ease-out'

  return (
    <div className={className} style={style}>
      {line.words.length > 0 ? (
        line.words.map((w, idx) => {
          const p = clamp01((posMs - w.startMs) / Math.max(1, w.durationMs))
          const pct = (p * 100).toFixed(1)
          const edge = Math.min(100, p * 100 + 4.5).toFixed(1)
          const lifted = liftPx > 0 && p > 0 && p < 1
          return (
            <span
              key={idx}
              className={wordClass}
              style={{
                transform: lifted ? `translateY(-${liftPx}px)` : 'translateY(0)',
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
          className={wordClass}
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
