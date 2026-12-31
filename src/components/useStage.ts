import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { isTauri } from '@tauri-apps/api/core'
import { createStageDemo } from '../stageDemo'
import { api as nativeApi, clamp01 } from '../api'
import { LatencyDisplay } from '../latency'
import { sameIndicators, speakerOptions, speakerSelection } from '../devices'
import { useCoverAsset } from '../cover'
import { useLyricFont } from '../fonts'
import { useLyricSession } from '../lyricSync'
import type {
  AppSettings,
  AudioDeviceInfo,
  AudioTelemetry,
  PlaybackState,
  VocalParams,
  VocalPreset,
} from '../types'

function sameStagePlayback(prev: PlaybackState, next: PlaybackState): boolean {
  return (
    prev.connected === next.connected &&
    prev.isPlaying === next.isPlaying &&
    prev.canSeek === next.canSeek &&
    prev.trackGeneration === next.trackGeneration &&
    prev.trackKey === next.trackKey &&
    prev.title === next.title &&
    prev.artist === next.artist &&
    prev.album === next.album &&
    prev.durationMs === next.durationMs &&
    prev.playbackRate === next.playbackRate &&
    JSON.stringify(prev.details) === JSON.stringify(next.details) &&
    prev.coverId === next.coverId
  )
}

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
  const [presets, setPresets] = useState<VocalPreset[]>([])
  const [group, setGroup] = useState('近唱')
  const groups = useMemo(() => [...new Set(presets.map((p) => p.group))], [presets])
  const [savedMix, setSavedMix] = useState<Pick<AppSettings, 'vocal' | 'vocalPreset'> | null>(null)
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
  const lightRef = useRef<HTMLDivElement>(null)
  const [samples] = useState(() => {
    const listeners = new Set<(t: AudioTelemetry) => void>()
    return {
      emit: (t: AudioTelemetry) => listeners.forEach(fn => fn(t)),
      subscribe: (fn: (t: AudioTelemetry) => void) => {
        listeners.add(fn)
        return () => { listeners.delete(fn) }
      },
    }
  })
  const [fullscreen, setFullscreen] = useState(false)
  const [toast, setToast] = useState<string | null>(null)
  const toastTimer = useRef<number | null>(null)

  const showToast = useCallback((msg: string) => {
    setToast(msg)
    if (toastTimer.current) window.clearTimeout(toastTimer.current)
    toastTimer.current = window.setTimeout(() => setToast(null), 4000)
  }, [])

  const enabled = isTauri() || Boolean(preview)

  const {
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
  } = useLyricSession({
    api,
    enabled,
    resyncWhenKtvActive: true,
    samePlayback: sameStagePlayback,
    onBootstrap: (b) => {
      setPresets(b.presets)
      setGroup(b.presets.find((p) => p.id === b.settings.vocalPreset)?.group ?? b.presets[0]?.group ?? '')
      setDevices(b.devices)
      setTelemetry(prev => prev ?? b.telemetry)
    },
    onModeChange: (active) => {
      if (!active) {
        setTelemetry(null)
      } else {
        api
          .listAudioDevices()
          .then((d) => setDevices(d))
          .catch(() => {})
      }
    },
  })

  useEffect(() => {
    if (!enabled) return
    let mounted = true
    let unsub: (() => void) | null = null
    api
      .onAudioTelemetry((t) => {
        if (!mounted) return
        samples.emit(t)
        const route = t.monitorEnabled && t.online ? String(t.sessionId) : ''
        setLatencyMs(latencyDisplay.read(t.latencyMs, route, performance.now()))
        if (lightRef.current) {
          const level = t.monitorEnabled ? clamp01((t.vocalRmsDb + 50) / 42) : 0
          lightRef.current.style.opacity = String(level)
        }
        setTelemetry(prev => sameIndicators(prev, t) ? prev : t)
      })
      .then((fn) => {
        if (mounted) unsub = fn
        else fn()
      })
      .catch(() => {})
    return () => {
      mounted = false
      unsub?.()
    }
  }, [enabled, latencyDisplay, samples])

  const offline = ktvActive && telemetry?.online === false && !telemetry.recovering
  useEffect(() => {
    if (!offline) return
    let active = true
    api.listAudioDevices().then(list => { if (active) setDevices(list) }).catch(e => showToast(String(e)))
    return () => { active = false }
  }, [offline, showToast])

  const visible = ktvActive && !!settings?.overlayHidden
  useEffect(() => {
    const sync = () => clock.setActive(visible && !document.hidden)
    sync()
    document.addEventListener('visibilitychange', sync)
    return () => document.removeEventListener('visibilitychange', sync)
  }, [clock, visible])

  const offsetMs = settings?.offsetMs ?? 0

  const { fontFamily } = useLyricFont(fonts, settings?.lyricFont, visible)
  const coverUrl = useCoverAsset(playback?.coverId, visible)

  const inputDevices = devices.filter(d => d.kind === 'microphone')
  const outputDevices = devices.filter(d => !d.isInput && (d.kind === 'headphones' || d.kind === 'other'))
  const backingDevices = devices.filter(d => d.isInput && d.kind === 'cable')
  const speakerDevices = speakerOptions(devices, settings?.outputDevice)
  const speakerTarget = speakerSelection(speakerDevices, speakerChoice)?.id ?? ''
  const speakerMode = Boolean(telemetry?.speakerMode)
  const speakerPercent = telemetry?.speakerPercent ?? settings?.masterVolume ?? 50
  const routeBusy = switching || !!telemetry?.recovering
  const missingSpeaker = !!speakerChoice && !speakerTarget

  const selectSpeaker = (list: AudioDeviceInfo[]) => {
    const speakers = speakerOptions(list, settings?.outputDevice)
    const target = speakerSelection(speakers, speakerChoice)
    if (!target) {
      showToast(!speakers.length ? '未找到可用外放设备，请检查连接并刷新设备'
        : speakerChoice ? '上次的外放设备已离线，请重新选择' : '请先在设置中选择外放设备')
    }
    return target?.id
  }

  const changeDevice = async (request: () => Promise<AudioTelemetry>) => {
    if (switching) return
    setSwitching(true)
    try {
      setTelemetry(await request())
    } catch (e) {
      showToast(String(e))
    } finally {
      setSwitching(false)
    }
  }

  const switchOutput = async (openSettings: () => void) => {
    if (switching) return
    setSwitching(true)
    try {
      let target = null
      if (!speakerMode) {
        const list = await api.listAudioDevices()
        setDevices(list)
        target = selectSpeaker(list)
        if (!target) {
          openSettings()
          return
        }
      }
      const result = await api.setSpeakerRoute(target)
      if (target && result.speakerMode) setSpeakerChoice(target)
      setTelemetry(result)
      showToast(result.speakerMode ? `${result.activeOutput} · 总音量 ${result.speakerPercent}% · 人声已关闭` : '已切回耳机 · 耳返已关闭')
    } catch (err) {
      showToast(String(err))
    } finally {
      setSwitching(false)
    }
  }

  const changeSpeakerVolume = (percent: number) => {
    setSettings((prev) =>
      prev &&
      (speakerMode
        ? { ...prev, speakerMix: { ...prev.speakerMix, master: percent } }
        : { ...prev, masterVolume: percent }),
    )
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
    const activeBase: VocalParams = speakerMode
      ? {
          ...settings.vocal,
          monitorVolume: settings.speakerMix.monitor,
          bgmVolume: settings.speakerMix.bgm,
        }
      : settings.vocal
    const next: VocalParams = { ...activeBase, ...patch }
    const nextPreset = customPreset ?? settings.vocalPreset
    if (speakerMode) {
      setSettings({
        ...settings,
        vocalPreset: nextPreset,
        vocal: {
          ...next,
          monitorVolume: settings.vocal.monitorVolume,
          bgmVolume: settings.vocal.bgmVolume,
        },
        speakerMix: {
          ...settings.speakerMix,
          monitor: next.monitorVolume,
          bgm: next.bgmVolume,
        },
      })
    } else {
      setSettings({ ...settings, vocal: next, vocalPreset: nextPreset })
    }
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
    if (!telemetry?.online) return
    const target = !telemetry.monitorEnabled
    try {
      const t = await api.setMonitorEnabled(target, telemetry.sessionId)
      setTelemetry(t)
      if (target)
        showToast(speakerMode ? '外放人声已开启 · 请让麦克风远离音箱' : '耳返已开启 · 建议佩戴耳机并注意音量')
    } catch (err) {
      showToast(String(err))
    }
  }

  const setBgmPitch = async (semitones: number) => {
    const clamped = Math.max(-6, Math.min(6, Math.round(semitones)))
    try {
      const next = await api.setBgmPitch(clamped)
      setTelemetry(next)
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
    if (!settings || switching) return
    const list = await api.listAudioDevices()
    setDevices(list)
    if (telemetry?.online && !telemetry.bridgeReconnecting && (telemetry.bgmActive || !list.some(d => d.isInput && d.kind === 'cable'))) {
      showToast('已刷新音频设备列表')
      return
    }
    if (telemetry?.recording) {
      showToast('已刷新设备，请结束录音后再重连')
      return
    }
    const target = speakerMode ? selectSpeaker(list) : null
    if (target === undefined) return
    await changeDevice(async () => {
      const t = await api.setSpeakerRoute(target)
      if (target) setSpeakerChoice(target)
      showToast('已重连 · ' + t.activeOutput + ' · 人声已关闭')
      return t
    })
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

  const monitorOn = !!telemetry?.monitorEnabled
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
    lightRef,
    samples,
    latencyMs,
    durationMs,
    handleSeek,
    handleLyricSeek,
    speakerMode,
    speakerDevices,
    speakerTarget,
    missingSpeaker,
    changeDevice,
    backingDevices,
    setSpeakerChoice,
    speakerPercent,
    changeSpeakerVolume,
    routeBusy,
    switchOutput,
    toggleMonitor,
    setBgmPitch,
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
