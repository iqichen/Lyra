import React, { useEffect, useRef, useState } from 'react'
import { Contrast, Lock, Maximize2, Pause, Play, SkipBack, SkipForward, X } from 'lucide-react'
import { api } from '../api'
import { useLyricFont } from '../fonts'
import { useActiveLineIndex, useLyricSession } from '../lyricSync'
import { getLyricColorPreset, type LyricTonePalette, type SurfaceTone } from '../lyricTheme'
import type { AudioTelemetry, PlaybackState } from '../types'
import { controlPlayback } from '../media'
import { LyricSweep } from './LyricSweep'

const MAX_LINE_WIDTH_PX = 740
const SURFACE_STORAGE_KEY = 'lyra.overlay.surface'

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

function sameOverlayPlayback(prev: PlaybackState, next: PlaybackState): boolean {
  return (
    prev.connected === next.connected &&
    prev.isPlaying === next.isPlaying &&
    prev.trackGeneration === next.trackGeneration &&
    prev.trackKey === next.trackKey &&
    prev.title === next.title &&
    prev.artist === next.artist
  )
}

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
  palette: LyricTonePalette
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
  const [indicators, setIndicators] = useState<AudioTelemetry | null>(null)
  useEffect(() => {
    let active = true
    const sub = api.onAudioTelemetry(t => { if (active) setIndicators(t) })
    return () => {
      active = false
      void sub.then(off => off()).catch(() => {})
    }
  }, [])
  const [hovered, setHovered] = useState(false)
  const [badgeText, setBadgeText] = useState<string | null>(null)
  const [surface, setSurface] = useState<SurfaceTone>(readStoredSurface)

  const prevLockRef = useRef<boolean | null>(null)
  const badgeTimer = useRef<number | null>(null)

  const flashBadge = (msg: string) => {
    setBadgeText(msg)
    if (badgeTimer.current) window.clearTimeout(badgeTimer.current)
    badgeTimer.current = window.setTimeout(() => setBadgeText(null), 1500)
  }

  useEffect(() => {
    let disposed = false
    let unsub: (() => void) | null = null
    api.onRecordingFinished((name) => {
      if (!disposed) flashBadge('录制完成 · ' + name)
    }).then((fn) => {
      if (disposed) fn()
      else unsub = fn
    }).catch(() => {})
    return () => {
      disposed = true
      unsub?.()
      if (badgeTimer.current) window.clearTimeout(badgeTimer.current)
    }
  }, [])

  const { settings, playback, lines, fonts, ktvActive, clock } = useLyricSession({
    api,
    resyncWhenKtvActive: false,
    samePlayback: sameOverlayPlayback,
    onBootstrap: (b) => {
      setIndicators(prev => prev ?? b.telemetry)
      prevLockRef.current = b.settings.clickThrough
    },
    onSettingsUpdate: (s) => {
      if (prevLockRef.current !== null && prevLockRef.current !== s.clickThrough) {
        flashBadge(s.clickThrough ? '已锁定穿透 · 中键解锁' : '已解锁 · 可拖动')
        if (s.clickThrough) setHovered(false)
      }
      prevLockRef.current = s.clickThrough
    },
  })

  const live = ktvActive ? null : indicators
  const overlayVisible = !ktvActive && !(settings?.overlayHidden ?? false)
  useEffect(() => {
    clock.setActive(overlayVisible)
  }, [clock, overlayVisible])

  const offsetMs = (settings?.offsetMs ?? 0) - Math.round(live?.bgmPitchDelayMs ?? 0)
  const activeIdx = useActiveLineIndex(clock, lines, offsetMs)
  const { fontFamily } = useLyricFont(fonts, settings?.lyricFont, overlayVisible)

  const currentLine = activeIdx >= 0 ? lines[activeIdx] : null
  const nextLine = activeIdx + 1 < lines.length ? lines[activeIdx + 1] : null
  const songLabel =
    playback?.connected && playback.title
      ? `${playback.title}${playback.artist ? ' · ' + playback.artist : ''}`
      : 'Lyra · 等待 QQ 音乐播放'

  const baseFontSize = Math.min(44, Math.max(22, settings?.fontSize ?? 32))
  const subFontSize = Math.max(13, Math.round(baseFontSize * 0.46))
  const colorPreset = getLyricColorPreset(settings?.lyricColor)
  const palette = surface === 'light' ? colorPreset.light : colorPreset.dark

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
        {(live?.recording || live?.monitorEnabled || live?.bridgeReconnecting) && (
          <span role="status" style={{ top: showToolbar ? -22 : 4 }} className="pointer-events-none absolute left-1/2 -translate-x-1/2 whitespace-nowrap rounded-full bg-black/80 px-2.5 py-1 text-[11px] text-rose-200">
            {[live.recording && '● 录音中', live.monitorEnabled && (live.feedbackLimited ? '疑似啸叫 · 已降音' : '人声已开启'),
              live.bridgeReconnecting && '伴奏重连中'].filter(Boolean).join(' · ')}
          </span>
        )}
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
            onClick={() => controlPlayback(api.mediaControl, 'prev', flashBadge)}
          >
            <SkipBack strokeWidth={1.65} size={13} />
          </button>
          <button
            type="button"
            className="overlay-btn"
            title={playback?.isPlaying ? '暂停' : '播放'}
            onClick={() => controlPlayback(api.mediaControl, 'play_pause', flashBadge)}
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
            onClick={() => controlPlayback(api.mediaControl, 'next', flashBadge)}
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

        {/* Pure Ambient Float: borderless at rest, delicate drag halo on hover */}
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
              <LyricSweep
                key={currentLine.startMs}
                line={currentLine}
                clock={clock}
                offsetMs={offsetMs}
                palette={palette}
                liftPx={1.5}
                className="overlay-line-enter font-medium leading-[1.24] tracking-wide whitespace-pre"
                style={{
                  fontSize: fitFontSize(currentLine.text, baseFontSize, 18),
                  fontFamily,
                  filter: palette.mainFilter,
                }}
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
