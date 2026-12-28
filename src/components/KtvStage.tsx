import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  FolderOpen,
  Headphones,
  Languages,
  Maximize2,
  Mic,
  Minimize2,
  Minus,
  Music2,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  SkipBack,
  SkipForward,
  SlidersHorizontal,
  Sparkles,
  Volume2,
  X,
} from 'lucide-react'
import { api, clamp01, findActiveLineIndex, formatTime } from '../api'
import { PlaybackClock } from '../clock'
import { useCoverAsset } from '../cover'
import { useLyricFont } from '../fonts'
import type {
  AppSettings,
  AudioDeviceInfo,
  AudioTelemetry,
  FontOption,
  LyricLine,
  LyricsPayload,
  PlaybackState,
  VocalParams,
} from '../types'

const EMPTY_LINES: LyricLine[] = []

const PRESETS: { id: string; label: string; desc: string }[] = [
  { id: 'dry', label: '原声', desc: '纯净干声监听' },
  { id: 'ktv', label: 'KTV', desc: '自然包房混响' },
  { id: 'studio', label: '录音棚', desc: '紧致清亮人声' },
  { id: 'hall', label: '音乐厅', desc: '宽广沉浸空间' },
]

function dbToPercent(db: number): number {
  return Math.min(100, Math.max(0, ((db + 60) / 60) * 100))
}

const LevelMeter = React.memo(function LevelMeter({
  label,
  rmsDb,
  peakDb,
  clip,
}: {
  label: string
  rmsDb: number
  peakDb: number
  clip?: boolean
}) {
  const rmsPct = dbToPercent(rmsDb)
  const peakPct = dbToPercent(peakDb)
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-[11px] text-white/65">
        <span>{label}</span>
        <span className={clip ? 'text-rose-400 font-semibold' : 'font-mono text-white/55'}>
          {clip ? 'CLIP' : peakDb <= -95 ? '−∞ dB' : `${peakDb.toFixed(1)} dB`}
        </span>
      </div>
      <div className="relative h-2 w-full rounded-full bg-white/10 overflow-hidden">
        <div
          className="absolute inset-y-0 left-0 rounded-full bg-gradient-to-r from-amber-500 via-amber-300 to-amber-100 transition-[width] duration-75"
          style={{ width: `${rmsPct}%` }}
        />
        <div
          className={`absolute inset-y-0 w-1 rounded-full transition-[left] duration-75 ${
            clip ? 'bg-rose-400' : 'bg-white'
          }`}
          style={{ left: `calc(${peakPct}% - 2px)` }}
        />
      </div>
    </div>
  )
})

const ControlSlider = React.memo(function ControlSlider({
  label,
  value,
  min,
  max,
  step = 1,
  display,
  onChange,
}: {
  label: string
  value: number
  min: number
  max: number
  step?: number
  display: string
  onChange: (v: number) => void
}) {
  const pct = clamp01((value - min) / (max - min)) * 100
  return (
    <div className="space-y-1.5">
      <div className="flex items-center justify-between text-xs">
        <span className="text-white/75">{label}</span>
        <span className="font-mono text-[11px] text-amber-200/90">{display}</span>
      </div>
      <input
        type="range"
        className="lyra-slider w-full"
        min={min}
        max={max}
        step={step}
        value={value}
        style={{ backgroundSize: `${pct}% 100%` }}
        onChange={(e) => onChange(Number(e.target.value))}
      />
    </div>
  )
})

/** Memoized inactive lyric row — NEVER re-renders during 60/120fps word sweep! */
const InactiveStageRow = React.memo(function InactiveStageRow({
  line,
  distance,
  bilingual,
  fontFamily,
  onSeek,
}: {
  line: LyricLine
  distance: number
  bilingual: boolean
  fontFamily: string
  onSeek: (startMs: number) => void
}) {
  const absDist = Math.abs(distance)
  const blurPx = absDist <= 1 ? 0 : Math.min(1.8, (absDist - 1) * 0.6)
  const opacity = absDist <= 1 ? 0.66 : Math.max(0.22, 0.56 - (absDist - 1) * 0.12)

  return (
    <button
      type="button"
      onClick={() => onSeek(line.startMs)}
      className="group w-full text-center rounded-2xl px-6 py-3.5 transition-all duration-500 ease-out hover:!opacity-95 hover:!blur-0 hover:bg-white/[0.05]"
      style={{
        opacity,
        filter: blurPx > 0 ? `blur(${blurPx}px)` : undefined,
        fontFamily,
      }}
    >
      <div className="text-[24px] xl:text-[28px] tracking-wide leading-[1.35] text-white/90 drop-shadow-[0_4px_16px_rgba(0,0,0,0.72)]">
        {line.text}
      </div>
      {bilingual && line.translation && (
        <div className="mt-1.5 text-[14px] text-white/65 drop-shadow-[0_2px_10px_rgba(0,0,0,0.72)]">
          {line.translation}
        </div>
      )}
    </button>
  )
})

