import { useCallback, useEffect, useRef, useState } from 'react'
import { isTauri } from '@tauri-apps/api/core'
import {
  ChevronUp, Minus, Plus, Maximize2, Minimize2, X, SkipBack, Play, Pause, SkipForward,
  Headphones, Speaker, Volume2, VolumeX, Mic, Captions, SlidersHorizontal,
} from 'lucide-react'
import { version } from '../../package.json'
import { api, formatSigned, formatTime } from '../api'
import { useStage, type Stage } from './useStage'
import { controlPlayback } from '../media'
import { StageBackground } from './StageBackground'
import { LyricsCanvas } from './LyricsCanvas'
import { TransportProgress } from './TransportProgress'
import { SongPicker } from './SongPicker'
import { VolumePopover } from './VolumePopover'
import { SoundPopover } from './SoundPopover'
import { EnginePopover } from './EnginePopover'

type Panel = 'volume' | 'sound' | 'engine' | 'picker' | null

function useChrome(active: boolean) {
  const [hovered, setHovered] = useState(false)
  const [idle, setIdle] = useState(false)
  useEffect(() => {
    setIdle(false)
    if (!active) return
    let timer: number
    const wake = () => {
      setIdle(false)
      window.clearTimeout(timer)
      timer = window.setTimeout(() => setIdle(true), 3500)
    }
    wake()
    window.addEventListener('pointermove', wake)
    return () => {
      window.clearTimeout(timer)
      window.removeEventListener('pointermove', wake)
    }
  }, [active])
  return {
    fade: active && idle && !hovered ? 'opacity-25 duration-700' : 'opacity-100 duration-0',
    hover: { onPointerEnter: () => setHovered(true), onPointerLeave: () => setHovered(false) },
  }
}

function RecordButton({ stage }: { stage: Stage }) {
  const { telemetry: t, routeBusy, showToast } = stage
  const [pending, setPending] = useState(false)
  const recording = !!t?.recording
  const toggle = async () => {
    if (!recording && (!t?.online || !t.bgmActive || !t.monitorEnabled || routeBusy)) {
      showToast('请先连接伴奏并开启耳返或外放人声')
      return
    }
    setPending(true)
    try {
      const name = await stage.api.setRecording(!recording)
      showToast(recording ? '已保存 ' + name : '开始录制人声与伴奏')
    } catch (e) {
      showToast(String(e))
    } finally {
      setPending(false)
    }
  }
  useEffect(() => {
    if (t?.recordingFailed) showToast('录音写入异常，请检查磁盘空间')
  }, [t?.recordingFailed, showToast])
  useEffect(() => {
    if (!isTauri()) return
    let disposed = false
    let unsub: (() => void) | null = null
    api.onRecordingFinished((name) => {
      if (!disposed) showToast('录制完成，已保存 ' + name)
    }).then((fn) => {
      if (disposed) fn()
      else unsub = fn
    }).catch(() => {})
    return () => {
      disposed = true
      unsub?.()
    }
  }, [showToast])
  return (
    <button
      className={
        'flex shrink-0 h-9 min-w-9 items-center justify-center rounded-full text-xs font-mono tabular-nums transition-colors ' +
        (recording
          ? 'px-2.5 text-rose-300 bg-rose-500/[0.14] hover:bg-rose-500/[0.22]'
          : 'px-2 text-white/60 hover:text-white hover:bg-white/[0.08]')
      }
      disabled={pending || !stage.settings}
      onClick={toggle}
      title={recording ? '点击停止并保存录音' : '开始录制 WAV'}
    >
      <span className={'flex h-4 w-4 items-center justify-center rounded-full border border-current ' + (recording ? 'text-rose-400' : '')}>
        <i className={'dot ' + (recording ? 'bg-rose-400 animate-pulse' : 'bg-current')} />
      </span>
      <span className={'overflow-hidden transition-[max-width,opacity] duration-200 ' + (recording ? 'max-w-16 opacity-100' : 'max-w-0 opacity-0')}>
        {recording && <span className="pl-1.5">{formatTime(t.recordingSec * 1000)}</span>}
      </span>
    </button>
  )
}

