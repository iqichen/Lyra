import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { isTauri } from '@tauri-apps/api/core'
import { createStageDemo } from '../stageDemo'
import { api as nativeApi, clamp01 } from '../api'
import { PlaybackClock } from '../clock'
import { LatencyDisplay } from '../latency'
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
  VocalPreset,
} from '../types'

const EMPTY_LINES: LyricLine[] = []

const preview =
  import.meta.env.DEV && !isTauri() && new URLSearchParams(window.location.search).get('demo') === '1'
    ? createStageDemo(nativeApi)
    : null
const api = preview?.api ?? nativeApi

export function startPreviewCheck() {
  preview?.startCheck()
}

export type Stage = ReturnType<typeof useStage>
export function useStage() {
  const [settings, setSettings] = useState<AppSettings | null>(null)
  const [playback, setPlayback] = useState<PlaybackState | null>(null)
  const [lyrics, setLyrics] = useState<LyricsPayload | null>(null)
  const [presets, setPresets] = useState<VocalPreset[]>([])
  const [group, setGroup] = useState('近唱')
  const groups = useMemo(() => [...new Set(presets.map((p) => p.group))], [presets])
  const [savedMix, setSavedMix] = useState<Pick<AppSettings, 'vocal' | 'vocalPreset'> | null>(null)
  const [fonts, setFonts] = useState<FontOption[]>([])
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([])
  const [telemetry, setTelemetry] = useState<AudioTelemetry | null>(null)
  const [speakerChoice, setChoice] = useState(() => {
    try {
      return localStorage.getItem('lyra.lastSpeakerDevice')
    } catch {
      return null
    }
  })
  const setSpeakerChoice = (name: string) => {
    setChoice(name)
    try {
      localStorage.setItem('lyra.lastSpeakerDevice', name)
    } catch {
      // Keep the session choice when persistent storage is unavailable.
    }
  }
  const [switching, setSwitching] = useState(false)
  const [latencyDisplay] = useState(() => new LatencyDisplay())
  const [latencyMs, setLatencyMs] = useState<number | null>(null)
  const [ktvActive, setKtvActive] = useState(false)
  const [fullscreen, setFullscreen] = useState(false)
  const [toast, setToast] = useState<string | null>(null)

  const clockRef = useRef<PlaybackClock | null>(null)
  if (!clockRef.current) {
    clockRef.current = new PlaybackClock()
  }
  const clock = clockRef.current

  const latestRevRef = useRef(0)
  const lyricRevRef = useRef(0)
  const playbackRef = useRef<PlaybackState | null>(null)
  const toastTimer = useRef<number | null>(null)

  const showToast = useCallback((msg: string) => {
    setToast(msg)
    if (toastTimer.current) window.clearTimeout(toastTimer.current)
    toastTimer.current = window.setTimeout(() => setToast(null), 4000)
  }, [])

  const applyPlayback = useCallback(
    (pb: PlaybackState) => {
      if (pb.revision < latestRevRef.current) return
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
        prev.playbackRate === pb.playbackRate &&
        JSON.stringify(prev.details) === JSON.stringify(pb.details) &&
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

    if (!isTauri() && !preview) return () => clock.destroy()
    // Register listeners FIRST, then fetch atomic bootstrap so zero events are ever lost or overwritten!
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
              if (
                !pb ||
                pb.trackGeneration !== snap.playback.trackGeneration ||
                pb.trackKey !== snap.playback.trackKey
              )
                applyPlayback(snap.playback)
            }
            if (
              snap.playback.trackGeneration !== playbackRef.current?.trackGeneration ||
              snap.playback.trackKey !== playbackRef.current.trackKey
            )
              return
            lyricRevRef.current = snap.playback.revision
            setLyrics(snap.lyrics)
          }),
          api.onFonts((f) => mounted && setFonts(f)),
          api.onSettings((s) => mounted && setSettings(s)),
          api.onAudioTelemetry((t) => mounted && setTelemetry(t)),
          api.onMode((active) => {
            if (!mounted) return
            setKtvActive(active)
            if (!active) setTelemetry(null)
            if (active) {
              // Lightweight atomic snapshot sync on window re-show (never stale lyrics/cover!)
              api
                .getMediaSnapshot()
                .then((snap) => {
                  if (
                    !mounted ||
                    snap.playback.revision < Math.max(latestRevRef.current, lyricRevRef.current)
                  )
                    return
                  lyricRevRef.current = snap.playback.revision
                  applyPlayback(snap.playback)
                  setLyrics(snap.lyrics)
                })
                .catch(() => {})
              api
                .listAudioDevices()
                .then((d) => mounted && setDevices(d))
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
        setPresets(b.presets)
        setGroup(b.presets.find((p) => p.id === b.settings.vocalPreset)?.group ?? b.presets[0]?.group ?? '')
        setSettings(b.settings)
        setFonts(b.fonts)
        setDevices(b.devices)
        setTelemetry(b.telemetry)
        setKtvActive(b.ktvActive)
        if (b.playback.revision >= Math.max(latestRevRef.current, lyricRevRef.current)) {
          lyricRevRef.current = b.playback.revision
          applyPlayback(b.playback)
          setLyrics(b.lyrics)
        }
      } catch {
        // Ignore startup race on window teardown
      }
    })()

    return () => {
      mounted = false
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

  const { fontFamily } = useLyricFont(fonts, settings?.lyricFont, ktvActive)
  const coverUrl = useCoverAsset(playback?.coverId, ktvActive)

  const inputDevices = useMemo(() => devices.filter((d) => d.isInput), [devices])
  const outputDevices = useMemo(() => devices.filter((d) => !d.isInput), [devices])
  const availableSpeakers = useCallback(
    (list: AudioDeviceInfo[]) => list.filter((d) =>
      !d.isInput && d.name !== settings?.outputDevice &&
      !/vb-audio|virtual cable|cable input|headphones?|耳机|耳麦|headset/i.test(d.name)
    ),
    [settings?.outputDevice],
  )
  const speakerDevices = useMemo(() => availableSpeakers(devices), [availableSpeakers, devices])
  const preferredSpeaker = (list: AudioDeviceInfo[]) =>
    list.find((d) => d.name === speakerChoice)?.name ?? list[0]?.name ?? ''
  const speakerTarget = preferredSpeaker(speakerDevices)
  const speakerMode = Boolean(telemetry?.speakerMode)
  const speakerPercent = telemetry?.speakerPercent ?? settings?.masterVolume ?? 50
  const routeBusy = switching || (speakerMode && !telemetry?.online)

  const switchOutput = async (openSettings: () => void) => {
    if (switching) return
    setSwitching(true)
    try {
      let target = null
      if (!speakerMode) {
        const list = await api.listAudioDevices()
        setDevices(list)
        target = preferredSpeaker(availableSpeakers(list))
        if (!target) {
          showToast('未找到可用外放设备，请检查连接并刷新设备')
          openSettings()
          return
        }
      }
      const result = await api.setSpeakerRoute(target)
      if (target && result.speakerMode && !speakerChoice) setSpeakerChoice(target)
      setTelemetry(result)
      showToast(result.speakerMode ? `外放已开启 · 总音量 ${result.speakerPercent}% · 人声已关闭` : '已切回耳机 · 耳返已关闭')
    } catch (err) {
      showToast(String(err))
    } finally {
      setSwitching(false)
    }
  }

  const changeSpeakerVolume = (percent: number) => {
    setSettings((prev) => prev && { ...prev, masterVolume: percent })
    setTelemetry((prev) => prev && { ...prev, speakerPercent: percent })
    api.setSpeakerVolume(percent).catch((err) => showToast(String(err)))
  }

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
    api.setVocalParams(next, nextPreset).catch((e) => showToast(String(e)))
  }

  const selectPreset = async (id: string) => {
    if (!settings) return
    try {
      if (id === 'restore') {
        if (!savedMix) return
        const { gainDb, monitorVolume, bgmVolume, denoise } = settings.vocal
        const restored = await api.setVocalParams(
          {
            ...savedMix.vocal,
            monitorEnabled: settings.vocal.monitorEnabled,
            gainDb,
            monitorVolume,
            bgmVolume,
            denoise,
          },
          savedMix.vocalPreset,
        )
        setGroup(presets.find((p) => p.id === savedMix.vocalPreset)?.group ?? group)
        setSettings(restored)
        setSavedMix(null)
        showToast('已还原试听前的调音')
      } else {
        const updated = await api.applyVocalPreset(id)
        setSavedMix((prev) => prev ?? { vocal: settings.vocal, vocalPreset: settings.vocalPreset })
        setSettings(updated)
      }
    } catch (err) {
      showToast(String(err))
    }
  }

  const toggleMonitor = async () => {
    if (!settings || routeBusy) return
    const target = !Boolean(telemetry?.monitorEnabled ?? settings.vocal.monitorEnabled)
    setSettings((prev) => (prev ? { ...prev, vocal: { ...prev.vocal, monitorEnabled: target } } : prev))
    try {
      const t = await api.setMonitorEnabled(target)
      setTelemetry(t)
      if (target)
        showToast(speakerMode ? '外放人声已开启 · 请让麦克风远离音箱' : '耳返已开启 · 建议佩戴耳机并注意音量')
    } catch (err) {
      showToast(String(err))
    }
  }

  const handleTestTone = async () => {
    try {
      await api.playTestTone()
      showToast(speakerMode ? '已向外放设备发送测试音' : '已向耳机发送测试音')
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

  useEffect(() => {
    if (!isTauri()) return
    let disposed = false
    api.isStageFullscreen().then(value => {
      if (!disposed) setFullscreen(value)
    }).catch(e => showToast(String(e)))
    return () => {
      disposed = true
    }
  }, [showToast])

  const handleToggleFullscreen = useCallback(async () => {
    if (!isTauri()) return
    try {
      setFullscreen(await api.toggleStageFullscreen())
    } catch (e) {
      showToast(String(e))
    }
  }, [showToast])

  const monitorOn = Boolean(telemetry?.monitorEnabled ?? settings?.vocal.monitorEnabled)
  useEffect(() => {
    const route =
      ktvActive && monitorOn && telemetry?.online
        ? JSON.stringify([telemetry.activeInput, telemetry.activeOutput, telemetry.exclusiveActive])
        : ''
    setLatencyMs(latencyDisplay.read(telemetry?.latencyMs ?? null, route, performance.now()))
  }, [ktvActive, monitorOn, telemetry, latencyDisplay])
  const vocalEnergy = monitorOn ? clamp01(((telemetry?.vocalRmsDb ?? -100) + 50) / 42) : 0
  const matchedLyricsDuration = matchedLyrics?.durationMs ?? 0
  const durationMs = (playback?.durationMs ?? 0) > 0 ? playback!.durationMs : matchedLyricsDuration

  return {
    api,
    settings,
    setSettings,
    playback,
    clock,
    lines,
    fontFamily,
    coverUrl: preview?.coverUrl ?? coverUrl,
    ktvActive,
    telemetry,
    setTelemetry,
    monitorOn,
    vocalEnergy,
    latencyMs,
    durationMs,
    handleSeek,
    handleLyricSeek,
    speakerMode,
    speakerDevices,
    speakerTarget,
    speakerChoice,
    setSpeakerChoice,
    speakerPercent,
    changeSpeakerVolume,
    routeBusy,
    switchOutput,
    toggleMonitor,
    updateVocal,
    presets,
    group,
    groups,
    setGroup,
    selectPreset,
    savedMix,
    setSavedMix,
    fonts,
    setFonts,
    inputDevices,
    outputDevices,
    refreshDevices,
    handleTestTone,
    micSilent,
    switching,
    fullscreen,
    handleToggleFullscreen,
    toast,
    showToast,
  }
}
