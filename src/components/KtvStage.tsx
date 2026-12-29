import { useCallback, useEffect, useState } from 'react'
import { isTauri } from '@tauri-apps/api/core'
import {
  ChevronUp, Minus, Plus, Maximize2, Minimize2, X, SkipBack, Play, Pause, SkipForward,
  Headphones, Speaker, Volume2, VolumeX, Mic, Captions, Search, SlidersHorizontal,
} from 'lucide-react'
import { api, formatTime } from '../api'
import { useStage, type Stage } from './useStage'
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
  return (
    <button
      className="flex shrink-0 h-10 min-w-10 min-[1280px]:h-11 min-[1280px]:min-w-11 items-center justify-center rounded-full px-2 min-[1280px]:px-2.5 hover:bg-white/[0.08] text-xs font-mono tabular-nums"
      disabled={pending || !stage.settings}
      onClick={toggle}
      title={recording ? '点击停止并保存录音' : '开始录制 WAV'}
    >
      <span className={'flex h-4 w-4 items-center justify-center rounded-full border border-current ' + (recording ? 'text-rose-400' : '')}>
        <i className={'dot ' + (recording ? 'bg-rose-400 animate-pulse' : 'bg-current')} />
      </span>
      <span className={'overflow-hidden transition-[max-width,opacity] duration-200 ' + (recording ? 'max-w-20 opacity-100' : 'max-w-0 opacity-0')}>
        {recording && <span className="pl-1.5">{formatTime(t.recordingSec * 1000)}</span>}
      </span>
    </button>
  )
}