export function KtvStage() {
  const stage = useStage()
  const { playback, settings, telemetry: t, monitorOn, speakerMode, latencyMs, showToast, clock } = stage
  const offsetMs = settings?.offsetMs ?? 0
  const offsetSec = formatSigned(offsetMs / 1000, 1) + 's'
  const VolumeIcon = stage.speakerPercent === 0 ? VolumeX : Volume2
  const [panel, setPanel] = useState<Panel>(null)
  const [focusNonce, setFocusNonce] = useState(0)
  const focusPicker = useCallback(() => {
    setPanel('picker')
    setFocusNonce(n => n + 1)
  }, [])
  const openPicker = useCallback(() => setPanel('picker'), [])
  const closePicker = useCallback(() => setPanel((p) => (p === 'picker' ? null : p)), [])
  const chrome = useChrome(!!playback?.isPlaying && monitorOn && !panel)
  const native = isTauri()
  const visible = !!settings && !settings.overlayHidden
  const report = (e: unknown) => showToast(String(e))
  const preset = settings?.vocal.bypass
    ? '原声旁路'
    : !settings
      ? '耳畔暖声'
      : (stage.presets.find((p) => p.id === settings.vocalPreset)?.label ?? '自定义')
  const { fullscreen, handleToggleFullscreen } = stage
  const drag = fullscreen ? {} : { 'data-tauri-drag-region': true }
  const format = t?.outputFormat?.trim().replace(' bit', '-bit')
  const quality = format === '—' ? '' : format
  const activeLatency = monitorOn && t?.online && !t.recovering && latencyMs != null ? latencyMs : null
  const delay = (activeLatency ?? 0).toFixed(1) + ' ms'
  const latencyTier =
    activeLatency == null ? 'idle' : activeLatency < 15 ? 'good' : activeLatency <= 50 ? 'warn' : 'high'
  const latencyDot =
    latencyTier === 'good'
      ? 'bg-emerald-400 animate-pulse'
      : latencyTier === 'warn'
        ? 'bg-amber-300 animate-pulse'
        : latencyTier === 'high'
          ? 'bg-rose-400 animate-pulse'
          : 'bg-white/30'
  const latencyText =
    latencyTier === 'good'
      ? 'text-emerald-300/90'
      : latencyTier === 'warn'
        ? 'text-amber-200/85'
        : latencyTier === 'high'
          ? 'text-rose-300/95'
          : 'text-white/40'
  const highLatencyWarned = useRef(false)
  useEffect(() => {
    if (latencyTier === 'high') {
      if (highLatencyWarned.current) return
      const timer = window.setTimeout(() => {
        highLatencyWarned.current = true
        showToast('当前音频延迟超过 50 ms，请检查音频设置')
      }, 1500)
      return () => window.clearTimeout(timer)
    }
    if (!monitorOn || !t?.online || (activeLatency != null && activeLatency <= 45)) {
      highLatencyWarned.current = false
    }
  }, [latencyTier, monitorOn, t?.online, activeLatency, showToast])
  const pitchSemitones = t?.bgmPitchSemitones ?? 0
  const pitchLabel = pitchSemitones === 0 ? '原调' : `${formatSigned(pitchSemitones)}调`
  const pitchReady = !!t?.online && !!t?.bgmActive
  const lyricOffsetMs = offsetMs - Math.round(t?.bgmPitchDelayMs ?? 0)
  const offline = stage.inputDevices.length ? '音频未连接' : '未检测到麦克风'
  const warning = t?.feedbackLimited && monitorOn
    ? '疑似啸叫，已降低人声约 12 dB，请先调低总音量并移开麦克风'
    : t?.bridgeReconnecting ? '伴奏已断开，正在重新连接…' : null
  const status = t?.recovering
    ? '重连中…'
    : !t?.online
      ? offline
      : [quality, delay].filter(Boolean).join(' · ')
  const toggleOverlay = async () => {
    if (native) await api.currentWindow().minimize()
    await stage.api.setOverlayHidden(false)
  }
  const toggleEngine = () => setPanel(panel === 'engine' ? null : 'engine')

  useEffect(() => {
    const shortcuts = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return
      if (event.ctrlKey && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        focusPicker()
      } else if (event.key === 'Escape' && panel) {
        event.preventDefault()
        setPanel(null)
        document.querySelector<HTMLElement>('[data-trigger="' + panel + '"]')?.focus({ preventScroll: true })
      }
    }
    window.addEventListener('keydown', shortcuts)
    return () => window.removeEventListener('keydown', shortcuts)
  }, [panel, focusPicker])

  useEffect(() => {
    const outside = (e: PointerEvent) => {
      if (e.target instanceof Element && !e.target.closest('.panel, [data-panel]')) {
        setPanel(null)
      }
    }
    window.addEventListener('pointerdown', outside)
    return () => {
      window.removeEventListener('pointerdown', outside)
    }
  }, [])

  return (
    <div className="stage relative flex flex-col w-full h-full overflow-hidden select-none text-sm text-white/70">
      <StageBackground coverUrl={stage.coverUrl} lightRef={stage.lightRef} />
      <LyricsCanvas
        key={playback?.trackGeneration}
        lines={stage.lines}
        clock={clock}
        offsetMs={lyricOffsetMs}
        bilingual={!!settings?.bilingual}
        fontFamily={stage.fontFamily}
        lyricColor={settings?.lyricColor}
        canSeek={!!playback?.canSeek}
        ktvActive={stage.ktvActive}
        handleLyricSeek={stage.handleLyricSeek}
        openPicker={focusPicker}
        hasSong={!!playback?.title}
      />
      <header
        {...drag}
        className="absolute inset-x-0 top-0 z-20 h-14 min-[900px]:h-16 px-2 min-[760px]:px-6 grid grid-cols-[1fr_clamp(140px,calc(100%_-_540px),460px)_1fr] items-center gap-3 whitespace-nowrap"
        style={{ background: 'linear-gradient(to bottom, rgba(6,7,11,0.52) 0%, rgba(6,7,11,0.16) 68%, transparent 100%)' }}
      >
        <div {...drag} className="flex items-center gap-2.5 min-[900px]:gap-3.5 min-w-0 max-[760px]:text-xs">
          <svg width="76" height="20" viewBox="0 0 114 30" fill="none" role="img" aria-label="LYRA" className="shrink-0 pointer-events-none">
            <defs>
              <linearGradient id="lyra-logo-dot" x1="99" y1="6" x2="99" y2="25" gradientUnits="userSpaceOnUse">
                <stop offset="0%" stopColor="#FEF3C7" />
                <stop offset="100%" stopColor="#F59E0B" />
              </linearGradient>
            </defs>
            <path d="M2 6H5.1V21.9H15.2V24.6H2V6Z" fill="rgba(255,255,255,0.94)" />
            <path d="M27.8 6H31.3L37.4 15.1L43.5 6H47L39 17.6V24.6H35.9V17.6L27.8 6Z" fill="rgba(255,255,255,0.94)" />
            <path d="M59.5 6H68.8C73.1 6 75.8 8.3 75.8 11.9C75.8 14.8 74.1 16.9 71.1 17.6L76.3 24.6H72.7L67.8 17.9H62.6V24.6H59.5V6ZM68.4 15.3C71.1 15.3 72.7 14 72.7 11.9C72.7 9.8 71.1 8.6 68.4 8.6H62.6V15.3H68.4Z" fill="rgba(255,255,255,0.94)" />
            <path d="M97.4 6H100.7L110.2 24.6H106.8L99 9.2L91.3 24.6H87.9L97.4 6Z" fill="rgba(255,255,255,0.96)" />
            <circle cx="99.05" cy="19.6" r="2.2" fill="url(#lyra-logo-dot)" />
          </svg>
          <span {...drag} className="max-[760px]:-mx-1.5 text-[10px] min-[760px]:text-[11px] font-mono tracking-normal text-white/35 shrink-0">v{version}</span>
          <SongPicker focusNonce={focusNonce} open={panel === 'picker'} onOpen={openPicker} close={closePicker} playback={playback} notify={showToast} />
        </div>
        <div {...drag} className={'flex flex-col items-center justify-center min-w-0 leading-tight' + (panel === 'picker' ? ' max-[859px]:invisible' : '')}>
          <div
            className="w-full max-w-[200px] min-[860px]:max-w-[320px] min-[1280px]:max-w-[460px] truncate text-center text-white/85 font-medium text-xs min-[760px]:text-sm"
            title={
              playback
                ? [
                    playback.title,
                    playback.artist,
                    playback.album,
                    playback.details.subtitle,
                    playback.details.albumArtist && `专辑艺人 · ${playback.details.albumArtist}`,
                    playback.details.genres.join(' / '),
                    playback.details.trackNumber > 0 &&
                      `曲目 ${playback.details.trackNumber}${playback.details.albumTrackCount > 0 ? ' / ' + playback.details.albumTrackCount : ''}`,
                  ]
                    .filter(Boolean)
                    .join('\n')
                : ''
            }
          >
            {[playback?.title, playback?.artist].filter(Boolean).join(' · ') || '等待播放'}
          </div>
          <div
            className={
              'select-none mt-0.5 flex items-center justify-center gap-1.5 text-[10px] min-[900px]:text-[11px] font-mono tabular-nums text-white/40 ' +
              (latencyTier === 'high' ? 'cursor-pointer hover:text-rose-200' : 'pointer-events-none')
            }
            data-panel={latencyTier === 'high' ? '' : undefined}
            title={latencyTier === 'high' ? '音频延迟超过 50 ms，点击检查音频设置' : undefined}
            onClick={latencyTier === 'high' ? () => setPanel('engine') : undefined}
          >
            <i className={'dot shrink-0 ' + latencyDot} />
            <span>
              {activeLatency != null ? (
                <>
                  {quality && quality + ' · '}
                  <span className={latencyText}>{delay}</span>
                </>
              ) : status}
            </span>
          </div>
        </div>
        <div {...drag} className="flex h-full items-center justify-end min-w-0 gap-1 min-[1000px]:gap-1.5">
          <RecordButton stage={stage} />
          <button
            disabled={!settings}
            className="stage-icon"
            title={visible ? '悬浮歌词：开' : '悬浮歌词：关'}
            aria-pressed={visible}
            onClick={() => toggleOverlay().catch(report)}
          >
            <Captions size={18} />
          </button>
          <div className="relative flex h-full items-center shrink-0">
            <button
              className="stage-icon"
              data-panel
              disabled={!settings}
              data-trigger="engine" title="音频与歌词设置"
              aria-expanded={panel === 'engine'}
              onClick={toggleEngine}
            >
              <SlidersHorizontal size={17} />
            </button>
            {panel === 'engine' && <EnginePopover stage={stage} />}
          </div>
          <span className="h-3.5 w-px bg-white/[0.08] shrink-0 min-[800px]:mx-1" />
          <button tabIndex={-1} className="stage-icon" disabled={!native} title="最小化" onClick={() => api.currentWindow().minimize()}>
            <Minus size={16} />
          </button>
          <button
            className="stage-icon"
            disabled={!native}
            title={fullscreen ? '退出全屏' : '全屏'}
            tabIndex={-1}
            onClick={e => {
              e.currentTarget.blur()
              void handleToggleFullscreen()
            }}
          >
            {fullscreen ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
          </button>
          <button tabIndex={-1} className="stage-icon" disabled={!native} title="关闭" onClick={() => api.currentWindow().close()}>
            <X size={17} />
          </button>
        </div>
      </header>
      <footer
        {...chrome.hover}
        className={'relative shrink-0 z-10 pt-7 min-[900px]:pt-10 min-[1280px]:pt-12 pb-3.5 min-[900px]:pb-5 min-[1280px]:pb-6 px-4 min-[900px]:px-8 min-[1280px]:px-10 transition-opacity ' + chrome.fade}
        style={{ background: 'linear-gradient(to top, rgba(6,7,11,0.72) 0%, rgba(6,7,11,0.28) 58%, transparent 100%)' }}
      >
        <div className="relative w-full max-w-[clamp(620px,62vw,1040px)] mx-auto flex flex-col gap-2 min-[900px]:gap-3">
          <TransportProgress
            clock={clock}
            durationMs={stage.durationMs}
            isPlaying={!!playback?.isPlaying}
            canSeek={!!playback?.canSeek}
            trackKey={playback?.trackKey ?? ''}
            trackGeneration={playback?.trackGeneration ?? 0}
            onSeek={stage.handleSeek}
          />
          <div className="grid grid-cols-[1fr_auto_1fr] items-center gap-2 whitespace-nowrap px-1 min-[900px]:px-4 min-[1280px]:px-6">
            <div className="flex min-w-0 items-center gap-1 min-[1000px]:gap-1.5 min-[1280px]:gap-2">
              <button
                data-trigger="sound" title="声音预设"
                aria-expanded={panel === 'sound'}
                disabled={!settings}
                className="flex min-w-0 h-9 min-[900px]:h-10 min-[1280px]:h-11 items-center gap-1 min-[1280px]:gap-1.5 rounded-full px-2.5 min-[1280px]:px-3 text-xs min-[1280px]:text-[13px] text-white/75 hover:text-white hover:bg-white/[0.08] aria-expanded:bg-white/[0.11] aria-expanded:text-white"
                data-panel
                onClick={() => setPanel(panel === 'sound' ? null : 'sound')}
              >
                <span className="max-w-12 min-[740px]:max-w-20 truncate">{preset}</span>
                <ChevronUp size={13} className={'shrink-0 transition-transform duration-150' + (panel === 'sound' ? ' rotate-180' : '')} />
                {settings?.profile && (
                  <i className={'dot shrink-0 ' + (settings.profile.preset === settings.vocalPreset ? 'bg-emerald-300' : 'bg-amber-300')} />
                )}
              </button>
              <div
                role="group"
                aria-label="伴奏升降调"
                className={
                  'flex shrink-0 items-center transition-colors ' +
                  (pitchReady ? 'text-white/40 hover:text-white/80' : 'text-white/20 opacity-60')
                }
              >
                <button
                  disabled={!pitchReady || pitchSemitones <= -6}
                  className="grid h-9 w-5 min-[1280px]:h-11 min-[1280px]:w-7 place-items-center rounded-full hover:text-white hover:bg-white/[0.08] disabled:opacity-35 disabled:hover:bg-transparent"
                  title={pitchReady ? '伴奏降半音' : '需连接 VB-Cable 伴奏桥'}
                  onClick={() => void stage.setBgmPitch(pitchSemitones - 1)}
                >
                  <Minus size={13} />
                </button>
                <button
                  disabled={!pitchReady}
                  className={`h-9 min-[900px]:h-10 min-w-8 min-[1280px]:h-11 min-[1280px]:min-w-[44px] px-1 rounded-full font-mono tabular-nums text-[11px] min-[1280px]:text-xs hover:text-white hover:bg-white/[0.08] disabled:hover:bg-transparent ${pitchSemitones !== 0 ? 'text-amber-300' : 'text-white/50'}`}
                  title={pitchReady ? '点击恢复原调（切歌自动归零）' : '需连接 VB-Cable 伴奏桥'}
                  onClick={() => void stage.setBgmPitch(0)}
                >
                  {pitchLabel}
                </button>
                <button
                  disabled={!pitchReady || pitchSemitones >= 6}
                  className="grid h-9 w-5 min-[1280px]:h-11 min-[1280px]:w-7 place-items-center rounded-full hover:text-white hover:bg-white/[0.08] disabled:opacity-35 disabled:hover:bg-transparent"
                  title={pitchReady ? '伴奏升半音' : '需连接 VB-Cable 伴奏桥'}
                  onClick={() => void stage.setBgmPitch(pitchSemitones + 1)}
                >
                  <Plus size={13} />
                </button>
              </div>
              <span className="h-3 w-px bg-white/[0.08] shrink-0 max-[860px]:hidden" />
              <div role="group" aria-label="歌词偏移" className="flex shrink-0 items-center text-white/35 hover:text-white/75 transition-colors">
                <button
                  className="grid h-9 w-5 min-[1280px]:h-11 min-[1280px]:w-7 place-items-center rounded-full hover:text-white hover:bg-white/[0.08]"
                  title="歌词推后 0.1s"
                  onClick={() => stage.api.adjustOffsetMs(-100).catch(report)}
                >
                  <Minus size={13} />
                </button>
                <button
                  className={`h-9 min-[900px]:h-10 min-w-8 min-[1280px]:h-11 min-[1280px]:min-w-[50px] px-0.5 rounded-full font-mono tabular-nums text-[11px] min-[1280px]:text-xs hover:text-white hover:bg-white/[0.08] ${offsetMs !== 0 ? 'text-amber-300' : 'text-white/38'}`}
                  title="点击归零歌词偏移"
                  onClick={() => stage.api.resetOffsetMs().catch(report)}
                >{offsetSec}</button>
                <button
                  className="grid h-9 w-5 min-[1280px]:h-11 min-[1280px]:w-7 place-items-center rounded-full hover:text-white hover:bg-white/[0.08]"
                  title="歌词提前 0.1s"
                  onClick={() => stage.api.adjustOffsetMs(100).catch(report)}
                >
                  <Plus size={13} />
                </button>
              </div>
            </div>
            <div className="flex items-center justify-center gap-1 min-[900px]:gap-2">
              <button
                className="grid h-9 w-9 min-[900px]:h-10 min-[900px]:w-10 min-[1280px]:h-11 min-[1280px]:w-11 place-items-center rounded-full text-white/75 hover:text-white hover:bg-white/[0.08]"
                disabled={!native}
                title="上一首"
                onClick={() => controlPlayback(stage.api.mediaControl, 'prev', showToast)}
              >
                <SkipBack fill="currentColor" size={16} className="min-[1280px]:size-[17px]" />
              </button>
              <button
                className="play-toggle grid h-10 w-10 min-[1280px]:h-11 min-[1280px]:w-11 place-items-center rounded-full bg-white/[0.92] hover:bg-white hover:scale-[1.04] active:scale-[0.97] text-[#0A0C12] shadow-[0_0_24px_rgba(255,255,255,0.22)] transition-all"
                disabled={!native && !playback}
                title={playback?.isPlaying ? '暂停' : '播放'}
                onClick={() => controlPlayback(stage.api.mediaControl, 'play_pause', showToast)}
              >
                {playback?.isPlaying ? <Pause fill="currentColor" size={18} className="min-[1280px]:size-[21px]" /> : <Play fill="currentColor" size={18} className="translate-x-px min-[1280px]:size-[21px]" />}
              </button>
              <button
                className="grid h-9 w-9 min-[900px]:h-10 min-[900px]:w-10 min-[1280px]:h-11 min-[1280px]:w-11 place-items-center rounded-full text-white/75 hover:text-white hover:bg-white/[0.08]"
                disabled={!native}
                title="下一首"
                onClick={() => controlPlayback(stage.api.mediaControl, 'next', showToast)}
              >
                <SkipForward fill="currentColor" size={16} className="min-[1280px]:size-[17px]" />
              </button>
            </div>
            <div className="flex items-center justify-end gap-2 min-[900px]:gap-3">
              <button
                aria-pressed={monitorOn}
                title={!t?.online ? offline + '，点击检查设备' : speakerMode ? (monitorOn ? '关闭外放人声' : '开启外放人声') : (monitorOn ? '关闭人声返听' : '开启人声返听')}
                className={
                  'monitor relative grid size-9 min-[900px]:size-10 min-[1280px]:size-11 place-items-center rounded-full transition-all duration-200 ' +
                  (t?.feedbackLimited && monitorOn
                    ? 'text-rose-300 bg-rose-500/20'
                    : monitorOn
                    ? 'text-amber-300 bg-amber-300/[0.12] hover:bg-amber-300/[0.18] shadow-[0_0_20px_rgba(251,191,36,0.20)]'
                    : 'text-white/50 hover:text-white hover:bg-white/[0.08]')
                }
                disabled={!settings || stage.routeBusy}
                onClick={() => t?.online ? void stage.toggleMonitor() : setPanel('engine')}
              >
                <Mic size={18} strokeWidth={monitorOn ? 1.7 : 1.5} className={monitorOn ? 'stroke-[1.7]' : ''} />
                {monitorOn && <i className="absolute bottom-1 size-1 rounded-full bg-amber-300 animate-pulse" />}
              </button>
              <div
                role="group"
                aria-label="输出设备"
                className="relative inline-flex h-9 w-[76px] min-[900px]:h-10 min-[900px]:w-[84px] min-[1280px]:h-11 min-[1280px]:w-[92px] p-[3px] rounded-full bg-white/[0.035]"
              >
                <span
                  className={
                    'absolute left-[3px] inset-y-[3px] w-[calc(50%-3px)] rounded-full transition-transform duration-200 ease-out ' +
                    (speakerMode ? 'translate-x-full bg-amber-300/[0.14]' : 'translate-x-0 bg-white/[0.11]')
                  }
                />
                {[Headphones, Speaker].map((Icon, index) => {
                  const active = speakerMode === (index === 1)
                  const title = index ? '音箱外放 · ' + (stage.speakerDevices.find(d => d.id === stage.speakerTarget)?.name ?? '请选择设备')
                    : '耳机返听' + (!speakerMode && t?.online ? ' · ' + t.activeOutput : '')
                  return (
                    <button
                      key={title}
                      title={title}
                      aria-pressed={active}
                      disabled={!settings || stage.switching || !!t?.recording}
                      className={'relative grid flex-1 place-items-center ' + (active ? (speakerMode ? '!text-amber-200' : 'text-white') : 'text-white/45 hover:!text-white/80')}
                      onClick={() => {
                        if (!active) void stage.switchOutput(() => setPanel('engine'))
                      }}
                    >
                      <Icon size={16} className="min-[1280px]:size-[18px]" strokeWidth={1.5} />
                    </button>
                  )
                })}
              </div>
              <button
                data-panel
                disabled={!settings}
                data-trigger="volume" title="调节人声 / 伴奏 / 外放音量"
                aria-expanded={panel === 'volume'}
                className="grid h-9 w-9 min-[900px]:h-10 min-[900px]:w-10 min-[1280px]:h-11 min-[1280px]:w-11 place-items-center rounded-full shrink-0 text-white/70 hover:text-white hover:bg-white/[0.08] aria-expanded:bg-white/[0.11] aria-expanded:text-white"
                onClick={() => setPanel(panel === 'volume' ? null : 'volume')}
              >
                <VolumeIcon size={17} className="min-[1280px]:size-[19px]" />
              </button>
            </div>
          </div>
          {panel === 'volume' && <VolumePopover stage={stage} />}
          {panel === 'sound' && <SoundPopover stage={stage} />}
        </div>
      </footer>
      {warning && (
        <div role="alert" className="absolute z-30 top-[64px] left-1/2 -translate-x-1/2 pointer-events-none text-center rounded-xl bg-rose-950/95 border border-rose-200/25 text-rose-100 text-xs px-4 py-2">
          {warning}
        </div>
      )}
      {stage.toast && (
        <div
          role="status"
          style={warning ? { top: 124 } : undefined}
          className="absolute z-30 top-[68px] left-1/2 -translate-x-1/2 text-[11px] leading-4 bg-[#0B0E16]/75 backdrop-blur-xl border border-white/[0.10] shadow-[0_8px_28px_rgba(0,0,0,0.32)] text-white/90 rounded-full px-4 py-1.5 pointer-events-none break-all"
        >
          {stage.toast}
        </div>
      )}
    </div>
  )
}
