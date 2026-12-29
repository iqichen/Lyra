import React, { useCallback, useEffect, useRef, useState } from 'react'
import { clamp01, formatTime } from '../api'
import type { PlaybackClock } from '../clock'

export const TransportProgress = React.memo(function TransportProgress({
  clock,
  durationMs,
  isPlaying,
  canSeek,
  trackKey,
  trackGeneration,
  onSeek,
}: {
  clock: PlaybackClock
  durationMs: number
  isPlaying: boolean
  canSeek: boolean
  trackKey: string
  trackGeneration: number
  onSeek: (targetMs: number) => void
}) {
  const [displayMs, setDisplayMs] = useState(() => clock.now())
  const [dragMs, setDragMs] = useState<number | null>(null)
  const lastEmitRef = useRef(0)
  const lastValRef = useRef(-1)
  const barRef = useRef<HTMLDivElement | null>(null)
  const draggingRef = useRef(false)
  const dragMsRef = useRef<number | null>(null)

  // Always re-sync and cancel any active drag immediately when track or play state changes
  useEffect(() => {
    draggingRef.current = false
    dragMsRef.current = null
    setDragMs(null)
    const cur = clock.now()
    lastValRef.current = cur
    lastEmitRef.current = performance.now()
    setDisplayMs(cur)
  }, [clock, trackKey, trackGeneration, durationMs, isPlaying])

  useEffect(() => {
    return clock.subscribe((raw) => {
      if (draggingRef.current) return
      const now = performance.now()
      const jumped = Math.abs(raw - lastValRef.current) > 300
      if (!isPlaying || jumped || now - lastEmitRef.current >= 100) {
        lastEmitRef.current = now
        lastValRef.current = raw
        setDisplayMs(raw)
      }
    })
  }, [clock, isPlaying])

  const ratioFromClientX = useCallback((clientX: number) => {
    const el = barRef.current
    if (!el) return 0
    const rect = el.getBoundingClientRect()
    if (rect.width <= 0) return 0
    return clamp01((clientX - rect.left) / rect.width)
  }, [])

  const shownMs = dragMs !== null ? dragMs : displayMs
  const clampedMs = durationMs > 0 ? Math.min(durationMs, Math.max(0, shownMs)) : Math.max(0, shownMs)
  const progressPct = durationMs > 0 ? clamp01(clampedMs / durationMs) * 100 : 0

  return (
    <div className="flex items-center gap-3">
      <span className="text-[11px] font-mono tabular-nums text-white/40 w-10 text-right shrink-0">
        {formatTime(clampedMs)}
      </span>
      <div
        ref={barRef}
        className={`relative flex-1 h-5 flex items-center touch-none group ${
          canSeek && durationMs > 0 ? 'cursor-pointer' : 'cursor-default'
        }`}
        title={canSeek ? '点击或拖动跳转播放进度' : 'QQ 音乐未开放外部进度拖动，请在 QQ 音乐窗口调整进度'}
        onPointerDown={(e) => {
          if (!canSeek || durationMs <= 0) return
          e.currentTarget.setPointerCapture(e.pointerId)
          draggingRef.current = true
          const target = Math.round(ratioFromClientX(e.clientX) * durationMs)
          dragMsRef.current = target
          setDragMs(target)
        }}
        onPointerMove={(e) => {
          if (!draggingRef.current || durationMs <= 0) return
          const target = Math.round(ratioFromClientX(e.clientX) * durationMs)
          dragMsRef.current = target
          setDragMs(target)
        }}
        onPointerUp={(e) => {
          if (!draggingRef.current) return
          if (e.currentTarget.hasPointerCapture(e.pointerId)) {
            e.currentTarget.releasePointerCapture(e.pointerId)
          }
          draggingRef.current = false
          const target = dragMsRef.current
          dragMsRef.current = null
          setDragMs(null)
          if (target !== null) {
            lastValRef.current = target
            lastEmitRef.current = performance.now()
            setDisplayMs(target)
            onSeek(target)
          }
        }}
        onPointerCancel={() => {
          draggingRef.current = false
          dragMsRef.current = null
          setDragMs(null)
        }}
        onLostPointerCapture={() => {
          draggingRef.current = false
          dragMsRef.current = null
          setDragMs(null)
        }}
      >
        <div
          className={`w-full rounded-full bg-white/[0.12] overflow-hidden transition-[height] duration-200 ${
            dragMs !== null ? 'h-[3.5px]' : canSeek && durationMs > 0 ? 'h-[2px] group-hover:h-[3.5px]' : 'h-[2px]'
          }`}
        >
          <div className="h-full rounded-full bg-gradient-to-r from-amber-400/75 to-amber-200/95" style={{ width: `${progressPct}%` }} />
        </div>
        {canSeek && durationMs > 0 && (
          <div
            className={`absolute top-1/2 -translate-y-1/2 -translate-x-1/2 w-2.5 h-2.5 shadow-[0_0_12px_rgba(253,230,138,0.8)] rounded-full bg-amber-200 pointer-events-none transition-opacity duration-150 ${
              dragMs !== null ? 'opacity-100' : 'opacity-0 group-hover:opacity-100'
            }`}
            style={{ left: `${progressPct}%` }}
          />
        )}
      </div>
      <span className="text-[11px] font-mono tabular-nums text-white/40 w-10 text-left shrink-0">
        {formatTime(durationMs)}
      </span>
    </div>
  )
})