export function KtvStage() {
  const stage = useStage()
  const { playback, settings, telemetry: t, monitorOn, speakerMode, latencyMs, showToast, clock } = stage
  const offsetMs = settings?.offsetMs ?? 0
  const offsetSec = `${offsetMs > 0 ? '+' : ''}${(offsetMs / 1000).toFixed(1)}s`
  const VolumeIcon = stage.speakerPercent === 0 ? VolumeX : Volume2
  const [panel, setPanel] = useState<Panel>(null)
  const openPicker = useCallback(() => setPanel('picker'), [])
  const closePicker = useCallback(() => setPanel((p) => (p === 'picker' ? null : p)), [])
  const close = () => setPanel(null)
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
  const status = t?.recovering
    ? '重连中…'
    : !t?.online
      ? '未连接'
      : monitorOn && latencyMs != null
        ? (t.exclusiveActive ? '双独占 · ' : '') + latencyMs.toFixed(1) + ' ms'
        : (t.exclusiveActive ? '双独占' : '已就绪') + (format && format !== '—' ? ' · ' + format : '')
  const toggleEngine = () => setPanel(panel === 'engine' ? null : 'engine')

  useEffect(() => {
    const outside = (e: PointerEvent) => {
      if (e.target instanceof Element && !e.target.closest('.panel, [data-panel]')) {
        setPanel((p) => (p === 'picker' ? p : null))
      }
    }
    window.addEventListener('pointerdown', outside)
    return () => {
      window.removeEventListener('pointerdown', outside)
    }
  }, [])

  return (
    <div className="stage relative w-full h-full overflow-hidden select-none text-sm text-white/70">
      <StageBackground coverUrl={stage.coverUrl} vocalEnergy={stage.vocalEnergy} />
      <LyricsCanvas
        key={playback?.trackGeneration}
        lines={stage.lines}
        clock={clock}
        offsetMs={offsetMs}
        bilingual={!!settings?.bilingual}
        fontFamily={stage.fontFamily}
        ktvActive={stage.ktvActive}
        handleLyricSeek={stage.handleLyricSeek}
        openPicker={openPicker}
        hasSong={!!playback?.title}
      />
      <header
        {...drag}
        className="relative z-20 h-14 px-4 min-[760px]:px-6 grid grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center whitespace-nowrap"
        style={{ background: 'linear-gradient(to bottom, rgba(6,7,11,0.52) 0%, rgba(6,7,11,0.16) 68%, transparent 100%)' }}
      >
        <div {...drag} className="flex gap-2.5 min-[760px]:gap-4 items-center min-w-0 pr-3 min-[760px]:pr-5">
          <strong {...drag} className="tracking-[.34em] text-white/90">
            LYRA
          </strong>
          <span className="text-white/30">/</span>
          <div
            className="min-w-0 truncate"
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
          <button
            className="stage-icon"
            title="点歌"
            data-panel
            aria-expanded={panel === 'picker'}
            onClick={() => setPanel(panel === 'picker' ? null : 'picker')}
          >
            <Search size={17} />
          </button>
        </div>
        <button
          disabled={!settings}
          className="flex gap-2 items-center text-xs tabular-nums rounded-full px-3 py-1.5 hover:bg-white/[0.07] transition-colors"
          data-panel
          onClick={toggleEngine}
          title="音频引擎与歌词设置"
        >
          <i className={'dot ' + (monitorOn ? 'bg-amber-300 animate-pulse' : 'bg-white/40')} />
          {status}
        </button>
        <div {...drag} className="flex items-center justify-end gap-0.5 min-[900px]:gap-1.5 text-xs">
          <button
            disabled={!settings}
            className="stage-icon"
            title={visible ? '悬浮歌词：开' : '悬浮歌词：关'}
            aria-pressed={visible}
            onClick={() => stage.api.setOverlayHidden(visible).catch(report)}
          >
            <Captions size={18} />
          </button>
          <button className="stage-icon" data-panel disabled={!settings} title="音频与歌词设置" onClick={toggleEngine}>
            <SlidersHorizontal size={17} />
          </button>
          <span className="h-3.5 w-px bg-white/[0.08] mx-1" />
          <button className="stage-icon" disabled={!native} title="最小化" onClick={() => api.currentWindow().minimize()}>
            <Minus size={16} />
          </button>
          <button
            className="stage-icon"
            disabled={!native}
            title={fullscreen ? '退出全屏' : '全屏'}
            onClick={handleToggleFullscreen}
          >
            {fullscreen ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
          </button>
          <button className="stage-icon" disabled={!native} title="关闭" onClick={() => api.currentWindow().close()}>
            <X size={17} />
          </button>
        </div>
      </header>
      <footer
        {...chrome.hover}
        className={'absolute bottom-0 inset-x-0 z-10 pt-7 min-[900px]:pt-10 min-[1280px]:pt-12 pb-3.5 min-[900px]:pb-5 min-[1280px]:pb-6 px-4 min-[900px]:px-8 min-[1280px]:px-10 transition-opacity ' + chrome.fade}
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
            <div className="flex min-w-0 items-center gap-1 min-[1280px]:gap-2">
              <RecordButton stage={stage} />
              <button
                title="声音预设"
                aria-expanded={panel === 'sound'}
                disabled={!settings}
                className="flex min-w-0 h-9 min-[900px]:h-10 min-[1280px]:h-11 items-center gap-1 min-[1280px]:gap-1.5 rounded-full px-3 text-xs min-[1280px]:text-[13px] text-white/75 hover:text-white hover:bg-white/[0.08] aria-expanded:bg-white/[0.11] aria-expanded:text-white"
                data-panel
                onClick={() => setPanel(panel === 'sound' ? null : 'sound')}
              >
                <span className="max-w-12 min-[740px]:max-w-20 truncate">{preset}</span>
                {!t?.recording && <ChevronUp size={13} className={'shrink-0 transition-transform duration-150' + (panel === 'sound' ? ' rotate-180' : '')} />}
                {settings?.profile && (
                  <i className={'dot shrink-0 ' + (settings.profile.preset === settings.vocalPreset ? 'bg-emerald-300' : 'bg-amber-300')} />
                )}
              </button>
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
                onClick={() => stage.api.mediaControl('prev').catch(report)}
              >
                <SkipBack fill="currentColor" size={16} className="min-[1280px]:size-[17px]" />
              </button>
              <button
                className="play-toggle grid h-10 w-10 min-[1280px]:h-11 min-[1280px]:w-11 place-items-center rounded-full bg-white/[0.92] hover:bg-white hover:scale-[1.04] active:scale-[0.97] text-[#0A0C12] shadow-[0_0_24px_rgba(255,255,255,0.22)] transition-all"
                disabled={!native && !playback}
                title={playback?.isPlaying ? '暂停' : '播放'}
                onClick={() => stage.api.mediaControl('play_pause').catch(report)}
              >
                {playback?.isPlaying ? <Pause fill="currentColor" size={18} className="min-[1280px]:size-[21px]" /> : <Play fill="currentColor" size={18} className="translate-x-px min-[1280px]:size-[21px]" />}
              </button>
              <button
                className="grid h-9 w-9 min-[900px]:h-10 min-[900px]:w-10 min-[1280px]:h-11 min-[1280px]:w-11 place-items-center rounded-full text-white/75 hover:text-white hover:bg-white/[0.08]"
                disabled={!native}
                title="下一首"
                onClick={() => stage.api.mediaControl('next').catch(report)}
              >
                <SkipForward fill="currentColor" size={16} className="min-[1280px]:size-[17px]" />
              </button>
            </div>
            <div className="flex items-center justify-end gap-2 min-[900px]:gap-3">
              <button
                aria-pressed={monitorOn}
                title={speakerMode ? (monitorOn ? '关闭外放人声' : '开启外放人声') : (monitorOn ? '关闭人声返听' : '开启人声返听')}
                className={
                  'monitor relative grid size-9 min-[900px]:size-10 min-[1280px]:size-11 place-items-center rounded-full transition-all duration-200 ' +
                  (monitorOn
                    ? 'text-amber-300 bg-amber-300/[0.12] hover:bg-amber-300/[0.18] shadow-[0_0_20px_rgba(251,191,36,0.20)]'
                    : 'text-white/50 hover:text-white hover:bg-white/[0.08]')
                }
                disabled={!settings || stage.routeBusy}
                onClick={stage.toggleMonitor}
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
                  const title = index ? '音箱外放（上次设备）' : '耳机返听'
                  return (
                    <button
                      key={title}
                      title={title}
                      aria-pressed={active}
                      disabled={!settings || stage.switching}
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
                title="调节人声 / 伴奏 / 外放音量"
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
      {panel === 'picker' && <div className="absolute inset-0 z-10 bg-black/25 backdrop-blur-[2px]" onClick={close} />}
      {panel === 'engine' && <EnginePopover stage={stage} />}
      <SongPicker open={panel === 'picker'} close={closePicker} playback={playback} notify={showToast} />
      {stage.toast && (
        <div
          role="status"
          className="absolute z-30 top-16 left-1/2 -translate-x-1/2 text-xs bg-[#0B0E16]/75 backdrop-blur-xl border border-white/[0.10] shadow-[0_8px_28px_rgba(0,0,0,0.32)] text-white/90 rounded-full px-5 py-2 pointer-events-none break-all"
        >
          {stage.toast}
        </div>
      )}
    </div>
  )
}