/** Isolated 60/120fps active lyric row — ONLY this single row ticks with PlaybackClock! */
const ActiveStageRow = React.memo(function ActiveStageRow({
  line,
  clock,
  offsetMs,
  bilingual,
  fontFamily,
  onSeek,
}: {
  line: LyricLine
  clock: PlaybackClock
  offsetMs: number
  bilingual: boolean
  fontFamily: string
  onSeek: (startMs: number) => void
}) {
  const [posMs, setPosMs] = useState(() => clock.now() + offsetMs)

  useEffect(() => {
    return clock.subscribe((raw) => setPosMs(raw + offsetMs))
  }, [clock, offsetMs])

  return (
    <button
      type="button"
      onClick={() => onSeek(line.startMs)}
      className="group w-full text-center rounded-2xl px-6 py-4 transition-all duration-500 ease-out scale-[1.03] origin-center"
      style={{ fontFamily }}
    >
      <div className="text-[38px] xl:text-[48px] tracking-wide leading-[1.26] drop-shadow-[0_10px_28px_rgba(0,0,0,0.78)]">
        {line.words.length > 0 ? (
          line.words.map((w, idx) => {
            const p = clamp01((posMs - w.startMs) / Math.max(1, w.durationMs))
            const pct = (p * 100).toFixed(1)
            const lifted = p > 0 && p < 1
            return (
              <span
                key={idx}
                className="inline-block whitespace-pre px-[0.06em] -mx-[0.06em] transition-transform duration-150"
                style={{
                  transform: lifted ? 'translateY(-3px)' : 'translateY(0)',
                  backgroundImage: `linear-gradient(90deg, #F59E0B 0%, #FDE68A ${pct}%, rgba(255,255,255,0.54) ${Math.min(
                    100,
                    p * 100 + 4.5,
                  ).toFixed(1)}%)`,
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
            style={{
              backgroundImage: `linear-gradient(90deg, #F59E0B 0%, #FDE68A ${(
                clamp01((posMs - line.startMs) / Math.max(1, line.durationMs)) * 100
              ).toFixed(1)}%, rgba(255,255,255,0.54) 100%)`,
              WebkitBackgroundClip: 'text',
              backgroundClip: 'text',
              color: 'transparent',
            }}
          >
            {line.text}
          </span>
        )}
      </div>

      {bilingual && line.translation && (
        <div className="mt-2 text-[17px] text-amber-100/90 drop-shadow-[0_3px_12px_rgba(0,0,0,0.78)]">
          {line.translation}
        </div>
      )}
    </button>
  )
})

/** Isolated transport progress bar — accurate at ~10Hz playing, instant when paused/seeking/dragging! */
const TransportProgress = React.memo(function TransportProgress({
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
  const clampedMs =
    durationMs > 0 ? Math.min(durationMs, Math.max(0, shownMs)) : Math.max(0, shownMs)
  const progressPct = durationMs > 0 ? clamp01(clampedMs / durationMs) * 100 : 0

  return (
    <div className="w-full max-w-xl flex items-center gap-2.5 text-[11px] font-mono text-white/55 select-none">
      <span className="w-11 text-right tabular-nums">{formatTime(clampedMs)}</span>
      <div
        ref={barRef}
        className={`flex-1 h-4 relative group flex items-center ${
          canSeek ? 'cursor-pointer' : 'cursor-default'
        }`}
        title={
          canSeek
            ? '点击或拖动跳转播放进度'
            : 'QQ 音乐未开放外部进度拖动，请在 QQ 音乐窗口调整进度'
        }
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
          className={`w-full h-1.5 rounded-full bg-white/15 overflow-hidden transition-[height] duration-150 ${
            canSeek ? 'group-hover:h-2' : ''
          }`}
        >
          <div
            className="h-full rounded-full bg-gradient-to-r from-amber-500 via-amber-400 to-amber-200"
            style={{ width: `${progressPct}%` }}
          />
        </div>
        {durationMs > 0 && (
          <div
            className={`absolute top-1/2 -translate-y-1/2 -translate-x-1/2 w-3 h-3 rounded-full bg-amber-100 shadow-[0_0_10px_rgba(245,158,11,0.85)] pointer-events-none transition-opacity duration-150 ${
              dragMs !== null ? 'opacity-100 scale-110' : 'opacity-85 group-hover:opacity-100'
            }`}
            style={{ left: `${progressPct}%` }}
          />
        )}
      </div>
      <span className="w-11 tabular-nums">{formatTime(durationMs)}</span>
    </div>
  )
})

export function KtvStage() {
  const [settings, setSettings] = useState<AppSettings | null>(null)
  const [playback, setPlayback] = useState<PlaybackState | null>(null)
  const [lyrics, setLyrics] = useState<LyricsPayload | null>(null)
  const [fonts, setFonts] = useState<FontOption[]>([])
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([])
  const [telemetry, setTelemetry] = useState<AudioTelemetry | null>(null)
  const [ktvActive, setKtvActive] = useState(false)
  const [drawerOpen, setDrawerOpen] = useState(true)
  const [maximized, setMaximized] = useState(false)
  const [activeIdx, setActiveIdx] = useState(-1)
  const [toast, setToast] = useState<string | null>(null)

  const clockRef = useRef<PlaybackClock | null>(null)
  if (!clockRef.current) {
    clockRef.current = new PlaybackClock()
  }
  const clock = clockRef.current

  const activeRowRef = useRef<HTMLDivElement | null>(null)
  const prevActiveIdxRef = useRef(-1)
  const latestRevRef = useRef(0)
  const playbackRef = useRef<PlaybackState | null>(null)
  const toastTimer = useRef<number | null>(null)

  const showToast = useCallback((msg: string) => {
    setToast(msg)
    if (toastTimer.current) window.clearTimeout(toastTimer.current)
    toastTimer.current = window.setTimeout(() => setToast(null), 4000)
  }, [])

  const applyPlayback = useCallback(
    (pb: PlaybackState) => {
      if (pb.revision > 0 && pb.revision < latestRevRef.current) return
      if (pb.revision > latestRevRef.current) latestRevRef.current = pb.revision
      playbackRef.current = pb
      clock.ingest(pb)
      setPlayback((prev) =>
        prev &&
        prev.connected === pb.connected &&
        prev.isPlaying === pb.isPlaying &&
        prev.canSeek === pb.canSeek &&
        prev.trackGeneration === pb.trackGeneration &&
        prev.trackKey === pb.trackKey &&
        prev.title === pb.title &&
        prev.artist === pb.artist &&
        prev.album === pb.album &&
        prev.durationMs === pb.durationMs &&
        prev.coverId === pb.coverId
          ? prev
          : pb,
      )
    },
    [clock],
  )

  useEffect(() => {
    let mounted = true
    let unsubs: (() => void)[] = []

    // Register listeners FIRST, then fetch atomic bootstrap so zero events are ever lost or overwritten!
    ;(async () => {
      try {
        const registered = await Promise.all([
          api.onPlayback((pb) => {
            if (mounted) applyPlayback(pb)
          }),
          api.onLyrics((l) => {
            if (!mounted) return
            if (l && playbackRef.current && l.trackGeneration !== playbackRef.current.trackGeneration) {
              return
            }
            setLyrics(l)
          }),
          api.onFonts((f) => mounted && setFonts(f)),
          api.onSettings((s) => mounted && setSettings(s)),
          api.onAudioTelemetry((t) => mounted && setTelemetry(t)),
          api.onMode((active) => {
            if (!mounted) return
            setKtvActive(active)
            if (active) {
              // Lightweight atomic snapshot sync on window re-show (never stale lyrics/cover!)
              api
                .getMediaSnapshot()
                .then((snap) => {
                  if (!mounted) return
                  applyPlayback(snap.playback)
                  setLyrics(snap.lyrics)
                })
                .catch(() => {})
              api.listAudioDevices().then((d) => mounted && setDevices(d)).catch(() => {})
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
        setSettings(b.settings)
        setFonts(b.fonts)
        setDevices(b.devices)
        setTelemetry(b.telemetry)
        setKtvActive(b.ktvActive)
        if (b.playback.revision >= latestRevRef.current) {
          applyPlayback(b.playback)
          setLyrics(b.lyrics)
        }
      } catch {
        // Ignore startup race on window teardown
      }
    })()

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        api.exitKtvMode()
      }
    }
    window.addEventListener('keydown', onKeyDown)

    return () => {
      mounted = false
      window.removeEventListener('keydown', onKeyDown)
      clock.destroy()
      unsubs.forEach((fn) => fn())
    }
  }, [clock, applyPlayback])

  // Completely halt RAF & CSS background animations while Stage is hidden
  useEffect(() => {
    clock.setActive(ktvActive)
  }, [clock, ktvActive])

  const offsetMs = settings?.offsetMs ?? 0
  // Strict track ownership guard: NEVER display previous track's lyrics!
  const matchedLyrics =
    lyrics &&
    playback &&
    lyrics.trackGeneration === playback.trackGeneration &&
    lyrics.trackKey === playback.trackKey
      ? lyrics
      : null
  const lines = matchedLyrics?.lines ?? EMPTY_LINES

  // Update activeIdx ONLY when crossing a lyric line boundary (zero 60/120fps root re-renders!)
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

  useEffect(() => {
    if (!ktvActive) return
    const prev = prevActiveIdxRef.current
    prevActiveIdxRef.current = activeIdx
    const bigJump = Math.abs(activeIdx - prev) > 3 || prev < 0
    activeRowRef.current?.scrollIntoView({
      behavior: bigJump ? 'auto' : 'smooth',
      block: 'center',
    })
  }, [activeIdx, matchedLyrics?.trackGeneration, ktvActive])

  const { fontFamily } = useLyricFont(fonts, settings?.lyricFont, ktvActive)
  const coverUrl = useCoverAsset(playback?.coverId, ktvActive)

  const inputDevices = useMemo(() => devices.filter((d) => d.isInput), [devices])
  const outputDevices = useMemo(() => devices.filter((d) => !d.isInput), [devices])

  const handleSeek = useCallback(
    async (targetMs: number) => {
      const cur = playbackRef.current
      if (!cur?.canSeek) {
        showToast('QQ 音乐未开放外部进度跳转，请在 QQ 音乐内拖动进度条')
        return
      }
      clock.manualSeek(targetMs)
      try {
        const accepted = await api.mediaSeek(targetMs, cur.trackGeneration)
        if (!accepted) {
          clock.revertSeek()
          showToast('QQ 音乐未接受本次跳转，请在 QQ 音乐内拖动进度条')
        }
      } catch {
        clock.revertSeek()
      }
    },
    [clock, showToast],
  )

  const handleLyricSeek = useCallback(
    (lineStartMs: number) => {
      handleSeek(Math.max(0, lineStartMs - offsetMs))
    },
    [handleSeek, offsetMs],
  )

  const updateVocal = (patch: Partial<VocalParams>, customPreset?: string) => {
    if (!settings) return
    const next: VocalParams = { ...settings.vocal, ...patch }
    const nextPreset = customPreset !== undefined ? customPreset : settings.vocalPreset
    setSettings({ ...settings, vocal: next, vocalPreset: nextPreset })
    api.setVocalParams(next, nextPreset)
  }

  const toggleMonitor = async () => {
    if (!settings) return
    const target = !Boolean(telemetry?.monitorEnabled ?? settings.vocal.monitorEnabled)
    setSettings((prev) =>
      prev ? { ...prev, vocal: { ...prev.vocal, monitorEnabled: target } } : prev,
    )
    try {
      const t = await api.setMonitorEnabled(target)
      setTelemetry(t)
      if (target) showToast('耳返已开启 · 建议佩戴耳机并注意音量')
    } catch (err) {
      showToast(String(err))
    }
  }

  const handleTestTone = async () => {
    try {
      await api.playTestTone()
      showToast('已向耳机发送测试音')
    } catch (err) {
      showToast(String(err))
    }
  }

  const micSilent = Boolean(telemetry?.online && telemetry.inputPeakDb <= -95)

  const refreshDevices = async () => {
    const list = await api.listAudioDevices()
    setDevices(list)
    showToast('已刷新音频设备列表')
  }

  const handleToggleMaximize = async () => {
    const win = api.currentWindow()
    await win.toggleMaximize()
    setMaximized(await win.isMaximized())
  }

  const monitorOn = Boolean(telemetry?.monitorEnabled ?? settings?.vocal.monitorEnabled)
  const vocalEnergy = monitorOn
    ? clamp01(((telemetry?.vocalRmsDb ?? -100) + 50) / 42)
    : 0
  const matchedLyricsDuration = matchedLyrics?.durationMs ?? 0
  const durationMs =
    (playback?.durationMs ?? 0) > 0 ? playback!.durationMs : matchedLyricsDuration
  const animState = ktvActive ? 'running' : 'paused'

  return (
    <div className="relative w-full h-full flex flex-col bg-[#070A12] text-white overflow-hidden">
      {/* Scheme 1: Full-bleed atmospheric album cover directly behind lyrics + eye-comfort vignette */}
      <div className="pointer-events-none absolute inset-0 overflow-hidden">
        {coverUrl ? (
          <>
            <img
              src={coverUrl}
              alt=""
              className="absolute -inset-4 w-[calc(100%+32px)] h-[calc(100%+32px)] object-cover scale-[1.03] blur-[5px] brightness-[0.68] saturate-[1.12] transition-opacity duration-700"
            />
            <div
              className="absolute inset-0"
              style={{
                background:
                  'radial-gradient(ellipse 68% 58% at 45% 48%, rgba(6, 9, 16, 0.34) 0%, rgba(6, 9, 16, 0.68) 70%, rgba(5, 7, 13, 0.88) 100%), linear-gradient(180deg, rgba(6, 9, 16, 0.72) 0%, rgba(6, 9, 16, 0.14) 24%, rgba(6, 9, 16, 0.22) 72%, rgba(6, 9, 16, 0.88) 100%)',
              }}
            />
          </>
        ) : (
          <>
            <div
              style={{ animationPlayState: animState }}
              className="animate-drift-a absolute -top-28 -left-24 w-[65vw] h-[65vw] rounded-full bg-amber-500/15 blur-[130px]"
            />
            <div
              style={{ animationPlayState: animState }}
              className="animate-drift-b absolute -bottom-32 -right-24 w-[65vw] h-[65vw] rounded-full bg-orange-600/15 blur-[140px]"
            />
            <div className="absolute inset-0 bg-gradient-to-b from-[#080B12]/70 via-[#080B12]/45 to-[#080B12]/90" />
          </>
        )}
        {/* Live vocal breathing halo */}
        <div
          className="absolute inset-0 transition-opacity duration-150"
          style={{
            opacity: 0.1 + vocalEnergy * 0.24,
            background:
              'radial-gradient(circle at 45% 48%, rgba(245, 158, 11, 0.42), transparent 54%)',
          }}
        />
      </div>

      {/* Custom sleek title bar */}
      <header
        data-tauri-drag-region
        className="relative z-20 flex items-center justify-between px-5 h-14 border-b border-white/[0.08] bg-[#080B12]/35 backdrop-blur-xl shrink-0"
      >
        <div className="flex items-center gap-3 pointer-events-none">
          <div className="w-8 h-8 rounded-xl bg-gradient-to-br from-amber-400/25 to-orange-500/20 border border-amber-300/20 flex items-center justify-center shadow-inner">
            <Sparkles size={16} className="text-amber-300" />
          </div>
          <div className="flex items-center gap-2">
            <span className="font-semibold tracking-wide text-[15px]">Lyra</span>
            <span className="text-[11px] px-2 py-0.5 rounded-full bg-amber-400/15 text-amber-200 font-medium">
              K歌舞台
            </span>
          </div>
        </div>

        {/* Center status pill */}
        <div className="flex items-center gap-2">
          <div
            className={`flex items-center gap-2 px-3 py-1 rounded-full text-xs border backdrop-blur-md ${
              telemetry?.recovering
                ? 'border-amber-400/40 bg-amber-500/20 text-amber-100'
                : telemetry?.exclusiveActive
                  ? 'border-emerald-400/35 bg-emerald-400/15 text-emerald-200'
                  : telemetry?.online
                    ? 'border-amber-400/25 bg-amber-400/10 text-amber-200'
                    : 'border-white/10 bg-white/5 text-white/60'
            }`}
          >
            <span
              className={`w-1.5 h-1.5 rounded-full ${
                telemetry?.recovering
                  ? 'bg-amber-300 animate-pulse'
                  : telemetry?.exclusiveActive
                    ? 'bg-emerald-300 shadow-[0_0_8px_#34d399]'
                    : telemetry?.online
                      ? 'bg-amber-300 shadow-[0_0_8px_#f59e0b]'
                      : 'bg-white/40'
              }`}
            />
            <span>
              {telemetry?.recovering
                ? '音频设备重连中…'
                : telemetry?.online
                  ? `${
                      telemetry.exclusiveActive
                        ? '双独占极速'
                        : telemetry.rawMode
                          ? 'WASAPI 共享'
                          : 'WASAPI'
                    } · ~${(
                      telemetry.latencyMs +
                      ((settings?.vocal.denoise ?? 0) > 0.01
                        ? telemetry.exclusiveActive
                          ? 17
                          : 10
                        : 0)
                    ).toFixed(0)} ms${telemetry.bgmActive ? ' · 伴奏已桥接' : ''}`
                  : '音频待机'}
            </span>
            {telemetry && telemetry.xruns > 0 && (
              <span className="text-rose-300 ml-1">XRUN ×{telemetry.xruns}</span>
            )}
          </div>

          <button
            onClick={toggleMonitor}
            title="佩戴耳机后开启低延迟人声耳返"
            className={`flex items-center gap-1.5 px-3.5 py-1.5 rounded-full text-xs font-semibold transition-all ${
              monitorOn
                ? 'bg-gradient-to-r from-amber-400 to-amber-200 text-[#140E08] shadow-[0_0_20px_rgba(245,158,11,0.45)]'
                : 'bg-white/10 text-white/85 hover:bg-white/15 border border-white/10'
            }`}
          >
            <Headphones size={13} />
            <span>{monitorOn ? '耳返已开' : '开启耳返'}</span>
          </button>

          <button
            onClick={() => setDrawerOpen((v) => !v)}
            className={`flex items-center gap-1.5 px-3 py-1.5 rounded-full text-xs font-medium border transition ${
              drawerOpen
                ? 'bg-white/15 border-white/20 text-white'
                : 'bg-white/5 border-white/10 text-white/75 hover:bg-white/10'
            }`}
          >
            <SlidersHorizontal size={13} />
            <span>调音台</span>
          </button>
        </div>

        {/* Right window controls */}
        <div className="flex items-center gap-1.5">
          <button
            onClick={() => api.exitKtvMode()}
            className="px-3 py-1.5 rounded-full text-xs font-medium text-white/85 bg-white/[0.08] hover:bg-white/15 border border-white/10 transition mr-1"
            title="退出 K歌并释放麦克风 (Esc)"
          >
            返回桌面歌词
          </button>
          <button
            onClick={() => api.currentWindow().minimize()}
            className="p-2 rounded-lg text-white/65 hover:bg-white/10 hover:text-white transition"
            title="最小化"
          >
            <Minus size={14} />
          </button>
          <button
            onClick={handleToggleMaximize}
            className="p-2 rounded-lg text-white/65 hover:bg-white/10 hover:text-white transition"
            title={maximized ? '还原' : '最大化'}
          >
            {maximized ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
          </button>
          <button
            onClick={() => api.exitKtvMode()}
            className="p-2 rounded-lg text-white/65 hover:bg-rose-500/25 hover:text-rose-200 transition"
            title="返回桌面歌词"
          >
            <X size={14} />
          </button>
        </div>
      </header>

      {/* Main split workspace: Lyrics Canvas + Collapsible Glassmorphic Vocal Mixer */}
      <div className="relative z-10 flex-1 flex min-h-0 overflow-hidden">
        {/* Lyrics Stage */}
        <main className="flex-1 flex flex-col min-w-0 relative">
          {lines.length > 0 ? (
            <div className="lyra-scroll flex-1 overflow-y-auto px-8 lg:px-16 py-[32vh] space-y-2.5 [mask-image:linear-gradient(to_bottom,transparent_0%,black_16%,black_84%,transparent_100%)]">
              <div className="max-w-4xl mx-auto space-y-2.5">
                {lines.map((line, i) => {
                  const isActive = i === activeIdx
                  return (
                    <div key={`${line.startMs}-${i}`} ref={isActive ? activeRowRef : null}>
                      {isActive ? (
                        <ActiveStageRow
                          line={line}
                          clock={clock}
                          offsetMs={offsetMs}
                          bilingual={Boolean(settings?.bilingual)}
                          fontFamily={fontFamily}
                          onSeek={handleLyricSeek}
                        />
                      ) : (
                        <InactiveStageRow
                          line={line}
                          distance={activeIdx < 0 ? i + 1 : i - activeIdx}
                          bilingual={Boolean(settings?.bilingual)}
                          fontFamily={fontFamily}
                          onSeek={handleLyricSeek}
                        />
                      )}
                    </div>
                  )
                })}
              </div>
            </div>
          ) : (
            <div className="flex-1 flex flex-col items-center justify-center text-center px-8">
              <div className="w-20 h-20 rounded-3xl bg-white/[0.06] border border-amber-300/15 flex items-center justify-center mb-5 shadow-2xl">
                <Music2 size={32} className="text-amber-300/80" />
              </div>
              <h2 className="text-2xl font-semibold tracking-tight text-white/90">
                {playback?.connected && playback.title
                  ? playback.title
                  : '在 QQ 音乐中播放任意歌曲开始 K 歌'}
              </h2>
              <p className="mt-2 text-sm text-white/55 max-w-md">
                {playback?.connected && playback.title
                  ? '正在读取 QQ 音乐本地逐字歌词缓存…（可在 QQ 音乐内开启“伴奏”模式）'
                  : 'QQ 音乐直接播放原曲或伴奏，Lyra 为你提供超低延迟耳机人声混响与逐字同步歌词。'}
              </p>
            </div>
          )}
        </main>

        {/* Collapsible Glassmorphic Vocal Mixer Drawer */}
        <aside
          className={`shrink-0 border-l border-white/10 bg-[#080C16]/58 backdrop-blur-2xl transition-all duration-300 overflow-hidden flex flex-col ${
            drawerOpen ? 'w-[320px] opacity-100' : 'w-0 opacity-0 border-l-0'
          }`}
        >
          <div className="w-[320px] flex-1 overflow-y-auto lyra-scroll p-5 space-y-5">
            {/* Ear-return hero card */}
            <div className="rounded-2xl border border-white/10 bg-white/[0.04] p-4 space-y-3">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2">
                  <Mic size={15} className="text-amber-300" />
                  <span className="text-sm font-semibold">人声耳返引擎</span>
                </div>
                <button
                  onClick={toggleMonitor}
                  className={`relative w-11 h-6 rounded-full transition-colors ${
                    monitorOn ? 'bg-amber-400' : 'bg-white/20'
                  }`}
                  aria-label="切换耳返"
                >
                  <span
                    className={`absolute top-0.5 left-0.5 w-5 h-5 rounded-full bg-white shadow transition-transform ${
                      monitorOn ? 'translate-x-5' : 'translate-x-0'
                    }`}
                  />
                </button>
              </div>
              <p className="text-[11px] text-white/55 leading-relaxed">
                请佩戴 3.5mm 有线耳麦开启耳返。退出 K 歌台自动释放耳机独占权。
              </p>
              {telemetry?.error && (
                <div className="flex items-start gap-2 rounded-xl bg-rose-500/15 border border-rose-400/25 px-3 py-2 text-[11px] text-rose-200">
                  <AlertTriangle size={14} className="shrink-0 mt-0.5" />
                  <span>{telemetry.error}</span>
                </div>
              )}
              <div className="pt-1 space-y-2.5">
                <LevelMeter
                  label="麦克风输入"
                  rmsDb={telemetry?.inputRmsDb ?? -100}
                  peakDb={telemetry?.inputPeakDb ?? -100}
                />
                <LevelMeter
                  label="混音总输出"
                  rmsDb={telemetry?.outputRmsDb ?? -100}
                  peakDb={telemetry?.outputPeakDb ?? -100}
                  clip={telemetry?.clipping}
                />
              </div>

              {micSilent && (
                <div className="rounded-xl bg-amber-400/12 border border-amber-300/30 px-3 py-2 text-[11px] text-amber-100/90 leading-relaxed">
                  当前麦克风未检测到声音：请确认 3.5mm 耳麦插孔已设为「耳麦」、线控未静音，或在下方输入设备中切换麦克风。
                </div>
              )}

              <div className="flex items-center justify-between gap-2 pt-1 text-[10.5px] text-white/50">
                <span className="truncate" title={telemetry?.activeInput || ''}>
                  麦：{telemetry?.activeInput || '未启动'}
                </span>
                <button
                  onClick={handleTestTone}
                  className="shrink-0 px-2 py-0.5 rounded-lg bg-white/10 hover:bg-white/20 text-amber-200 transition"
                  title="向当前耳返输出设备播放一声提示音，确认耳机通畅"
                >
                  🔊 测试耳机
                </button>
              </div>
            </div>

            {/* Vocal Presets */}
            <div className="space-y-2.5">
              <div className="text-xs font-medium text-white/60">混响风格预设</div>
              <div className="grid grid-cols-2 gap-2">
                {PRESETS.map((preset) => {
                  const active = settings?.vocalPreset === preset.id
                  return (
                    <button
                      key={preset.id}
                      onClick={() => api.applyVocalPreset(preset.id)}
                      className={`text-left rounded-xl px-3 py-2.5 border transition ${
                        active
                          ? 'bg-amber-400/15 border-amber-300/45 text-white shadow-[0_0_16px_rgba(245,158,11,0.16)]'
                          : 'bg-white/[0.03] border-white/[0.08] text-white/75 hover:bg-white/[0.07]'
                      }`}
                    >
                      <div className="text-xs font-semibold">{preset.label}</div>
                      <div className="text-[10px] text-white/50 mt-0.5">{preset.desc}</div>
                    </button>
                  )
                })}
              </div>
            </div>

            {/* Balanced Sliders */}
            {settings && (
              <div className="space-y-4">
                <div className="text-xs font-medium text-white/60">音量与人声调音</div>
                <ControlSlider
                  label="人声耳返音量"
                  value={Math.round(settings.vocal.monitorVolume * 100)}
                  min={0}
                  max={100}
                  display={`${Math.round(settings.vocal.monitorVolume * 100)}%`}
                  onChange={(v) => updateVocal({ monitorVolume: v / 100 })}
                />
                {settings.exclusiveMode && (
                  <ControlSlider
                    label="QQ 音乐伴奏音量"
                    value={Math.round((settings.vocal.bgmVolume ?? 0.9) * 100)}
                    min={0}
                    max={120}
                    display={`${Math.round((settings.vocal.bgmVolume ?? 0.9) * 100)}%`}
                    onChange={(v) => updateVocal({ bgmVolume: v / 100 })}
                  />
                )}
                <ControlSlider
                  label="麦克风增益"
                  value={settings.vocal.gainDb}
                  min={-12}
                  max={30}
                  step={0.5}
                  display={`${settings.vocal.gainDb > 0 ? '+' : ''}${settings.vocal.gainDb.toFixed(1)} dB`}
                  onChange={(v) => updateVocal({ gainDb: v })}
                />
                <ControlSlider
                  label="混响湿声比例"
                  value={Math.round(settings.vocal.wet * 100)}
                  min={0}
                  max={100}
                  display={`${Math.round(settings.vocal.wet * 100)}%`}
                  onChange={(v) => updateVocal({ wet: v / 100 }, 'custom')}
                />
                <ControlSlider
                  label="混响空间大小"
                  value={Math.round(settings.vocal.room * 100)}
                  min={10}
                  max={100}
                  display={`${Math.round(settings.vocal.room * 100)}%`}
                  onChange={(v) => updateVocal({ room: v / 100 }, 'custom')}
                />
                <ControlSlider
                  label="人声清亮润色 (4.2 kHz)"
                  value={settings.vocal.presenceDb}
                  min={-4}
                  max={8}
                  step={0.5}
                  display={`${settings.vocal.presenceDb > 0 ? '+' : ''}${settings.vocal.presenceDb.toFixed(1)} dB`}
                  onChange={(v) => updateVocal({ presenceDb: v }, 'custom')}
                />
                <ControlSlider
                  label="低切防喷麦 (HPF)"
                  value={Math.round(settings.vocal.highpassHz)}
                  min={0}
                  max={240}
                  step={5}
                  display={`${Math.round(settings.vocal.highpassHz)} Hz`}
                  onChange={(v) => updateVocal({ highpassHz: v }, 'custom')}
                />
                <ControlSlider
                  label="AI 环境降噪（持续生效）"
                  value={Math.round((settings.vocal.denoise ?? 0) * 100)}
                  min={0}
                  max={100}
                  display={
                    Math.round((settings.vocal.denoise ?? 0) * 100) === 0
                      ? '关闭（极限低延迟）'
                      : `${Math.round((settings.vocal.denoise ?? 0) * 100)}%`
                  }
                  onChange={(v) => updateVocal({ denoise: v / 100 }, 'custom')}
                />
              </div>
            )}

            {/* Local Fonts Selector (`<Lyra>/fonts/`) */}
            {settings && (
              <div className="space-y-2 pt-2 border-t border-white/[0.08]">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-medium text-white/60">歌词字体（fonts/）</span>
                  <div className="flex items-center gap-2">
                    <button
                      onClick={() => api.openFontsDir()}
                      className="flex items-center gap-1 text-[11px] text-amber-300 hover:text-amber-200"
                      title="打开 fonts 文件夹，放入 .ttf/.otf/.woff2 自动识别"
                    >
                      <FolderOpen size={11} />
                      <span>目录</span>
                    </button>
                    <button
                      onClick={async () => {
                        const list = await api.refreshFonts()
                        setFonts(list)
                        showToast(`已刷新字体（共 ${list.length} 款）`)
                      }}
                      className="flex items-center gap-1 text-[11px] text-amber-300 hover:text-amber-200"
                    >
                      <RefreshCw size={11} />
                      <span>刷新</span>
                    </button>
                  </div>
                </div>
                <select
                  value={settings.lyricFont}
                  onChange={(e) => api.setLyricFont(e.target.value)}
                  className="w-full rounded-xl bg-white/[0.07] border border-white/10 px-2.5 py-2 text-xs text-white focus:outline-none focus:border-amber-400/50"
                >
                  {fonts.length === 0 ? (
                    <option value="" className="bg-[#101522]">
                      fonts/ 文件夹暂无字体（使用系统默认）
                    </option>
                  ) : (
                    fonts.map((f) => (
                      <option key={f.id} value={f.id} className="bg-[#101522]">
                        {f.label} (.{f.format})
                      </option>
                    ))
                  )}
                </select>
              </div>
            )}

            {/* Audio Device Routing & Pro Dual-Exclusive Mode */}
            {settings && (
              <div className="space-y-3 pt-2 border-t border-white/[0.08]">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-medium text-white/60">音频引擎与设备（WASAPI）</span>
                  <button
                    onClick={refreshDevices}
                    className="flex items-center gap-1 text-[11px] text-amber-300 hover:text-amber-200"
                  >
                    <RefreshCw size={11} />
                    <span>刷新</span>
                  </button>
                </div>

                {/* Pro Dual-Exclusive ~9ms Mode Card */}
                {(() => {
                  const hasCable = inputDevices.some((d) =>
                    /cable output|vb-audio|virtual cable/i.test(d.name),
                  )
                  const exclOn = Boolean(settings.exclusiveMode)
                  return (
                    <div
                      className={`rounded-xl p-3 border space-y-2.5 transition ${
                        exclOn
                          ? 'bg-emerald-500/10 border-emerald-400/30'
                          : 'bg-white/[0.04] border-white/10'
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <div>
                          <div className="text-xs font-semibold text-white/95">
                            双独占极速模式（~9 ms）
                          </div>
                          <div className="text-[10px] text-white/55 mt-0.5">
                            {telemetry?.exclusiveActive
                              ? telemetry.bgmActive
                                ? `已激活 · 伴奏桥接: ${telemetry.activeBgm}`
                                : '已激活独占耳返（未检测到伴奏通道，QQ音乐将被静音）'
                              : hasCable
                                ? '已检测到 VB-Cable，可一键开启 ~9ms 真零延迟'
                                : '需安装免费 VB-Cable 桥接 QQ 音乐伴奏'}
                          </div>
                        </div>
                        <button
                          onClick={async () => {
                            try {
                              const t = await api.setExclusiveConfig(!exclOn, settings.bgmDevice)
                              setTelemetry(t)
                              showToast(
                                !exclOn
                                  ? t.exclusiveActive
                                    ? t.bgmActive
                                      ? '已进入双独占极速模式（~9ms + 伴奏桥接）'
                                      : '已进入双独占模式（请在 QQ 音乐选择 DS: Speakers (VB-Audio)）'
                                    : '独占开启失败，已自动回退共享模式'
                                  : '已切回 WASAPI 共享模式（已释放耳机独占）',
                              )
                            } catch (e) {
                              showToast(`切换失败: ${String(e)}`)
                            }
                          }}
                          className={`px-2.5 py-1 rounded-full text-[11px] font-semibold shrink-0 transition ${
                            exclOn
                              ? 'bg-emerald-400 text-[#07140E] shadow-[0_0_12px_rgba(52,211,153,0.45)]'
                              : 'bg-white/10 text-white/80 hover:bg-white/20'
                          }`}
                        >
                          {exclOn ? '已开启' : '开启'}
                        </button>
                      </div>

                      {exclOn && (
                        <label className="block space-y-1">
                          <span className="text-[10px] text-white/50">
                            伴奏采集通道（QQ 音乐选 DS: Speakers (VB-Audio)）
                          </span>
                          <select
                            value={settings.bgmDevice ?? ''}
                            onChange={async (e) => {
                              const t = await api.setExclusiveConfig(true, e.target.value || null)
                              setTelemetry(t)
                            }}
                            className="w-full rounded-lg bg-black/30 border border-white/10 px-2 py-1.5 text-[11px] text-white focus:outline-none focus:border-emerald-400/50"
                          >
                            <option value="" className="bg-[#101522]">
                              自动检测 VB-Cable (CABLE Output)
                            </option>
                            {inputDevices.map((d) => (
                              <option key={d.name} value={d.name} className="bg-[#101522]">
                                {d.name}
                              </option>
                            ))}
                          </select>
                        </label>
                      )}

                      {!hasCable && (
                        <div className="text-[10px] leading-relaxed text-amber-200/80 bg-amber-400/10 border border-amber-400/20 rounded-lg px-2.5 py-2">
                          详见根目录 <b>SETUP.md</b>：① 安装 <b>VB-Cable</b> 后点刷新；② 在{' '}
                          <b>QQ 音乐 → 设置 → 音频设备</b> 中选择{' '}
                          <b>DS: Speakers (VB-Audio Virtual Cable)</b>，开启上方开关即可。
                        </div>
                      )}
                    </div>
                  )
                })()}

                <label className="block space-y-1">
                  <span className="text-[11px] text-white/55">输入麦克风</span>
                  <select
                    value={settings.inputDevice ?? ''}
                    onChange={(e) =>
                      api.setAudioDevices(e.target.value || null, settings.outputDevice)
                    }
                    className="w-full rounded-xl bg-white/[0.07] border border-white/10 px-2.5 py-2 text-xs text-white focus:outline-none focus:border-amber-400/50"
                  >
                    <option value="" className="bg-[#101522]">
                      系统默认麦克风
                    </option>
                    {inputDevices.map((d) => (
                      <option key={d.name} value={d.name} className="bg-[#101522]">
                        {d.name}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="block space-y-1">
                  <span className="text-[11px] text-white/55">耳返输出设备（耳机）</span>
                  <select
                    value={settings.outputDevice ?? ''}
                    onChange={(e) =>
                      api.setAudioDevices(settings.inputDevice, e.target.value || null)
                    }
                    className="w-full rounded-xl bg-white/[0.07] border border-white/10 px-2.5 py-2 text-xs text-white focus:outline-none focus:border-amber-400/50"
                  >
                    <option value="" className="bg-[#101522]">
                      系统默认耳机 / 输出
                    </option>
                    {outputDevices.map((d) => (
                      <option key={d.name} value={d.name} className="bg-[#101522]">
                        {d.name}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
            )}
          </div>
        </aside>
      </div>

      {/* Bottom Transport Dock */}
      <footer className="relative z-20 shrink-0 border-t border-white/[0.09] bg-[#070A12]/58 backdrop-blur-2xl px-6 py-3">
        <div className="flex items-center gap-5">
          {/* Track info */}
          <div className="flex items-center gap-3.5 w-[290px] min-w-0">
            <div className="w-12 h-12 rounded-xl overflow-hidden bg-white/10 border border-white/15 shrink-0 flex items-center justify-center shadow-lg">
              {coverUrl ? (
                <img src={coverUrl} alt="cover" className="w-full h-full object-cover" />
              ) : (
                <Volume2 size={18} className="text-white/40" />
              )}
            </div>
            <div className="min-w-0">
              <div className="text-sm font-semibold truncate text-white/95">
                {playback?.title || '未检测到播放'}
              </div>
              <div className="flex items-center gap-2 mt-0.5">
                <span className="text-xs text-white/55 truncate">
                  {playback?.artist || 'QQ 音乐'}
                </span>
                {matchedLyrics?.source && (
                  <span className="text-[10px] px-1.5 py-0.5 rounded bg-amber-400/15 text-amber-200/90 shrink-0">
                    {matchedLyrics.source}
                  </span>
                )}
              </div>
            </div>
          </div>

          {/* Center playback controls & isolated progress bar */}
          <div className="flex-1 flex flex-col items-center gap-1.5 min-w-0">
            <div className="flex items-center gap-3">
              <button
                onClick={() => api.mediaControl('prev')}
                className="p-2 rounded-full text-white/75 hover:bg-white/10 hover:text-white transition"
                title="上一首"
              >
                <SkipBack size={16} />
              </button>
              <button
                onClick={() => api.mediaControl('play_pause')}
                className="w-9 h-9 rounded-full bg-white text-[#080B12] flex items-center justify-center hover:scale-105 transition shadow-lg"
                title={playback?.isPlaying ? '暂停' : '播放'}
              >
                {playback?.isPlaying ? (
                  <Pause size={16} fill="currentColor" />
                ) : (
                  <Play size={16} fill="currentColor" className="ml-0.5" />
                )}
              </button>
              <button
                onClick={() => api.mediaControl('next')}
                className="p-2 rounded-full text-white/75 hover:bg-white/10 hover:text-white transition"
                title="下一首"
              >
                <SkipForward size={16} />
              </button>
            </div>
            <TransportProgress
              clock={clock}
              durationMs={durationMs}
              isPlaying={Boolean(playback?.isPlaying)}
              canSeek={Boolean(playback?.canSeek)}
              trackKey={playback?.trackKey ?? ''}
              trackGeneration={playback?.trackGeneration ?? 0}
              onSeek={handleSeek}
            />
          </div>

          {/* Right lyric offset & bilingual quick controls */}
          <div className="flex items-center justify-end gap-1.5 w-[250px] shrink-0">
            <button
              onClick={() => api.adjustOffsetMs(-100)}
              className="px-2 py-1 rounded-lg text-[11px] bg-white/[0.06] hover:bg-white/15 text-white/80 transition"
              title="歌词推后 0.1s"
            >
              −0.1s
            </button>
            <button
              onClick={() => api.resetOffsetMs()}
              className="flex items-center gap-1 px-2 py-1 rounded-lg text-[11px] font-mono bg-white/[0.06] hover:bg-white/15 text-amber-200 transition"
              title="点击归零偏移"
            >
              <RotateCcw size={10} />
              <span>
                {offsetMs === 0
                  ? '0.0s'
                  : `${offsetMs > 0 ? '+' : ''}${(offsetMs / 1000).toFixed(1)}s`}
              </span>
            </button>
            <button
              onClick={() => api.adjustOffsetMs(100)}
              className="px-2 py-1 rounded-lg text-[11px] bg-white/[0.06] hover:bg-white/15 text-white/80 transition"
              title="歌词提前 0.1s"
            >
              +0.1s
            </button>
            <button
              onClick={() => api.setBilingual(!(settings?.bilingual ?? true))}
              className={`ml-1 p-2 rounded-lg border transition ${
                settings?.bilingual
                  ? 'bg-amber-400/15 border-amber-300/35 text-amber-200'
                  : 'bg-white/[0.05] border-white/10 text-white/55 hover:text-white'
              }`}
              title="双语翻译开关"
            >
              <Languages size={14} />
            </button>
          </div>
        </div>
      </footer>

      {/* Floating toast notification */}
      {toast && (
        <div className="fixed bottom-24 left-1/2 -translate-x-1/2 z-50 px-4 py-2 rounded-full bg-[#121826]/95 border border-amber-300/25 text-xs text-amber-100 shadow-2xl backdrop-blur-xl">
          {toast}
        </div>
      )}
    </div>
  )
}
